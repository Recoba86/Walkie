// SPDX-License-Identifier: GPL-3.0-or-later
//
// Lightweight non-blocking Windows audio cues played from `'static` in-memory
// 16-bit PCM WAV buffers via `PlaySoundW(SND_MEMORY | SND_ASYNC | SND_NODEFAULT)`.

use std::f32::consts::PI;
use std::sync::OnceLock;

use windows_sys::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cue {
    Start,
    HandsFree,
    Stop,
    Cancel,
}

fn synth_wav(freq_hz: f32, ms: usize, gain: f32) -> Vec<u8> {
    const RATE: u32 = 22_050;
    let samples = (RATE as usize * ms / 1000).max(1);
    let data_bytes = (samples * 2) as u32;
    let mut wav = Vec::with_capacity(44 + data_bytes as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&1u16.to_le_bytes()); // mono
    wav.extend_from_slice(&RATE.to_le_bytes());
    wav.extend_from_slice(&(RATE * 2).to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_bytes.to_le_bytes());

    for i in 0..samples {
        let t = i as f32 / RATE as f32;
        let pos = i as f32 / samples as f32;
        // Smooth Hann-like fade in/out so there is never an audio click.
        let env = (PI * pos).sin();
        let val = (2.0 * PI * freq_hz * t).sin() * env * gain;
        let s = (val.clamp(-1.0, 1.0) * i16::MAX as f32).round() as i16;
        wav.extend_from_slice(&s.to_le_bytes());
    }
    wav
}

fn cue_wav(cue: Cue) -> &'static [u8] {
    static START: OnceLock<Vec<u8>> = OnceLock::new();
    static HF: OnceLock<Vec<u8>> = OnceLock::new();
    static STOP: OnceLock<Vec<u8>> = OnceLock::new();
    static CANCEL: OnceLock<Vec<u8>> = OnceLock::new();
    match cue {
        Cue::Start => START.get_or_init(|| synth_wav(660.0, 32, 0.14)),
        Cue::HandsFree => HF.get_or_init(|| synth_wav(880.0, 48, 0.16)),
        Cue::Stop => STOP.get_or_init(|| synth_wav(520.0, 36, 0.14)),
        Cue::Cancel => CANCEL.get_or_init(|| synth_wav(320.0, 60, 0.15)),
    }
}

pub fn play(cue: Cue, enabled: bool) {
    if !enabled {
        return;
    }
    let wav = cue_wav(cue);
    // SAFETY: `wav` lives in a `'static OnceLock<Vec<u8>>`, so the memory buffer
    // remains valid for the entire asynchronous `PlaySoundW` playback lifetime.
    unsafe {
        PlaySoundW(
            wav.as_ptr().cast(),
            std::ptr::null_mut(),
            SND_MEMORY | SND_ASYNC | SND_NODEFAULT,
        );
    }
}
