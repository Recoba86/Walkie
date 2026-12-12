// SPDX-License-Identifier: GPL-3.0-or-later
//
// Shared single-session push-to-talk + Double-Tap Hands-Free + Esc-to-Cancel
// gesture reducer used by both macOS and Windows global shortcut hooks.
//
// Design invariants:
// - One capture session per gesture (zero double-mic-open on double-tap):
//   * Press 1 in `Idle` emits `Start` (`Ptt::Down`) and enters `Holding`.
//   * Release 1 after `> TAP_MAX_HOLD` (or when double-tap is disabled) emits
//     `Finish` (`Ptt::Up`) and returns to `Idle`.
//   * Release 1 within `<= TAP_MAX_HOLD` when double-tap is enabled enters
//     `PendingSecondTap` and emits `PendingGap`: capture stays open, buffering
//     audio in a separate gap buffer without feeding ASR yet.
//   * Press 2 within `DOUBLE_TAP_WINDOW` (350 ms) enters `HandsFree` and emits
//     `LockHandsFree`: the gap buffer flushes into the SAME capture session and
//     keeps the original captured target; Release 2 is ignored.
//   * If `DOUBLE_TAP_WINDOW` expires without Press 2, `on_tick` emits `Finish`
//     (`Ptt::Up`), discarding the gap buffer so ASR finishes at the exact
//     original key-up boundary.
// - Pressing `Esc` during `Holding`, `PendingSecondTap`, or `HandsFree` emits
//   `Cancel` (`Ptt::Cancel`) and requests suppression of that `Esc` down,
//   repeats, and matching up; idle `Esc` always passes through.
// - Physical-release watchdog checks apply ONLY while `is_holding()` is true;
//   interruptions (tap disable, Secure Event Input, permission loss) cancel any
//   active state including `HandsFree`.

use std::time::{Duration, Instant};

/// Maximum hold duration for Press 1 to qualify as a "short tap" that enters
/// the double-tap window.
pub const TAP_MAX_HOLD: Duration = Duration::from_millis(320);

/// Maximum gap after Release 1 for Press 2 to latch Hands-Free mode.
pub const DOUBLE_TAP_WINDOW: Duration = Duration::from_millis(350);

/// Default finite safety cap (seconds) for Hands-Free sessions when legacy
/// `max_hold_s` is configured as `0.0`.
pub const HANDS_FREE_FALLBACK_CAP_S: f64 = 300.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GestureAction {
    /// Start a new recording session (`Ptt::Down`).
    Start,
    /// Short tap released: keep capture open and hold gap audio pending Press 2.
    PendingGap,
    /// Second tap arrived in time: flush gap audio and stay recording hands-free.
    LockHandsFree,
    /// End recording normally and decode (`Ptt::Up`).
    Finish,
    /// Abort recording and discard audio without decoding or injecting (`Ptt::Cancel`).
    Cancel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Idle,
    PendingFinish,
    Selecting,
    Holding { started_at: Instant },
    PendingSecondTap { released_at: Instant },
    HandsFree,
    /// Finished via second press in HandsFree or interrupted; wait until the
    /// user physically releases all chord keys before rearming.
    AwaitRelease,
}

#[derive(Clone, Debug)]
pub struct GestureReducer {
    phase: Phase,
    hands_free_enabled: bool,
    /// Whether the second tap's release while entering `HandsFree` should be
    /// ignored before treating a subsequent press as "finish hands-free".
    await_latch_release: bool,
    /// Whether an `Esc` key-down was consumed to cancel recording, so its
    /// auto-repeats and matching key-up must also be suppressed even after
    /// returning to `Idle`.
    swallow_escape_up: bool,
}

impl Default for GestureReducer {
    fn default() -> Self {
        Self::new(true)
    }
}

impl GestureReducer {
    pub fn new(hands_free_enabled: bool) -> Self {
        Self {
            phase: Phase::Idle,
            hands_free_enabled,
            await_latch_release: false,
            swallow_escape_up: false,
        }
    }

    pub fn set_hands_free_enabled(&mut self, enabled: bool) {
        self.hands_free_enabled = enabled;
    }

    /// True while an audio capture session is currently live (`Holding`,
    /// `PendingSecondTap`, or `HandsFree`).
    pub fn is_active(&self) -> bool {
        matches!(
            self.phase,
            Phase::Holding { .. } | Phase::PendingFinish | Phase::PendingSecondTap { .. } | Phase::HandsFree
        )
    }

