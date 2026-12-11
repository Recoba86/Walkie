// SPDX-License-Identifier: GPL-3.0-or-later
//
// Text bookkeeping for tinyasr's event stream.
//
// Only `Commit` and the events `finish()` returns carry text that may ever be
// injected; `Partial` is counted here and never used.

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
        for e in events {
            match e {
                Event::Commit(words) => {
                    self.commits += 1;
                    self.words += words.len();
                    append_words(&mut self.text, &words);
                }
                // Only emitted with tinypar bound; Phase 0 never binds it.
                Event::Replace(words) => {
                    self.text.clear();
                    append_words(&mut self.text, &words);
                }
                Event::Partial { .. } => self.partials += 1,
                Event::Language(l) => self.lang = l,
                Event::Eou { .. } => self.eous += 1,
            }
        }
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
