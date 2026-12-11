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
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<Result<CaptureSummary, String>>>,
}

impl Capture {
    /// Stop the device, take what the callback already wrote, flush the
    /// resampler's tail, and close the 16 kHz ring.
    pub fn stop(&mut self) -> Result<CaptureSummary, String> {
        self.stop.store(true, Ordering::Release);
        match self.handle.take() {
            Some(h) => h.join().map_err(|_| String::from("the capture thread panicked"))?,
            None => Err(String::from("capture was already stopped")),
        }
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        // Never leave a stream open, even on an error path (§8).
        self.stop.store(true, Ordering::Release);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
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
    let (tx, rx) = mpsc::channel::<Result<(CaptureInfo, Consumer), String>>();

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
        if tx.send(Ok((info, consumer))).is_err() {
            // The caller went away before the stream was reported ready.
            return Ok(opened.summary_before_pump());
        }
        opened.pump()
    });

    match rx.recv_timeout(OPEN_TIMEOUT) {
        Ok(Ok((info, consumer))) => Ok((Capture { info, stop, handle: Some(handle) }, consumer)),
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

struct Opened {
    info: CaptureInfo,
    /// `None` once the device has been stopped.
    stream: Option<Stream>,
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
    fn summary_before_pump(&self) -> CaptureSummary {
        CaptureSummary {
            elapsed_ms: 0.0,
            callbacks: self.stats.calls.load(Ordering::Relaxed),
            frames: self.stats.frames.load(Ordering::Relaxed),
            first_ms: self.stats.first_us.load(Ordering::Relaxed) as f64 / 1000.0,
            first_frames: self.stats.first_frames.load(Ordering::Relaxed) as usize,
            max_frames: self.stats.max_frames.load(Ordering::Relaxed) as usize,
            errors: self.stats.errors.load(Ordering::Relaxed),
            error: None,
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

        while !stop.load(Ordering::Acquire) {
            let got = self.raw.read(&mut scratch);
            if got == 0 {
                thread::sleep(POLL);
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

        Ok(CaptureSummary {
            elapsed_ms: t0.elapsed().as_secs_f64() * 1000.0,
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
        })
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
    let stream = build(&device, &config, samples, channels, raw_prod, stats.clone(), stop.clone(), start)
        .map_err(|e| format!("{name} at {rate} Hz, {channels} channel(s), {}: {e}", format_name(samples)))?;
    stream.play().map_err(|e| format!("{name} opened but would not start: {e}"))?;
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
        resampled,
        chunk: CHUNK,
    };
    let opened = Opened {
        info,
        stream: Some(stream),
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

fn select(host: &cpal::Host, want: Option<&str>) -> Result<Device, String> {
    let all: Vec<Device> = host
        .input_devices()
        .map_err(|e| format!("could not enumerate input devices: {e}"))?
        .collect();
    match want {
        Some(sub) => {
            let lower = sub.to_lowercase();
            all.into_iter()
                .find(|d| d.name().map(|n| n.to_lowercase().contains(&lower)).unwrap_or(false))
                .ok_or_else(|| {
                    format!("no input device matches {sub:?}\n  run `walkie-phase1 devices` to see what is there")
                })
        }
        None => host
            .default_input_device()
            .or_else(|| all.into_iter().next())
            .ok_or_else(|| {
                String::from(
                    "no input device\n  Windows may be blocking microphone access:\n  \
                     Settings > Privacy & security > Microphone  (ms-settings:privacy-microphone)",
                )
            }),
    }
}

fn build(
    device: &Device,
    config: &StreamConfig,
    samples: SampleFormat,
    channels: usize,
    producer: Producer,
    stats: Arc<CallbackStats>,
    stop: Arc<AtomicBool>,
    start: Instant,
) -> Result<Stream, String> {
    match samples {
        SampleFormat::F32 => make::<f32>(device, config, channels, producer, stats, stop, start),
        SampleFormat::I16 => make::<i16>(device, config, channels, producer, stats, stop, start),
        SampleFormat::U16 => make::<u16>(device, config, channels, producer, stats, stop, start),
        SampleFormat::I32 => make::<i32>(device, config, channels, producer, stats, stop, start),
        SampleFormat::U32 => make::<u32>(device, config, channels, producer, stats, stop, start),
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
    producer: Producer,
    stats: Arc<CallbackStats>,
    stop: Arc<AtomicBool>,
    start: Instant,
) -> Result<Stream, String> {
    let error_stats = stats.clone();
    let error_stop = stop;
    let on_error = move |e: cpal::StreamError| {
        error_stats.errors.fetch_add(1, Ordering::Relaxed);
        if let Ok(mut slot) = error_stats.error.lock() {
            if slot.is_none() {
                *slot = Some(e.to_string());
            }
        }
        error_stop.store(true, Ordering::Release);
    };
    let on_data = move |data: &[T], _: &cpal::InputCallbackInfo| {
        producer.write_frames_iter(data.iter().map(|s| s.to_f32()), channels);

        let frames = (data.len() / channels) as u64;
        let call = stats.calls.fetch_add(1, Ordering::Relaxed);
        stats.frames.fetch_add(frames, Ordering::Relaxed);
        stats.max_frames.fetch_max(frames, Ordering::Relaxed);
        if call == 0 {
            stats.first_frames.store(frames, Ordering::Relaxed);
            stats.first_us.store(start.elapsed().as_micros() as u64, Ordering::Relaxed);
        }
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
