// SPDX-License-Identifier: GPL-3.0-or-later
//
// Walkie — shared library.
//
// Everything the binaries need that is not itself a command line: reading the one
// WAV format the engine accepts, driving tinyasr (model load, Session streaming,
// full-context Transcription, the fixed-clock determinism pre-check), the text
// bookkeeping the library's events describe, the Win32 queries the reports need,
// and the small formatting helpers those reports are built from.
//
// The engine's audio contract is mono f32, exactly 16 000 Hz, range [-1, 1].
// tinyasr does no resampling and no channel handling, so nothing here accepts
// anything else rather than silently degrading the transcript. Phase 1 adds the
// path from a device to that contract: `capture` (cpal + the ring feed),
// `resample` (downmix, 48k/44.1k -> 16k with its delay and tail handled) and
// `ring` (the lock-free hand-off §6.2 puts between the two).
//
// `langs` is the model shelf: the packs that can be downloaded, the store of the
// ones that are here, and tinylid, which hears the language so the person does not
// have to say it.

pub mod ai_polish;
pub mod app;
pub mod capture;
pub mod config;
#[cfg(any(windows, target_os = "macos"))]
pub mod dictation;
pub mod engine;
pub mod gesture;
pub mod history;
pub mod langs;
pub mod polish;
pub mod ptt;
pub mod report;
pub mod resample;
pub mod ring;
pub mod secret;
pub mod sysinfo;
pub mod text;
pub mod translation;
#[cfg(any(windows, target_os = "macos"))]
pub mod tiny;
pub mod offline;
pub mod update;
pub mod wav;

// Platform pieces (Win32 on Windows, AppKit/CoreGraphics on macOS). Kept out of
// other targets so the audio pipeline and its tests still build anywhere.
#[cfg(any(windows, target_os = "macos"))]
pub mod platform;

/// tinyasr's sample rate; the only rate this library accepts.
pub const SR: usize = tinyasr::SAMPLE_RATE as usize;
