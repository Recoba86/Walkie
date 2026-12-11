# Plan 012: Fix `hotkey.rs` stuck key state, `set_paused`/`set_chord` races, and lossless `key_name()` round-trip

> **Executor instructions**: Follow this plan step by step. Run every
> verification command and confirm the expected result before moving to the
> next step. If anything in the "STOP conditions" section occurs, stop and
> report — do not improvise. When done, update the status row for this plan
> in `plans/README.md` — unless a reviewer dispatched you and told you they
> maintain the index.
>
> **Drift check (run first)**: This workspace has no `.git` directory (unpacked
> source snapshot). Before editing, verify Plans 001 and 004 are applied and
> read `src/platform/hotkey.rs:217-365,450-515` to confirm the live layout
> matches before editing; on an unexpected mismatch, treat it as a STOP condition.

## Status

- **Priority**: P2
- **Effort**: M
- **Risk**: MED
- **Depends on**: `plans/001-fix-hook-drop-deadlock.md`, `plans/004-fix-chord-capture-and-mouse-swallow.md`
- **Category**: bug
- **Planned at**: no-git snapshot, 2026-12-11

## Why this matters

Three distinct reliability bugs remain in `src/platform/hotkey.rs`:
1. **Broken shortcut persistence for 29+ supported keys**: `parse_key()` (`lines 229-274`) accepts `leftctrl`, `leftalt`, `leftshift`, `leftwin`, `esc`, `backspace`, `insert`, `delete`, `home`, `end`, `pageup`, `pagedown`, arrow keys, lock keys, `pause`, `printscreen`, and punctuation (`` ` ``, `-`, `=`, `[`, `]`, `\`, `;`, `'`, `,`, `.`, `/`), yet `key_name()` (`lines 295-314`) formats all of them as `"VK 0x{:02X}"`, which `parse_key()` rejects. Saving `chord.describe().to_lowercase()` into `config.json` silently resets the user's shortcut to `ctrl+alt+d` on next launch, and capturing those keys in Settings fails with "That key is not supported".
2. **Stuck modifiers after UAC / `Win+L` / elevated focus**: `down: [bool; 256]` is updated solely from hook events. Whenever Windows withholds `WM_KEYUP` (secure desktop, lock screen, Task Manager), modifiers stay `true` forever, causing ordinary typing (like bare `d`) to trigger dictation until restart.
3. **`set_paused` / `set_chord` race windows and mutexes in LL hooks**: `set_paused(true)` clears `armed` and `down` *before* setting `PAUSED = true` (`Ordering::Relaxed`), allowing a concurrent hook callback to arm a hold right before `PAUSED` takes effect (stranding `Ptt::Up`); `set_chord()` overwrites `state.chord` mid-hold, breaking its own doc comment; and acquiring cross-thread `Mutex` locks inside `WH_KEYBOARD_LL`/`WH_MOUSE_LL` callbacks risks Windows' ~200–300 ms `LowLevelHooksTimeout` unhooking.

## Current state

- `src/platform/hotkey.rs:295-314`:
  ```rust
  fn key_name(vk: u16) -> String {
      match vk {
          VK_LBUTTON => String::from("Mouse1"),
          ...
          0x0D => String::from("Enter"),
          v if (0x41..=0x5A).contains(&v) => char::from_u32(v as u32).unwrap_or('?').to_string(),
          v if (0x30..=0x39).contains(&v) => char::from_u32(v as u32).unwrap_or('?').to_string(),
          v if (0x70..=0x87).contains(&v) => format!("F{}", v - 0x6F),
          v => format!("VK 0x{v:02X}"),
      }
  }
  ```
- `src/platform/hotkey.rs:320-360`:
  ```rust
  struct State {
      tx: Sender<Ptt>,
      chord: Mutex<Chord>,
      down: Mutex<[bool; 256]>,
      armed: AtomicBool,
  }
  ...
  pub fn set_paused(paused: bool) {
      if let Some(state) = STATE.get() {
          let was_armed = state.armed.swap(false, Ordering::Relaxed);
          if let Ok(mut down) = state.down.lock() {
              *down = [false; 256];
          }
          if paused && was_armed {
              let _ = state.tx.send(Ptt::Up);
          }
      }
      PAUSED.store(paused, Ordering::Relaxed);
  }
  ```

## Commands you will need

Run on a Windows host with Rust stable ≥ 1.87 and MSVC toolchain:

| Purpose | Command | Expected on success |
|---------|---------|---------------------|
| Release build | `cargo build --release` | exit 0, zero warnings |
| `hotkey` tests | `cargo test --release --lib hotkey::tests` | exit 0 |
| Full unit suite | `cargo test --release --lib` | exit 0 |

## Scope

**In scope** (the only file you should modify):
- `src/platform/hotkey.rs`

**Out of scope** (do NOT touch):
- `src/platform/settings.rs` — already validates captured chords via `Chord::parse(&chord.describe().to_lowercase())` (`settings.rs:585-586`), so fixing `key_name()` automatically enables those keys in Settings.

## Steps

### Step 1: Complete `key_name()` for every key accepted by `parse_key()`

In `src/platform/hotkey.rs:295-314`, add match arms for every VK in `parse_key()` (`lines 229-274`):
- `VK_LCONTROL` → `"LeftCtrl"`, `VK_LMENU` → `"LeftAlt"`, `VK_LSHIFT` → `"LeftShift"`, `VK_LWIN` → `"LeftWin"`
- `0x1B` → `"Esc"`, `0x08` → `"Backspace"`, `0x2D` → `"Insert"`, `0x2E` → `"Delete"`
- `0x24` → `"Home"`, `0x23` → `"End"`, `0x21` → `"PageUp"`, `0x22` → `"PageDown"`
- `0x25` → `"Left"`, `0x26` → `"Up"`, `0x27` → `"Right"`, `0x28` → `"Down"`
- `0x14` → `"CapsLock"`, `0x90` → `"NumLock"`, `0x91` → `"ScrollLock"`, `0x13` → `"Pause"`, `0x2C` → `"PrintScreen"`
- `0xC0` → `"Backtick"`, `0xBD` → `"Minus"`, `0xBB` → `"Equals"`, `0xDB` → `"LBracket"`, `0xDD` → `"RBracket"`, `0xDC` → `"Backslash"`, `0xBA` → `"Semicolon"`, `0xDE` → `"Quote"`, `0xBC` → `"Comma"`, `0xBE` → `"Period"`, `0xBF` → `"Slash"`

(Verify every canonical name above is accepted case-insensitively by `parse_key()`!)

**Verify**: `cargo check --lib` → exit 0.

### Step 2: Replace cross-thread `Mutex` locks in hook callbacks with lock-free atomics and active-chord snapshot

In `src/platform/hotkey.rs`:
1. Pack `Chord` into a `u32` (bits 0..15 = `vk`, bit 16 = `ctrl`, bit 17 = `alt`, bit 18 = `shift`, bit 19 = `win`, bit 20 = `modifier_only`) with `Chord::to_bits(self) -> u32` and `Chord::from_bits(bits: u32) -> Chord`.
2. Store `chord: AtomicU32`, `paused: AtomicBool`, and `reset_gen: AtomicU64` in `State` (no `Mutex` needed on `chord` or `down`!).
3. Keep `down: [bool; 256]`, `active_chord: Option<Chord>`, `seen_gen: u64`, and `swallowed_mouse: u16` in a hook-thread-only `RefCell<HookLocal>` (`thread_local!`) — because both `WH_KEYBOARD_LL` and `WH_MOUSE_LL` callbacks run exclusively on the single `walkie-hook` thread that installed them!
4. Fix `set_paused(paused: bool)`:
   - When `paused == true`: store `PAUSED.store(true, Ordering::Release)` **FIRST**, increment `reset_gen` (`fetch_add(1, Ordering::AcqRel)`), then swap `armed` to `false` (`Ordering::AcqRel`); if `was_armed`, send `Ptt::Up`.
   - When `paused == false`: increment `reset_gen` (`fetch_add(1, Ordering::AcqRel)`) so any keys held across the pause are cleared on the next callback, then store `PAUSED.store(false, Ordering::Release)`.
5. Fix `set_chord(chord: Chord)`:
   - Simply store `state.chord.store(chord.to_bits(), Ordering::Release)`.
   - Inside `transition()`, capture `active_chord = Some(chord)` when arming (`Ptt::Down`), and while `armed`, match releases against `active_chord` (NOT the newly stored `state.chord`), fulfilling the doc comment *"A hold already in progress keeps the chord it started with"*.

**Verify**: `cargo check --lib` → exit 0, zero warnings.

### Step 3: Reconcile stuck modifier state against `GetAsyncKeyState`

In `src/platform/hotkey.rs`:
1. Import `GetAsyncKeyState` from `windows_sys::Win32::UI::Input::KeyboardAndMouse`.
2. In `transition()` when `pressed == true` and `!armed` and `chord.matches(&down)` would fire:
   - Before emitting `Ptt::Down`, verify every required modifier in `chord` (except the just-pressed `vk` itself, since `WH_KEYBOARD_LL` runs before `GetAsyncKeyState` reflects the current event!) is genuinely held according to `GetAsyncKeyState` (bit `0x8000`).
   - If a modifier in `down[]` is stale (`true` in `down[]` but `GetAsyncKeyState` says up), clear its `down[]` entries and do **not** emit `Ptt::Down`!
   - Also keep the check abstracted behind a `fn is_physically_down(vk: u16) -> bool` parameter on the pure transition helper so unit tests can drive `transition` deterministically without Win32!

**Verify**: `cargo build --release` → exit 0, zero warnings.

### Step 4: Add comprehensive unit tests for `key_name`, `Chord` packing, and `transition`

In `src/platform/hotkey.rs` (`mod tests`):
1. `every_named_key_round_trips_through_describe_and_parse`: iterate over every named key in `parse_key()` (`ctrl+<key>` for non-modifiers, `<key>` for modifiers, `mouse3`/`mouse4`/`mouse5`, `ctrl+mouse1`, `alt+mouse2`, `f1`..`f24`, `a`..`z`, `0`..`9`) and assert `Chord::parse(&c.describe().to_lowercase())` yields the identical `Chord`.
2. `chord_bit_packing_round_trips`: verify `Chord::from_bits(c.to_bits())` matches `c` across modifier-only, multi-modifier, and mouse chords.
3. `transition_dedupes_repeats_and_releases_on_first_member`: test pure transition state machine — auto-repeat `Down` emits once; releasing `Ctrl` before `D` emits `Up`; changing `chord` mid-hold still releases on the original chord's member; stale `down[VK_LCONTROL]` rejected by `physically_down` callback clears `down` and does not emit `Down`.

**Verify**: `cargo test --release --lib hotkey::tests` → exit 0, all new and existing tests pass.

## Test plan

- `hotkey::tests::every_named_key_round_trips_through_describe_and_parse`
- `hotkey::tests::chord_bit_packing_round_trips`
- `hotkey::tests::transition_dedupes_repeats_and_releases_on_first_member`
- Full unit suite: `cargo test --release --lib` → exit 0.

## Done criteria

Machine-checkable. ALL must hold:

- [ ] `cargo build --release` exits 0 with zero warnings
- [ ] `cargo test --release --lib hotkey::tests` exits 0 with all new tests passing
- [ ] `rg "Mutex<" src/platform/hotkey.rs` returns zero matches (no mutexes in LL hooks)
- [ ] `rg "VK 0x" src/platform/hotkey.rs` is only reached for unknown VKs, never for any key listed in `parse_key()`
- [ ] Only `src/platform/hotkey.rs` and `plans/README.md` modified

## STOP conditions

Stop and report back (do not improvise) if:

- `set_paused(true)` can miss sending `Ptt::Up` because `armed` was moved into `thread_local!` — keep `armed: AtomicBool` on `State` (shared) so `set_paused(true)` can still atomically swap `armed` to `false` and send `Ptt::Up` from the Settings thread!
- Reconciling `GetAsyncKeyState` falsely rejects the *trigger* key itself (remember: NEVER check `GetAsyncKeyState` on the currently arriving `vk` because `WH_KEYBOARD_LL` fires before Windows updates async key state for that `vk`).

## Maintenance notes

- Always check `GetAsyncKeyState` ONLY on *previously pressed* modifier keys, never on the key currently being delivered to `callback()`/`mouse_callback()`.
- Keep `Chord` bit-packing layout documented next to `Chord` so any future field addition updates `to_bits`/`from_bits`.
