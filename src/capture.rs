// SPDX-License-Identifier: GPL-3.0-or-later
//
// Microphone capture: the cpal stream, the WASAPI callback, and the thread that
// owns it.
//
// `cpal::Stream` is not `Send` (the WASAPI backend owns COM objects), so the
// stream cannot be built on one thread and kept on another: a dedicated thread
// builds it, plays it, and drops it. That same thread is the consumer of the raw
// ring, so it also does the downmix and the 16 kHz conversion — everything
// expensive stays off the audio callback, as §6.2 requires. The callback itself
// only converts samples and copies them into the ring.
//
// Ring sizes follow §6.2 (10 s) because tinyasr's own tests report a single
// `push` blocking for up to 3.1 s on old hardware: a 3 s stall must not lose
// speech. Overruns are counted, not hidden; `CaptureSummary` carries them.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{BufferSize, Device, SampleFormat, Stream, StreamConfig};

use crate::SR;
use crate::resample::{CHUNK, To16k, downmix};
use crate::ring::{Consumer, Producer, Ring};

/// §6.2: 10 s of device-rate audio in the raw ring.
pub const RAW_RING_SECONDS: usize = 10;
/// The 16 kHz ring the decoder reads; the same 10 s of headroom, 16x cheaper.
pub const OUT_RING_SECONDS: usize = 10;
/// How often the owner thread looks for new audio. Not an audio block: it only
/// bounds how long a frame waits in the ring before it is resampled.
const POLL: Duration = Duration::from_millis(4);
/// How long to wait for the device to open before giving up on it.
const OPEN_TIMEOUT: Duration = Duration::from_secs(10);

/// What the device turned out to be, known once the stream is playing.
#[derive(Clone)]
pub struct CaptureInfo {
    pub host: String,
    pub device: String,
    pub rate: u32,
    pub channels: usize,
    pub format: String,
    /// Milliseconds from asking for the stream to it playing.
    pub open_ms: f64,
    /// The clock `CallbackStats::first_us` counts from.
    pub opened_at: Instant,
    pub resampled: bool,
    /// Device-rate frames per resampler chunk (§6.2: 1024).
    pub chunk: usize,
}

/// What one capture run did. Timings are measured, not assumed: WASAPI reports
/// `SupportedBufferSize::Range { min: 0, max: u32::MAX }`, so the buffer size is
/// `BufferSize::Default` and what the device actually uses has to be observed.
pub struct CaptureSummary {
    pub elapsed_ms: f64,
    pub callbacks: u64,
    pub frames: u64,
    /// Milliseconds from `start()` to the first callback, and its frame count.
    pub first_ms: f64,
    pub first_frames: usize,
    pub max_frames: usize,
    pub errors: u64,
    pub error: Option<String>,
    /// Samples dropped because a ring was full.
    pub dropped_in: u64,
    pub dropped_out: u64,
    /// 16 kHz samples handed to the decoder's ring.
    pub written_out: u64,
}

#[derive(Default)]
struct CallbackStats {
    calls: AtomicU64,
    frames: AtomicU64,
    first_frames: AtomicU64,
    max_frames: AtomicU64,
    first_us: AtomicU64,
    errors: AtomicU64,
    error: Mutex<Option<String>>,
}

pub struct Capture {
    pub info: CaptureInfo,
    stats: Arc<CallbackStats>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<Result<CaptureSummary, String>>>,
}

impl Capture {
    /// When the first sample the device delivered was captured, or `None` before
    /// the first callback. Key-up cutoffs are measured from here: the stream runs
    /// before `start` returns, so any later reference would trim the tail.
    pub fn first_sample_at(&self) -> Option<Instant> {
        if self.stats.calls.load(Ordering::Acquire) == 0 {
            return None;
        }
        let first = self.info.opened_at + Duration::from_micros(self.stats.first_us.load(Ordering::Relaxed));
        let frames = self.stats.first_frames.load(Ordering::Relaxed) as f64;
        let buffered = Duration::from_secs_f64(frames / f64::from(self.info.rate.max(1)));
        first.checked_sub(buffered)
    }

