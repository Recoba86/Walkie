// SPDX-License-Identifier: GPL-3.0-or-later
//
// What happens to an ordinary dictation between the decoder and the caret.
//
// AI Polish can take up to a minute, and the core loop is the only reader of the
// key events: waiting for the answer there lost the next sentence and left `Esc`
// with nothing to cancel. The request therefore runs on a worker, and this queue
// delivers the results in the order the sentences were spoken, one request at a
// time. A dictation that needs no AI goes through the same queue, so it can never
// overtake an older one that is still being polished.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;

use crate::ai_polish;
use crate::app::Event;
use crate::config::Config;
use crate::langs;
#[cfg(target_os = "macos")]
use crate::platform::macos::inject;
#[cfg(windows)]
use crate::platform::inject;
use crate::polish::{self, AppCategory, PolishOptions, WritingStyle};
use crate::ptt::Utterance;

/// True while a polished dictation is on its way. The keyboard hook clears it on
/// `Esc`, which is what makes the cancel take effect before the core loop runs.
static POLISHING: AtomicBool = AtomicBool::new(false);

/// Withdraw whatever is being polished. Returns whether there was anything.
pub fn cancel() -> bool {
    let polishing = POLISHING.swap(false, Ordering::AcqRel);
    if polishing {
        ai_polish::abandon_polish();
    }
    polishing
}

enum State {
    /// Needs a request that has not been sent yet.
    Waiting,
    InFlight,
    Ready,
}

struct Entry<T> {
    id: u64,
    state: State,
    item: T,
}

/// First in, first out: an entry leaves only when it is ready and oldest.
struct Fifo<T> {
    entries: VecDeque<Entry<T>>,
    next_id: u64,
}

impl<T> Default for Fifo<T> {
    fn default() -> Self {
        Fifo { entries: VecDeque::new(), next_id: 1 }
    }
}

impl<T> Fifo<T> {
    fn push(&mut self, item: T, ready: bool) {
        let state = if ready { State::Ready } else { State::Waiting };
        self.entries.push_back(Entry { id: self.next_id, state, item });
        self.next_id += 1;
    }

    /// The oldest entry, if its request still has to be sent. Marks it sent.
    fn start_next(&mut self) -> Option<(u64, &mut T)> {
        let front = self.entries.front_mut()?;
        if !matches!(front.state, State::Waiting) {
            return None;
        }
        front.state = State::InFlight;
        Some((front.id, &mut front.item))
    }

    /// The entry a finished request belongs to; `None` when it was cancelled.
    fn complete(&mut self, id: u64) -> Option<&mut T> {
        let entry = self
            .entries
            .iter_mut()
            .find(|entry| entry.id == id && matches!(entry.state, State::InFlight))?;
        entry.state = State::Ready;
        Some(&mut entry.item)
    }

    fn pop_ready(&mut self) -> Option<T> {
        if !matches!(self.entries.front()?.state, State::Ready) {
            return None;
        }
        self.entries.pop_front().map(|entry| entry.item)
    }
}

struct Job<T = inject::Target> {
    utterance: Utterance,
    target: T,
    style: WritingStyle,
    /// The offline result; replaced by the polished text when that arrives.
    text: String,
    /// What the AI endpoint is given, when it is asked at all.
    ai_input: String,
    note: Option<String>,
    // A queued transcript must never follow a later change of provider or mode.
    provider: Option<ai_polish::AiPolishConfig>,
}

struct Prepared {
    style: WritingStyle,
    text: String,
    ai_input: String,
    ask: bool,
}

fn prepare(raw: &str, lang: &str, category: AppCategory, dry_run: bool, cfg: &Config) -> Prepared {
    let style = cfg.styles.get(category);
    let opts = PolishOptions {
        style,
        category,
        lang,
        latinize_english_terms: cfg.latinize_english_terms,
        enabled_vocab_packs: &cfg.enabled_vocab_packs,
        custom_vocab: &cfg.custom_vocab,
        snippets: &cfg.snippets,
    };
    let offline = polish::apply_offline_detailed(raw, &opts);
    // Keep `--dry-run` and any utterance that expanded a snippet strictly offline so
    // snippet expansions are never disclosed to or rewritten by AI Polish.
    let ask = !dry_run
        && !offline.snippet_matched
        && !offline.text.trim().is_empty()
        && ai_polish::should_run(&cfg.ai_polish, style);
    let ai_input = if ask {
        if cfg.latinize_english_terms {
            polish::apply_offline(
                raw,
                &PolishOptions { latinize_english_terms: false, snippets: &[], ..opts },
            )
        } else {
            offline.text.clone()
        }
    } else {
        String::new()
    };
    Prepared { style, text: offline.text, ai_input, ask }
}