    /// True ONLY while the user must keep physically holding the shortcut keys
    /// (used by watchdogs so `HandsFree` is never cancelled on key release).
    pub fn is_holding(&self) -> bool {
        matches!(self.phase, Phase::Holding { .. } | Phase::PendingFinish)
    }

    pub fn select_mode(&mut self, shares_prefix: bool) -> bool {
        match self.phase {
            Phase::Idle | Phase::Selecting => {}
            Phase::Holding { .. } if shares_prefix => {}
            Phase::HandsFree if shares_prefix && self.await_latch_release => {}
            Phase::PendingFinish if shares_prefix => {
                self.phase = Phase::HandsFree;
                return false;
            }
            _ => return false,
        }
        self.await_latch_release = false;
        self.phase = Phase::Selecting;
        true
    }

    pub fn primary_down(&mut self, now: Instant, shares_prefix: bool) -> Option<GestureAction> {
        if shares_prefix && self.phase == Phase::HandsFree && !self.await_latch_release {
            self.phase = Phase::PendingFinish;
            return None;
        }
        self.on_chord_down(now)
    }

    pub fn is_hands_free(&self) -> bool {
        matches!(self.phase, Phase::HandsFree)
    }

    pub fn is_awaiting_release(&self) -> bool {
        matches!(self.phase, Phase::AwaitRelease | Phase::Selecting)
    }

    pub fn is_swallowing_escape(&self) -> bool {
        self.swallow_escape_up
    }

    pub fn consume_escape(&mut self) {
        self.swallow_escape_up = true;
    }

    pub fn reconcile_escape(&mut self, down: bool) {
        self.swallow_escape_up &= down;
    }

    /// Handle the configured shortcut transitioning to pressed at `now`.
    pub fn on_chord_down(&mut self, now: Instant) -> Option<GestureAction> {
        match self.phase {
            Phase::Idle => {
                self.phase = Phase::Holding { started_at: now };
                self.await_latch_release = false;
                Some(GestureAction::Start)
            }
            Phase::PendingSecondTap { released_at } => {
                if self.hands_free_enabled && now.duration_since(released_at) <= DOUBLE_TAP_WINDOW {
                    self.phase = Phase::HandsFree;
                    self.await_latch_release = true;
                    Some(GestureAction::LockHandsFree)
                } else {
                    // Window already elapsed right before this press: finish previous tap.
                    self.phase = Phase::AwaitRelease;
                    self.await_latch_release = false;
                    Some(GestureAction::Finish)
                }
            }
            Phase::HandsFree => {
                if self.await_latch_release {
                    // Auto-repeat of the latching tap; ignore.
                    None
                } else {
                    self.phase = Phase::AwaitRelease;
                    Some(GestureAction::Finish)
                }
            }
            Phase::Holding { .. } | Phase::PendingFinish | Phase::Selecting | Phase::AwaitRelease => None,
        }
    }

    /// Handle the configured shortcut transitioning to released at `now`.
    pub fn on_chord_up(&mut self, now: Instant) -> Option<GestureAction> {
        match self.phase {
            Phase::PendingFinish => {
                self.phase = Phase::Idle;
                Some(GestureAction::Finish)
            }
            Phase::Selecting => None,
            Phase::Holding { started_at } => {
                if self.hands_free_enabled && now.duration_since(started_at) <= TAP_MAX_HOLD {
                    self.phase = Phase::PendingSecondTap { released_at: now };
                    Some(GestureAction::PendingGap)
                } else {
                    self.phase = Phase::Idle;
                    Some(GestureAction::Finish)
                }
            }
            Phase::HandsFree => {
                // Release of the second tap that latched HandsFree; now a future
                // press will finish recording.
                self.await_latch_release = false;
                None
            }
            Phase::AwaitRelease => {
                self.phase = Phase::Idle;
                None
            }
            Phase::Idle | Phase::PendingSecondTap { .. } => None,
        }
    }

    /// Periodic tick (e.g. watchdog / timer) to expire `PendingSecondTap` at
    /// `DOUBLE_TAP_WINDOW`.
    pub fn on_tick(&mut self, now: Instant) -> Option<GestureAction> {
        if let Phase::PendingSecondTap { released_at } = self.phase
            && now.duration_since(released_at) >= DOUBLE_TAP_WINDOW
        {
            self.phase = Phase::Idle;
            return Some(GestureAction::Finish);
        }
        None
    }

