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
use crate::polish::{self, PolishOptions, WritingStyle};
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

struct Job {
    utterance: Utterance,
    target: inject::Target,
    style: WritingStyle,
    /// The offline result; replaced by the polished text when that arrives.
    text: String,
    /// What the AI endpoint is given, when it is asked at all.
    ai_input: String,
    note: Option<String>,
    asked: bool,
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
        let style = cfg.styles.get(target.category);
        let opts = PolishOptions {
            style,
            category: target.category,
            lang: &utterance.lang,
            latinize_english_terms: cfg.latinize_english_terms,
            enabled_vocab_packs: &cfg.enabled_vocab_packs,
            custom_vocab: &cfg.custom_vocab,
            snippets: &cfg.snippets,
        };
        let text = polish::apply_offline(&utterance.text, &opts);
        // Keep `--dry-run` strictly local.
        let ask = !dry_run && !text.trim().is_empty() && ai_polish::should_run(&cfg.ai_polish, style);
        let ai_input = if ask {
            polish::apply_offline(&utterance.text, &PolishOptions { latinize_english_terms: false, ..opts })
        } else {
            String::new()
        };
        // With an older request pending the flag is already set, unless `Esc` has just
        // cleared it: setting it again would undo a cancel that is still on its way.
        let pending = self.jobs.entries.iter().any(|entry| entry.item.asked);
        self.jobs.push(Job { utterance, target, style, text, ai_input, note: None, asked: ask }, !ask);
        if ask && !pending {
            POLISHING.store(true, Ordering::Release);
        }
    }

    /// Take the answer of request `id`. An error keeps the offline text.
    pub fn polished(&mut self, id: u64, result: Result<String, String>) {
        if let Some(job) = self.jobs.complete(id) {
            match result {
                Ok(text) => job.text = text,
                Err(reason) => job.note = Some(reason),
            }
        }
    }

    /// Send the next request if one is due, or type the oldest finished dictation.
    /// Call until it returns `None`. After an `Esc` it does nothing: the queue is
    /// left for the `Cancel` event that is on its way to `clear` it.
    pub fn advance(&mut self, cfg: &Config, tx: &Sender<Event>, dry_run: bool) -> Option<Outcome> {
        let asked = self.jobs.entries.iter().filter(|entry| entry.item.asked).count();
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
        if matches!(front.state, State::Ready) && front.item.asked && asked == 1 && !cancel() {
            return None;
        }
        let job = self.jobs.pop_ready()?;
        Some(deliver(job, cfg, dry_run))
    }
}

fn request(id: u64, job: &Job, cfg: &Config, tx: &Sender<Event>) -> Result<(), String> {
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
    let Job { utterance, target, style, text, note, ai_input: _, asked: _ } = job;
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
    Outcome { utterance, target, style, text, detail, typed, note }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