    /// Stop the device, take what the callback already wrote, flush the
    /// resampler's tail, and close the 16 kHz ring.
    pub fn stop(&mut self) -> Result<CaptureSummary, String> {
        let handle = self.handle.take().ok_or_else(|| String::from("capture was already stopped"))?;
        self.stop.store(true, Ordering::Release);
        // Wake an idle pump immediately when the key is released.
        handle.thread().unpark();
        handle.join().map_err(|_| String::from("the capture thread panicked"))?
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        // Never leave a stream open, even on an error path (§8).
        if self.handle.is_some() {
            let _ = self.stop();
        }
    }
}

/// Open the microphone and start capturing. `want` selects a device by a
/// case-insensitive part of its name; `None` takes the host default.
///
/// The returned consumer yields mono f32 at exactly 16 000 Hz, from the instant
/// the device starts delivering audio.
pub fn start(want: Option<&str>) -> Result<(Capture, Consumer), String> {
    let want = want.map(str::to_owned);
    let stop = Arc::new(AtomicBool::new(false));
    let (tx, rx) = mpsc::channel::<Result<(CaptureInfo, Arc<CallbackStats>, Consumer), String>>();

    let thread_stop = stop.clone();
    let handle = thread::spawn(move || {
        let mut opened = match open(want, &thread_stop) {
            Ok(v) => v,
            Err(e) => {
                let _ = tx.send(Err(e));
                return Err(String::from("the device could not be opened"));
            }
        };
        let info = opened.info.clone();
        // `open` hands the 16 kHz reader out and keeps the writer.
        let consumer = match opened.out_consumer.take() {
            Some(c) => c,
            None => return Err(String::from("internal: the capture ring was handed out twice")),
        };
        if tx.send(Ok((info, opened.stats.clone(), consumer))).is_err() {
            // The caller went away before the stream was reported ready.
            return Ok(opened.summary(0.0));
        }
        opened.pump()
    });

    match rx.recv_timeout(OPEN_TIMEOUT) {
        Ok(Ok((info, stats, consumer))) => {
            Ok((Capture { info, stats, stop, handle: Some(handle) }, consumer))
        }
        Ok(Err(e)) => {
            let _ = handle.join();
            Err(e)
        }
        Err(mpsc::RecvTimeoutError::Timeout) => {
            stop.store(true, Ordering::Release);
            // Do not join `handle`: if the audio driver is hung inside `open()`,
            // joining here would defeat OPEN_TIMEOUT and freeze the caller forever.
            drop(handle);
            Err(format!(
                "the input device did not open within {} s — another application may be holding it",
                OPEN_TIMEOUT.as_secs()
            ))
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            let _ = handle.join();
            Err(String::from("the audio capture thread exited unexpectedly while opening the device"))
        }
    }
}

/// An open stream that is really stopped when it goes away.
///
/// cpal's CoreAudio backend keeps a reference cycle for a device picked by name
/// (its disconnect listener owns the stream), so dropping the `Stream` alone
/// neither stops the audio unit nor frees what its callback owns: the microphone
/// stayed live for the life of the process, one more unit per dictation. Pausing
/// stops it explicitly, and emptying `slot` frees the ring even if cpal leaks.
struct Mic {
    stream: Stream,
    slot: RawSlot,
}

type RawSlot = Arc<Mutex<Option<Producer>>>;

impl Drop for Mic {
    fn drop(&mut self) {
        let _ = self.stream.pause();
        if let Ok(mut slot) = self.slot.lock() {
            *slot = None;
        }
    }
}

/// How long a stream that has delivered audio may stay silent (no callbacks at
/// all, not quiet audio) before the device counts as lost. CoreAudio does not
/// report the default device going away, so silence is the only sign.
const STALL_LIMIT: Duration = Duration::from_secs(3);

/// Tracks callback progress; `stalled` is true once a running stream went quiet.
struct Stall {
    calls: u64,
    since: Instant,
}

impl Stall {
    fn stalled(&mut self, calls: u64, now: Instant) -> bool {
        if calls != self.calls {
            self.calls = calls;
            self.since = now;
        }
        calls > 0 && now.saturating_duration_since(self.since) >= STALL_LIMIT
    }
}

struct Opened {
    info: CaptureInfo,
    /// `None` once the device has been stopped.
    stream: Option<Mic>,
    /// Left here only to be handed to the caller of `start`.
    out_consumer: Option<Consumer>,
    raw: Consumer,
    out: Producer,
    down: To16k,
    channels: usize,
    stats: Arc<CallbackStats>,
    stop: Arc<AtomicBool>,
}