    /// Handle `Esc` key transitions. Returns `(Option<GestureAction>, should_suppress_event)`.
    /// Idle `Esc` passes through (`should_suppress = false`). An `Esc` that
    /// cancels active capture suppresses its down, repeats, and matching up.
    pub fn on_escape(&mut self, pressed: bool) -> (Option<GestureAction>, bool) {
        if pressed {
            if self.is_active() {
                self.phase = if self.is_holding() || self.await_latch_release { Phase::AwaitRelease } else { Phase::Idle };
                self.await_latch_release = false;
                self.swallow_escape_up = true;
                (Some(GestureAction::Cancel), true)
            } else if self.swallow_escape_up {
                // Key-repeat of the Esc that just cancelled recording.
                (None, true)
            } else {
                (None, false)
            }
        } else if self.swallow_escape_up {
            self.swallow_escape_up = false;
            (None, true)
        } else {
            (None, false)
        }
    }

    /// Called when an external interruption occurs (tap disabled, Secure Event
    /// Input, permission loss, pause): cancels any active session and requires
    /// full physical release before rearming.
    pub fn on_interrupt(&mut self) -> Option<GestureAction> {
        let was_active = self.is_active();
        self.phase = Phase::AwaitRelease;
        self.await_latch_release = false;
        if was_active { Some(GestureAction::Cancel) } else { None }
    }

    /// Called by the core loop when capture ended externally (max-hold cap or
    /// microphone disconnect) so Hands-Free / Holding latch resets cleanly.
    pub fn on_session_ended_externally(&mut self, keys_still_down: bool) {
        self.await_latch_release = false;
        self.phase = if keys_still_down { Phase::AwaitRelease } else { Phase::Idle };
    }

    /// Clear `AwaitRelease` once the hook / watchdog confirms all chord members
    /// are physically released.
    pub fn on_all_released(&mut self) {
        if self.is_awaiting_release() {
            self.phase = Phase::Idle;
        }
    }