fn enqueue<T>(
    jobs: &mut Fifo<Job<T>>,
    utterance: Utterance,
    target: T,
    category: AppCategory,
    dry_run: bool,
    cfg: &Config,
) -> bool {
    let prepared = prepare(&utterance.text, &utterance.lang, category, dry_run, cfg);
    let ask = prepared.ask;
    // With an older request pending the flag is already set, unless `Esc` has just
    // cleared it: setting it again would undo a cancel that is still on its way.
    let pending = jobs.entries.iter().any(|entry| entry.item.provider.is_some());
    jobs.push(
        Job {
            utterance,
            target,
            style: prepared.style,
            text: prepared.text,
            ai_input: prepared.ai_input,
            note: None,
            provider: ask.then(|| cfg.ai_polish.clone()),
        },
        !ask,
    );
    ask && !pending
}

/// A dictation that has been typed, or could not be.
pub struct Outcome {
    pub utterance: Utterance,
    pub target: inject::Target,
    pub style: WritingStyle,
    pub text: String,
    /// What to say in the window.
    pub detail: String,
    pub typed: bool,
    /// Why the AI result was not used, for History.
    pub note: Option<String>,
}

#[derive(Default)]
pub struct Queue {
    jobs: Fifo<Job>,
}

impl Queue {
    pub fn busy(&self) -> bool {
        !self.jobs.entries.is_empty()
    }

    /// Give up on everything that has not been typed, keeping the offline text.
    pub fn abandon(&mut self) -> Vec<Outcome> {
        cancel();
        self.jobs
            .entries
            .drain(..)
            .map(|Entry { item: job, .. }| Outcome {
                utterance: job.utterance,
                target: job.target,
                style: job.style,
                text: job.text,
                detail: String::from("Walkie was closed before this was typed"),
                typed: false,
                note: None,
            })
            .collect()
    }

    /// Forget everything that has not been typed yet.
    pub fn clear(&mut self) {
        self.jobs.entries.clear();
        cancel();
    }

    pub fn push(&mut self, utterance: Utterance, target: inject::Target, dry_run: bool, cfg: &Config) {
        let category = target.category;
        if enqueue(&mut self.jobs, utterance, target, category, dry_run, cfg) {
            POLISHING.store(true, Ordering::Release);
        }
    }

    /// Take the answer of request `id`. An error keeps the offline text.
    pub fn polished(&mut self, id: u64, result: Result<String, String>) {
        if let Some(job) = self.jobs.complete(id) {
            match result {
                Ok(mut text) => {
                    if job.target.category == AppCategory::Terminal {
                        polish::strip_terminal_trailing_period(&mut text);
                    }
                    if !text.trim().is_empty() {
                        job.text = text;
                    }
                }
                Err(reason) => job.note = Some(reason),
            }
        }
    }

    /// Send the next request if one is due, or type the oldest finished dictation.
    /// Call until it returns `None`. After an `Esc` it does nothing: the queue is
    /// left for the `Cancel` event that is on its way to `clear` it.
    pub fn advance(&mut self, cfg: &Config, tx: &Sender<Event>, dry_run: bool) -> Option<Outcome> {
        let asked = self.jobs.entries.iter().filter(|entry| entry.item.provider.is_some()).count();
        if asked > 0 && !POLISHING.load(Ordering::Acquire) {
            return None;
        }
        while let Some((id, job)) = self.jobs.start_next() {
            // Checked before any text leaves the machine, so a protected field or
            // a lost focus never leaks. Modifiers may still be down: only typing
            // cares about those, and `deliver` waits for them.
            let sent = inject::validate_for_send(&job.target, 0).and_then(|_| request(id, job, cfg, tx));
            match sent {
                Ok(()) => return None,
                Err(reason) => self.polished(id, Err(reason)),
            }
        }
        let front = self.jobs.entries.front()?;
        // Typing the last polished sentence ends the time `Esc` can cancel it.
        if matches!(front.state, State::Ready) && front.item.provider.is_some() && asked == 1 && !cancel() {
            return None;
        }
        let job = self.jobs.pop_ready()?;
        Some(deliver(job, cfg, dry_run))
    }
}