impl Opened {
    fn summary(&self, elapsed_ms: f64) -> CaptureSummary {
        CaptureSummary {
            elapsed_ms,
            callbacks: self.stats.calls.load(Ordering::Relaxed),
            frames: self.stats.frames.load(Ordering::Relaxed),
            first_ms: self.stats.first_us.load(Ordering::Relaxed) as f64 / 1000.0,
            first_frames: self.stats.first_frames.load(Ordering::Relaxed) as usize,
            max_frames: self.stats.max_frames.load(Ordering::Relaxed) as usize,
            errors: self.stats.errors.load(Ordering::Relaxed),
            error: self.stats.error.lock().ok().and_then(|g| g.clone()),
            dropped_in: self.raw.dropped(),
            dropped_out: self.out.dropped(),
            written_out: self.out.written(),
        }
    }

    /// Read the raw ring, downmix, resample, and write 16 kHz audio out, until
    /// asked to stop; then drain, flush and close.
    fn pump(&mut self) -> Result<CaptureSummary, String> {
        let stop = self.stop.clone();
        let t0 = Instant::now();
        let channels = self.channels;
        let mut scratch = vec![0f32; 8192 * channels];
        let mut mono: Vec<f32> = Vec::with_capacity(8192);

        let mut stall = Stall { calls: 0, since: t0 };

        while !stop.load(Ordering::Acquire) {
            let got = self.raw.read(&mut scratch);
            if got == 0 {
                if stall.stalled(self.stats.calls.load(Ordering::Relaxed), Instant::now()) {
                    self.stats.errors.fetch_add(1, Ordering::Relaxed);
                    if let Ok(mut error) = self.stats.error.lock() {
                        error.get_or_insert_with(|| String::from("the microphone stopped delivering audio"));
                    }
                    break;
                }
                thread::park_timeout(POLL);
                continue;
            }
            self.consume(&scratch[..got], channels, &mut mono)?;
        }

        // Stop the device first, then take what the callback already wrote: the
        // frames still in the ring are real audio, and dropping them would
        // truncate the utterance at an arbitrary point.
        if let Some(stream) = self.stream.take() {
            drop(stream);
        }
        loop {
            let got = self.raw.read(&mut scratch);
            if got == 0 {
                break;
            }
            self.consume(&scratch[..got], channels, &mut mono)?;
        }
        // Push the filter's tail out, so the last phoneme reaches the decoder.
        let out = &self.out;
        self.down.flush(&mut |s| {
            out.write(s);
        })?;
        self.out.close();

        Ok(self.summary(t0.elapsed().as_secs_f64() * 1000.0))
    }

    fn consume(&mut self, interleaved: &[f32], channels: usize, mono: &mut Vec<f32>) -> Result<(), String> {
        downmix(interleaved, channels, mono);
        let out = &self.out;
        self.down.push(mono.as_slice(), &mut |s| {
            out.write(s);
        })
    }
}

fn open(want: Option<String>, stop: &Arc<AtomicBool>) -> Result<Opened, String> {
    let host = cpal::default_host();
    let host_name = host.id().name().to_owned();
    let device = select(&host, want.as_deref())?;
    let name = device.name().map_err(|e| format!("could not read the device name: {e}"))?;

    let supported = device
        .default_input_config()
        .map_err(|e| format!("{name}: no usable default input format ({e})"))?;
    let samples = supported.sample_format();
    let mut config: StreamConfig = supported.clone().into();
    // WASAPI reports Range { 0 ..= u32::MAX }, which cannot be honoured; the
    // device's own default is what shared mode actually uses.
    config.buffer_size = BufferSize::Default;
    let channels = config.channels as usize;
    let rate = config.sample_rate.0;
    if channels == 0 {
        return Err(format!("{name}: the device reports 0 channels"));
    }

    // §6.2: 10 s of raw audio, and 10 s of 16 kHz audio for the decoder.
    let raw_cap = (rate as usize).saturating_mul(channels).saturating_mul(RAW_RING_SECONDS);
    let (raw_prod, raw_cons) = Ring::new(raw_cap);
    let (out_prod, out_cons) = Ring::new(SR * OUT_RING_SECONDS);
    let down = To16k::new(rate, CHUNK)?;
    let resampled = down.resamples();

    let stats = Arc::new(CallbackStats::default());
    let start = Instant::now();
    let slot: RawSlot = Arc::new(Mutex::new(Some(raw_prod)));
    let stream = build(&device, &config, samples, channels, slot.clone(), stats.clone(), stop.clone(), start)
        .map_err(|e| format!("{name} at {rate} Hz, {channels} channel(s), {}: {e}", format_name(samples)))?;
    let mic = Mic { stream, slot };
    mic.stream.play().map_err(|e| format!("{name} opened but would not start: {e}"))?;
    let open_ms = start.elapsed().as_secs_f64() * 1000.0;

    if stop.load(Ordering::Acquire) {
        return Err(String::from("capture was stopped while the device was opening"));
    }

    let info = CaptureInfo {
        host: host_name,
        device: name,
        rate,
        channels,
        format: format_name(samples),
        open_ms,
        opened_at: start,
        resampled,
        chunk: CHUNK,
    };
    let opened = Opened {
        info,
        stream: Some(mic),
        out_consumer: Some(out_cons),
        raw: raw_cons,
        out: out_prod,
        down,
        channels,
        stop: stop.clone(),
        stats,
    };
    Ok(opened)
}

