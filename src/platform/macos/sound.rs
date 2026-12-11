// SPDX-License-Identifier: GPL-3.0-or-later
//
// Lightweight non-blocking macOS audio feedback cues via `NSSound`.

use dispatch2::DispatchQueue;
use objc2_app_kit::NSSound;
use objc2_foundation::NSString;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cue {
    Start,
    HandsFree,
    Stop,
    Cancel,
}

pub fn play(cue: Cue, enabled: bool) {
    if !enabled {
        return;
    }
    let name = match cue {
        Cue::Start => "Tink",
        Cue::HandsFree => "Pop",
        Cue::Stop => "Bottle",
        Cue::Cancel => "Basso",
    };
    DispatchQueue::main().exec_async(move || {
        let ns_name = NSString::from_str(name);
        if let Some(sound) = NSSound::soundNamed(&ns_name) {
            sound.setVolume(0.22);
            sound.stop();
            sound.play();
        }
    });
}
