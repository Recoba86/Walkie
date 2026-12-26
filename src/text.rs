// SPDX-License-Identifier: GPL-3.0-or-later
//
// Text bookkeeping for tinyasr's event stream.
//
// Partial words may be previewed, but only final text goes to the caret.

use tinyasr::{Event, Word};

#[derive(Default)]
pub struct Text {
    pub text: String,
    pub words: usize,
    pub commits: usize,
    pub partials: usize,
    pub eous: usize,
    pub lang: String,
}

impl Text {
    pub fn take(&mut self, events: Vec<Event>) {
        self.take_with_preview(events, None);
    }

    /// Accumulate committed text once. If requested, render the latest open
    /// sentence into a reusable buffer, leaving the committed text untouched.
    /// Returns true only when a new preview is available.
    pub fn take_with_preview(&mut self, events: Vec<Event>, preview: Option<&mut String>) -> bool {
        let mut changed = false;
        let mut partial = None;
        for e in events {
            match e {
                Event::Commit(words) => {
                    self.commits += 1;
                    self.words += words.len();
                    append_words(&mut self.text, &words);
                    partial = None;
                    changed = true;
                }
                // Only emitted with tinypar bound; Phase 0 never binds it.
                Event::Replace(words) => {
                    self.words = words.len();
                    self.text.clear();
                    append_words(&mut self.text, &words);
                    partial = None;
                    changed = true;
                }
                Event::Partial { open, tail } => {
                    self.partials += 1;
                    if preview.is_some() {
                        partial = Some((open, tail));
                        changed = true;
                    }
                }
                Event::Language(l) => self.lang = l,
                Event::Eou { .. } => self.eous += 1,
            }
        }
        let Some(out) = preview.filter(|_| changed) else { return false };
        out.clone_from(&self.text);
        if let Some((open, tail)) = partial {
            append_words(out, &open);
            append_words(out, &tail);
        }
        true
    }
}

/// The library's spacing rule: `join` words are written without a space.
pub fn append_words(buf: &mut String, words: &[Word]) {
    for w in words {
        if !buf.is_empty() && !w.join {
            buf.push(' ');
        }
        buf.push_str(&w.text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_words_can_change_and_join_but_never_reach_the_final_text() {
        let word = |text: &str, join| Word { text: text.into(), join, start: 0., end: 1. };
        let mut acc = Text::default();
        let mut view = String::new();
        let events = vec![
            Event::Commit(vec![word("سلام", false)]),
            Event::Partial { open: vec![word("،", true)], tail: vec![word("دنیا", false)] },
        ];
        assert!(acc.take_with_preview(events, Some(&mut view)));
        assert_eq!(view, "سلام، دنیا");
        assert!(!acc.take_with_preview(vec![Event::Language("fa".into())], Some(&mut view)));
        assert_eq!(acc.text, "سلام");
        let update = Event::Partial { open: vec![], tail: vec![word("!", true)] };
        assert!(acc.take_with_preview(vec![update], Some(&mut view)));
        assert_eq!(view, "سلام!");
        let final_words = Event::Commit(vec![word("دوست", false), word("من", false)]);
        assert!(acc.take_with_preview(vec![final_words], Some(&mut view)));
        assert_eq!(view, "سلام دوست من");
        acc.take(vec![Event::Partial { open: vec![word("draft", false)], tail: vec![] }]);
        assert_eq!(acc.text, view);
        assert_eq!((acc.words, acc.commits, acc.partials), (3, 2, 3));
        assert_eq!(acc.lang, "fa");
    }

    #[test]
    fn full_replacement_updates_word_count_without_adding_commits() {
        let word = |text: &str, join| Word {
            text: text.into(),
            join,
            start: 0.,
            end: 1.,
        };
        let mut text = Text::default();
        text.take(vec![
            Event::Commit(vec![word("draft", false)]),
            Event::Replace(vec![word("سلام", false), word("!", true)]),
        ]);
        assert_eq!(text.text, "سلام!");
        assert_eq!(text.words, 2);
        assert_eq!(text.commits, 1);
    }
}