/// Names of the input devices this machine offers, for the settings picker. It
/// opens nothing: the next utterance opens whichever one was chosen.
pub fn devices() -> Result<Vec<String>, String> {
    let host = cpal::default_host();
    let all = host
        .input_devices()
        .map_err(|e| format!("could not list input devices: {e}"))?;
    Ok(all.filter_map(|d| d.name().ok()).collect())
}

/// The saved name exactly if it is there, otherwise the first name containing it
/// (`--device` takes a part of a name): "AirPods" must not pick "Sam's AirPods Pro"
/// while a device called just that is connected.
fn pick_name<T>(names: impl Iterator<Item = (T, String)>, want: &str) -> Option<T> {
    let lower = want.to_lowercase();
    let mut case_insensitive = None;
    let mut partial = None;
    for (device, name) in names {
        if name == want {
            return Some(device);
        }
        if case_insensitive.is_none() {
            let folded = name.to_lowercase();
            if folded == lower {
                case_insensitive = Some(device);
            } else if partial.is_none() && folded.contains(&lower) {
                partial = Some(device);
            }
        }
    }
    case_insensitive.or(partial)
}

fn select(host: &cpal::Host, want: Option<&str>) -> Result<Device, String> {
    // CPAL queries supported formats on every enumerated device. Avoid that
    // work on each key-down when the system can give us its default directly.
    if want.is_none()
        && let Some(device) = host.default_input_device()
    {
        return Ok(device);
    }
    let mut inputs = host
        .input_devices()
        .map_err(|e| format!("could not enumerate input devices: {e}"))?;
    match want {
        Some(want) => {
            let names = inputs.map(|device| {
                let name = device.name().unwrap_or_default();
                (device, name)
            });
            pick_name(names, want).ok_or_else(|| {
                format!("the microphone {want:?} is not connected — choose another one in Settings")
            })
        }
        None => inputs.next().ok_or_else(|| {
            if cfg!(target_os = "macos") {
                String::from(
                    "no input device\n  Check System Settings > Sound > Input and \
                     Privacy & Security > Microphone.",
                )
            } else if cfg!(windows) {
                String::from(
                    "no input device\n  Windows may be blocking microphone access:\n  \
                     Settings > Privacy & security > Microphone  (ms-settings:privacy-microphone)",
                )
            } else {
                String::from("no input device")
            }
        }),
    }
}

fn build(
    device: &Device,
    config: &StreamConfig,
    samples: SampleFormat,
    channels: usize,
    slot: RawSlot,
    stats: Arc<CallbackStats>,
    stop: Arc<AtomicBool>,
    start: Instant,
) -> Result<Stream, String> {
    match samples {
        SampleFormat::F32 => make::<f32>(device, config, channels, slot, stats, stop, start),
        SampleFormat::I16 => make::<i16>(device, config, channels, slot, stats, stop, start),
        SampleFormat::U16 => make::<u16>(device, config, channels, slot, stats, stop, start),
        SampleFormat::I32 => make::<i32>(device, config, channels, slot, stats, stop, start),
        SampleFormat::U32 => make::<u32>(device, config, channels, slot, stats, stop, start),
        other => Err(format!(
            "samples are {other:?}; only f32, i16, u16, i32 and u32 are handled"
        )),
    }
}