    /// Reset completely (e.g. when chord is reconfigured or unpaused).
    pub fn reset(&mut self, await_release: bool) {
        self.swallow_escape_up = false;
        self.await_latch_release = false;
        self.phase = if await_release { Phase::AwaitRelease } else { Phase::Idle };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selector_discards_second_press_but_cannot_end_latched_recording() {
        let now = Instant::now();
        let mut gesture = GestureReducer::new(true);
        gesture.on_chord_down(now);
        gesture.on_chord_up(now);
        gesture.on_chord_down(now);
        let mut latched = gesture.clone();
        latched.on_chord_up(now);
        assert_eq!(latched.primary_down(now, true), None);
        assert!(!latched.select_mode(true));
        assert_eq!(latched.on_chord_up(now), None);
        assert!(latched.is_hands_free());
        assert_eq!(latched.primary_down(now, true), None);
        assert_eq!(latched.on_chord_up(now), Some(GestureAction::Finish));
        assert!(!gesture.select_mode(false));
        assert!(gesture.select_mode(true));
        assert_eq!(gesture.on_chord_up(now), None);
        assert!(!gesture.is_hands_free());
    }

    #[test]
    fn post_release_escape_repeats_and_missing_key_up_recover() {
        let mut gesture = GestureReducer::new(true);
        assert!(gesture.select_mode(false));
        gesture.consume_escape();
        assert_eq!(gesture.on_escape(true), (None, true));
        gesture.on_all_released();
        gesture.reconcile_escape(true);
        assert_eq!(gesture.on_escape(false), (None, true));
        gesture.consume_escape();
        gesture.reconcile_escape(false);
        assert_eq!(gesture.on_escape(true), (None, false));
    }

    #[test]
    fn cancelled_profile_requires_all_members_up() {
        let mut gesture = GestureReducer::new(true);
        gesture.on_chord_down(Instant::now());
        gesture.on_escape(true);
        gesture.on_escape(false);
        assert_eq!(gesture.on_chord_down(Instant::now()), None);
        gesture.on_all_released();
        assert!(gesture.select_mode(false));
    }

    #[test]
    fn repeated_selection_never_finishes_or_restarts_the_prefix() {
        let mut gesture = GestureReducer::new(true);
        let now = Instant::now();
        assert_eq!(gesture.on_chord_down(now), Some(GestureAction::Start));
        assert!(gesture.select_mode(true));
        assert!(gesture.select_mode(true));
        assert_eq!(gesture.on_chord_down(now), None);
        assert!(gesture.is_awaiting_release());
        assert_eq!(gesture.on_tick(now + Duration::from_secs(1)), None);
        gesture.on_all_released();
        assert_eq!(gesture.on_escape(true), (None, false));
        assert_eq!(gesture.on_chord_down(now), Some(GestureAction::Start));
    }

    #[test]
    fn normal_long_hold_starts_and_finishes_without_pending_gap() {
        let mut g = GestureReducer::new(true);
        let t0 = Instant::now();
        assert_eq!(g.on_chord_down(t0), Some(GestureAction::Start));
        assert!(g.is_holding());
        assert_eq!(
            g.on_chord_up(t0 + Duration::from_millis(600)),
            Some(GestureAction::Finish)
        );
        assert!(!g.is_active());
    }

    #[test]
    fn short_tap_without_second_tap_finishes_on_window_expiry() {
        let mut g = GestureReducer::new(true);
        let t0 = Instant::now();
        assert_eq!(g.on_chord_down(t0), Some(GestureAction::Start));
        assert_eq!(
            g.on_chord_up(t0 + Duration::from_millis(120)),
            Some(GestureAction::PendingGap)
        );
        assert!(g.is_active());
        assert!(!g.is_holding());
        assert_eq!(g.on_tick(t0 + Duration::from_millis(300)), None);
        assert_eq!(
            g.on_tick(t0 + Duration::from_millis(120) + DOUBLE_TAP_WINDOW),
            Some(GestureAction::Finish)
        );
        assert!(!g.is_active());
    }

    #[test]
    fn double_tap_latches_hands_free_on_same_session_and_finishes_on_next_press() {
        let mut g = GestureReducer::new(true);
        let t0 = Instant::now();
        assert_eq!(g.on_chord_down(t0), Some(GestureAction::Start));
        assert_eq!(
            g.on_chord_up(t0 + Duration::from_millis(100)),
            Some(GestureAction::PendingGap)
        );
        // Second press within 350 ms latches HandsFree.
        assert_eq!(
            g.on_chord_down(t0 + Duration::from_millis(240)),
            Some(GestureAction::LockHandsFree)
        );
        assert!(g.is_hands_free());
        assert!(!g.is_holding());
        // Auto-repeat of press 2 does not finish hands-free.
        assert_eq!(g.on_chord_down(t0 + Duration::from_millis(260)), None);
        // Release of press 2 stays in HandsFree.
        assert_eq!(g.on_chord_up(t0 + Duration::from_millis(310)), None);
        assert!(g.is_hands_free());
        // Next press finishes HandsFree and waits for release before rearming.
        assert_eq!(
            g.on_chord_down(t0 + Duration::from_secs(5)),
            Some(GestureAction::Finish)
        );
        assert!(!g.is_active());
        assert!(g.is_awaiting_release());
        assert_eq!(g.on_chord_up(t0 + Duration::from_secs(5) + Duration::from_millis(80)), None);
        assert!(!g.is_awaiting_release());
    }

    #[test]
    fn escape_cancels_active_session_and_suppresses_down_repeat_and_up_only() {
        let mut g = GestureReducer::new(true);
        // Idle Esc passes through.
        assert_eq!(g.on_escape(true), (None, false));
        assert_eq!(g.on_escape(false), (None, false));

        // Active Esc cancels and suppresses down, repeat, and matching up.
        let t0 = Instant::now();
        assert_eq!(g.on_chord_down(t0), Some(GestureAction::Start));
        assert_eq!(g.on_escape(true), (Some(GestureAction::Cancel), true));
        assert!(!g.is_active());
        assert_eq!(g.on_escape(true), (None, true));
        assert_eq!(g.on_escape(false), (None, true));
        // Subsequent idle Esc passes through again.
        assert_eq!(g.on_escape(true), (None, false));
    }

    #[test]
    fn interrupt_cancels_hands_free_and_requires_release() {
        let mut g = GestureReducer::new(true);
        let t0 = Instant::now();
        g.on_chord_down(t0);
        g.on_chord_up(t0 + Duration::from_millis(80));
        g.on_chord_down(t0 + Duration::from_millis(180));
        assert!(g.is_hands_free());
        assert_eq!(g.on_interrupt(), Some(GestureAction::Cancel));
        assert!(!g.is_active());
        assert!(g.is_awaiting_release());
        g.on_all_released();
        assert!(!g.is_awaiting_release());
    }
}