fn still_requested<T>(job: &Job<T>, category: AppCategory, cfg: &Config) -> bool {
    job.provider.as_ref() == Some(&cfg.ai_polish) && cfg.styles.get(category) == job.style
}

fn request(id: u64, job: &Job, cfg: &Config, tx: &Sender<Event>) -> Result<(), String> {
    if !still_requested(job, job.target.category, cfg) {
        return Err("AI settings changed while waiting. Used offline text.".into());
    }
    let input = job.ai_input.clone();
    let style = job.style;
    let category = job.target.category;
    let latinize = cfg.latinize_english_terms;
    let provider = cfg.ai_polish.clone();
    let tx = tx.clone();
    std::thread::Builder::new()
        .name(String::from("walkie-polish"))
        .spawn(move || {
            let result = ai_polish::polish_bounded(id, &input, style, category, latinize, &provider);
            let _ = tx.send(Event::Polished(id, result));
        })
        .map(|_| ())
        .map_err(|e| format!("could not start AI polish: {e}"))
}

fn deliver(job: Job, cfg: &Config, dry_run: bool) -> Outcome {
    let Job { utterance, target, style, text, note, .. } = job;
    let lang = langs::label(&utterance.lang);
    let mut typing = text.clone();
    if cfg.trailing_space {
        typing.push(' ');
    }
    let (detail, typed) = if text.trim().is_empty() {
        (format!("{lang} — nothing heard, try again"), false)
    } else if dry_run {
        (format!("{lang} · {typing}"), true)
    } else {
        match inject::deliver(&typing, &target, cfg.delivery_mode) {
            Ok((n, extra)) => {
                let extra = extra.map(|s| format!(" · {s}")).unwrap_or_default();
                let ms = utterance.release_to_text_ms;
                (format!("{lang} ({}) · {n} character(s) · {ms:.0} ms{extra}", target.app_name), true)
            }
            Err(e) => (format!("{lang} — could not type: {e}"), false),
        }
    };
    let detail = if typed && note.is_some() {
        format!("AI Polish unavailable · Used offline Clean · {detail}")
    } else {
        detail
    };
    Outcome { utterance, target, style, text, detail, typed, note }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::polish::{SnippetRule, VocabRule};
    use crate::ptt::End;

    fn utterance(text: &str, lang: &str) -> Utterance {
        Utterance {
            text: text.to_owned(),
            words: text.split_whitespace().count(),
            commits: 1,
            lang: lang.to_owned(),
            pack: String::from("test"),
            device: String::from("test"),
            open_ms: 0.0,
            blocks_ms: 0,
            capture_s: 0.0,
            callbacks: 0,
            frames: 0,
            dropped: 0,
            pushes: 0,
            push_ms: Vec::new(),
            finish_ms: 0.0,
            held_ms: 0.0,
            release_to_text_ms: 0.0,
            end: End::Released,
        }
    }

    fn ai_enabled_cfg(style: WritingStyle, snippets: Vec<SnippetRule>) -> Config {
        let mut cfg = Config::default();
        cfg.styles.set(AppCategory::Messaging, style);
        cfg.styles.set(AppCategory::Terminal, style);
        cfg.ai_polish.enabled = true;
        cfg.ai_polish.enhance_clean = true;
        cfg.ai_polish.model = String::from("test-model");
        cfg.snippets = snippets;
        cfg
    }

    #[test]
    fn queued_normal_text_cannot_move_to_a_different_provider_or_style() {
        let mut cfg = ai_enabled_cfg(WritingStyle::Clean, vec![]);
        cfg.ai_polish.set_mode_index(1);
        let mut jobs = Fifo::default();
        let cat = AppCategory::Messaging;
        enqueue(&mut jobs, utterance("سلام", "fa"), (), cat, false, &cfg);
        let (_, job) = jobs.start_next().unwrap();
        assert!(still_requested(job, cat, &cfg));
        let original = cfg.clone();
        cfg.ai_polish.endpoint = "https://example.org/v1".into();
        assert!(!still_requested(job, cat, &cfg));
        cfg = original.clone();
        cfg.ai_polish.set_mode_index(3);
        assert!(!still_requested(job, cat, &cfg));
        cfg = original;
        cfg.styles.set(cat, WritingStyle::AsSpoken);
        assert!(!still_requested(job, cat, &cfg));
    }

    #[test]
    fn sentences_leave_in_spoken_order_with_one_request_at_a_time() {
        let mut queue = Fifo::default();
        queue.push("first", false);
        queue.push("second", false);
        queue.push("plain", true);
        let (first, _) = queue.start_next().unwrap();
        assert!(queue.start_next().is_none(), "one request at a time");
        assert!(queue.pop_ready().is_none(), "a ready sentence must not overtake");
        *queue.complete(first).unwrap() = "FIRST";
        assert_eq!(queue.pop_ready(), Some("FIRST"));
        let (second, _) = queue.start_next().unwrap();
        assert!(queue.pop_ready().is_none());
        queue.complete(second).unwrap();
        assert_eq!(queue.pop_ready(), Some("second"));
        assert_eq!(queue.pop_ready(), Some("plain"));
        assert_eq!(queue.pop_ready(), None);
    }

    #[test]
    fn an_answer_for_a_cancelled_sentence_is_ignored() {
        let mut queue = Fifo::default();
        queue.push("cancelled", false);
        let (stale, _) = queue.start_next().unwrap();
        queue.entries.clear();
        queue.push("next", false);
        assert!(queue.complete(stale).is_none());
        let (id, _) = queue.start_next().unwrap();
        assert_ne!(id, stale);
        assert!(queue.complete(id).is_some());
        assert!(queue.complete(id).is_none(), "an answer counts once");
    }

    #[test]
    fn matched_snippet_finishes_offline_and_never_queues_ai() {
        let expansion = "  با احترام،\n  Amin  Test.\n\nمی کنم ؟  ";
        for style in [WritingStyle::Clean, WritingStyle::Formal] {
            let cfg = ai_enabled_cfg(
                style,
                vec![SnippetRule {
                    trigger: String::from("امضا"),
                    expansion: expansion.to_owned(),
                    enabled: true,
                }],
            );
            let mut jobs = Fifo::default();
            let arm_polishing = enqueue(
                &mut jobs,
                utterance("امضا", "fa"),
                (),
                AppCategory::Messaging,
                false,
                &cfg,
            );
            assert!(!arm_polishing, "snippet match must not arm AI polishing");
            assert!(jobs.start_next().is_none(), "snippet match must never dispatch AI");
            let job = jobs.pop_ready().expect("snippet match must be immediately ready offline");
            assert!(job.provider.is_none());
            assert!(job.ai_input.is_empty());
            assert_eq!(job.text, expansion);
        }
    }

    #[test]
    fn mixed_text_with_snippet_skips_ai_and_preserves_exact_expansion() {
        let expansion = "  secret-key: 1234  \n  do not rewrite!  ";
        let cfg = ai_enabled_cfg(
            WritingStyle::Formal,
            vec![SnippetRule {
                trigger: String::from("کلید من"),
                expansion: expansion.to_owned(),
                enabled: true,
            }],
        );
        let mut jobs = Fifo::default();
        let arm_polishing = enqueue(
            &mut jobs,
            utterance("سلام می کنم کلید من رو توی گیت هاب نذار ؟", "fa"),
            (),
            AppCategory::Messaging,
            false,
            &cfg,
        );
        assert!(!arm_polishing);
        assert!(jobs.start_next().is_none());
        let job = jobs.pop_ready().unwrap();
        assert!(job.provider.is_none());
        assert!(job.ai_input.is_empty());
        assert_eq!(job.text, format!("سلام می‌کنم {expansion} رو توی GitHub نذار؟"));
    }

    #[test]
    fn disabled_unmatched_and_private_marker_utterances_still_queue_ai() {
        let mut cfg = ai_enabled_cfg(
            WritingStyle::Formal,
            vec![
                SnippetRule {
                    trigger: String::from("خاموش"),
                    expansion: String::from("NEVER_USED"),
                    enabled: false,
                },
                SnippetRule {
                    trigger: String::from("امضا"),
                    expansion: String::from("Amin"),
                    enabled: true,
                },
            ],
        );
        cfg.custom_vocab.push(VocabRule {
            from: String::from("icon"),
            to: String::from("\u{e000}"),
            enabled: true,
        });

        for raw in [
            "خاموش و گیت هاب",
            "سلام امروز هوا خوبه",
            "\u{e000} icon https://example.org/\u{e000}",
        ] {
            let mut jobs = Fifo::default();
            let arm_polishing = enqueue(
                &mut jobs,
                utterance(raw, "fa"),
                (),
                AppCategory::Messaging,
                false,
                &cfg,
            );
            assert!(arm_polishing, "expected AI dispatch for `{raw}`");
            let (_, job) = jobs.start_next().expect("expected queued AI request");
            assert!(job.provider.is_some());
            assert!(!job.ai_input.is_empty());
            assert!(!job.ai_input.contains("NEVER_USED"));
            assert!(!job.ai_input.contains("Amin"));
        }
    }

    #[test]
    fn snippet_behind_in_flight_ai_waits_in_order_without_dispatching_ai() {
        let cfg = ai_enabled_cfg(
            WritingStyle::Formal,
            vec![SnippetRule {
                trigger: String::from("امضا"),
                expansion: String::from("Best,\n  Amin."),
                enabled: true,
            }],
        );
        let mut jobs = Fifo::default();
        assert!(enqueue(&mut jobs, utterance("سلام دنیا", "fa"), (), AppCategory::Messaging, false, &cfg));
        assert!(!enqueue(&mut jobs, utterance("امضا", "fa"), (), AppCategory::Messaging, false, &cfg));

        let (first_id, first) = jobs.start_next().unwrap();
        assert!(first.provider.is_some());
        assert!(jobs.pop_ready().is_none(), "snippet must wait behind earlier in-flight dictation");

        jobs.complete(first_id).unwrap().text = String::from("سلام دنیا.");
        assert_eq!(jobs.pop_ready().unwrap().text, "سلام دنیا.");

        assert!(jobs.start_next().is_none(), "snippet entry must never queue AI");
        let second = jobs.pop_ready().unwrap();
        assert!(second.provider.is_none());
        assert!(second.ai_input.is_empty());
        assert_eq!(second.text, "Best,\n  Amin.");
    }

    #[test]
    fn as_spoken_dry_run_and_pack_shadowed_snippet_behave_safely() {
        // AsSpoken does not expand snippets or queue AI.
        let as_spoken_cfg = ai_enabled_cfg(
            WritingStyle::AsSpoken,
            vec![SnippetRule {
                trigger: String::from("امضا"),
                expansion: String::from("Amin"),
                enabled: true,
            }],
        );
        let mut jobs = Fifo::default();
        assert!(!enqueue(&mut jobs, utterance("امضا", "fa"), (), AppCategory::Messaging, false, &as_spoken_cfg));
        assert!(jobs.start_next().is_none());
        assert_eq!(jobs.pop_ready().unwrap().text, "امضا");

        // Dry run keeps ordinary AI-eligible dictation local.
        let formal_cfg = ai_enabled_cfg(WritingStyle::Formal, Vec::new());
        let mut jobs = Fifo::default();
        assert!(!enqueue(&mut jobs, utterance("سلام دنیا", "fa"), (), AppCategory::Messaging, true, &formal_cfg));
        assert!(jobs.start_next().is_none());
        assert_eq!(jobs.pop_ready().unwrap().text, "سلام دنیا");

        // A snippet shadowed by a longer multi-word built-in pack must never leak into ai_input.
        let shadowed_cfg = ai_enabled_cfg(
            WritingStyle::Formal,
            vec![SnippetRule {
                trigger: String::from("جی پی تی"),
                expansion: String::from("PRIVATE_SNIPPET"),
                enabled: true,
            }],
        );
        let mut jobs = Fifo::default();
        assert!(enqueue(&mut jobs, utterance("چت جی پی تی", "fa"), (), AppCategory::Messaging, false, &shadowed_cfg));
        let (_, job) = jobs.start_next().unwrap();
        assert_eq!(job.text, "ChatGPT");
        assert!(!job.ai_input.contains("PRIVATE_SNIPPET"));
    }
}