/// The callback does two things: convert directly into the ring (zero heap
/// allocations, frame-aligned on overrun), and count. On a fatal stream error
/// `stop` is signaled so `pump()` closes the output ring and surfaces `DeviceLost`.
fn make<T: cpal::SizedSample + ToF32>(
    device: &Device,
    config: &StreamConfig,
    channels: usize,
    slot: RawSlot,
    stats: Arc<CallbackStats>,
    stop: Arc<AtomicBool>,
    start: Instant,
) -> Result<Stream, String> {
    let error_stats = stats.clone();
    let error_stop = stop;
    let on_error = move |e: cpal::StreamError| {
        error_stats.errors.fetch_add(1, Ordering::Relaxed);
        if let Ok(mut slot) = error_stats.error.lock()
            && slot.is_none()
        {
            *slot = Some(e.to_string());
        }
        error_stop.store(true, Ordering::Release);
    };
    let on_data = move |data: &[T], _: &cpal::InputCallbackInfo| {
        // Uncontended while the stream runs: the only other holder is `Mic::drop`,
        // after which there is nothing left to record.
        let Ok(producer) = slot.try_lock() else { return };
        let Some(producer) = producer.as_ref() else { return };
        let frames = (data.len() / channels) as u64;
        // Publish the first callback's timing before any of its samples can
        // reach a reader that needs to enforce the key-up cutoff.
        if stats.calls.load(Ordering::Relaxed) == 0 {
            stats.first_frames.store(frames, Ordering::Relaxed);
            stats.first_us.store(start.elapsed().as_micros() as u64, Ordering::Relaxed);
        }
        stats.frames.fetch_add(frames, Ordering::Relaxed);
        stats.max_frames.fetch_max(frames, Ordering::Relaxed);
        stats.calls.fetch_add(1, Ordering::Release);
        producer.write_frames_iter(data.iter().map(|s| s.to_f32()), channels);
    };
    device
        .build_input_stream::<T, _, _>(config, on_data, on_error, None)
        .map_err(|e| format!("the input stream could not be built: {e}"))
}

/// cpal's sample types, converted to the engine's range without allocating.
trait ToF32: Copy {
    fn to_f32(self) -> f32;
}

impl ToF32 for f32 {
    fn to_f32(self) -> f32 {
        self
    }
}

impl ToF32 for i16 {
    fn to_f32(self) -> f32 {
        self as f32 / 32_768.0
    }
}

impl ToF32 for u16 {
    fn to_f32(self) -> f32 {
        (self as f32 - 32_768.0) / 32_768.0
    }
}

impl ToF32 for i32 {
    fn to_f32(self) -> f32 {
        self as f32 / 2_147_483_648.0
    }
}

impl ToF32 for u32 {
    fn to_f32(self) -> f32 {
        (self as f64 - 2_147_483_648.0) as f32 / 2_147_483_648.0
    }
}

fn format_name(f: SampleFormat) -> String {
    format!("{f:?}").to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_saved_microphone_name_is_matched_exactly_before_partially() {
        let names = ["Sam's AirPods Pro", "AIRPODS", "AirPods", "USB Mic"];
        let devices = || names.into_iter().map(String::from).enumerate();
        let mut visited = 0;
        let selected = pick_name(devices().inspect(|_| visited += 1), "AirPods");
        assert_eq!(selected, Some(2));
        assert_eq!(visited, 3, "stop querying devices at the first exact match");
        assert_eq!(pick_name(devices(), "airpods"), Some(1));
        assert_eq!(pick_name(devices(), "usb"), Some(3));
        assert_eq!(pick_name(devices(), "Studio Display"), None);
    }

    #[test]
    fn a_stream_is_lost_only_after_it_ran_and_then_went_silent() {
        let t0 = Instant::now();
        let mut stall = Stall { calls: 0, since: t0 };
        // A Bluetooth microphone may take seconds to deliver its first buffer.
        assert!(!stall.stalled(0, t0 + STALL_LIMIT * 3));
        assert!(!stall.stalled(1, t0 + STALL_LIMIT * 3));
        assert!(!stall.stalled(1, t0 + STALL_LIMIT * 3 + STALL_LIMIT / 2));
        assert!(!stall.stalled(2, t0 + STALL_LIMIT * 5));
        assert!(stall.stalled(2, t0 + STALL_LIMIT * 6));
    }
}
