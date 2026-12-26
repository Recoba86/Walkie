// SPDX-License-Identifier: GPL-3.0-or-later
//
// Downmix and 16 kHz conversion — the two steps between what WASAPI hands us and
// the contract tinyasr requires (mono f32, exactly 16 000 Hz, range [-1, 1]).
//
// The device rate is whatever the endpoint offers (48 kHz for the headset that
// was measured here), so the resampler is built from the opened rate rather than
// assuming one. Two details decide whether the transcript loses its first
// syllable and its last word:
//
//   * Input that does not fill a whole chunk waits in `pending`; nothing is
//     padded, so the samples reach the filter in the order they arrived.
//   * The filter looks a little into the future, so at stop the input is padded
//     until the last real samples have been pushed out — the "tail flush".
//     Without it the final chunk (up to 21 ms) is simply missing, and the gate's
//     one-word tail tolerance would then cover up a pipeline that dropped it.
//
// rubato reports `output_delay()` — 21 output frames for 48k -> 16k with a
// 128-tap filter. It is deliberately *not* subtracted: the emitted stream was
// measured to be sample-aligned with the input already (a step at input 24000
// lands at output 8000, `tests::a_step_stays_aligned_and_the_tail_survives`
// pins that), and skipping the reported delay moved the audio 1.3 ms early and
// discarded the first 1.3 ms of speech. The flush pads with the last sample seen
// rather than with zeros, so the filter's look-ahead does not fade the end out.

use rubato::{
    Resampler, SincFixedIn, SincInterpolationParameters, SincInterpolationType, WindowFunction,
};

use crate::SR;

/// §6.2 prescribes 1024-frame chunks for the resampler.
pub const CHUNK: usize = 1024;

/// Mean of the interleaved channels, clamped into the engine's [-1, 1] contract.
///
/// `out` is cleared first; the return value is the number of frames produced.
/// A stereo microphone whose right channel is dead would halve the level, which
/// §6.2 accepts as the default ("first channel" is a Phase 3 config option).
pub fn downmix(interleaved: &[f32], channels: usize, out: &mut Vec<f32>) -> usize {
    out.clear();
    if channels <= 1 {
        out.extend(interleaved.iter().map(|s| clean(*s)));
        return out.len();
    }
    if channels == 2 {
        // A fixed pair lets the compiler vectorize the common stereo case.
        let (pairs, _) = interleaved.as_chunks::<2>();
        out.extend(pairs.iter().map(|[left, right]| clean((left + right) * 0.5)));
        return out.len();
    }
    let scale = 1.0 / channels as f32;
    out.extend(interleaved.chunks_exact(channels).map(|f| clean(f.iter().sum::<f32>() * scale)));
    out.len()
}

/// The engine's contract, enforced at the last place that can break it.
fn clean(s: f32) -> f32 {
    if s.is_finite() { s.clamp(-1.0, 1.0) } else { 0.0 }
}

/// Convert one device-rate mono stream to 16 kHz, or pass it through when the
/// device is already at 16 kHz (then nothing may touch the samples).
pub struct To16k {
    /// `None` when the device rate is already the engine's rate.
    resampler: Option<SincFixedIn<f32>>,
    ratio: f64,
    /// Mono input not yet long enough to make a chunk.
    pending: Vec<f32>,
    /// Output scratch, sized from the resampler's own requirement.
    out: Vec<f32>,
    /// The last real sample, held through the flush so the tail keeps its level.
    last_real: f32,
    /// Real input frames accepted, and real output frames emitted.
    real_in: u64,
    emitted: u64,
    /// While flushing: the exact output length to reach, so the flush stops
    /// between two output samples instead of overshooting by a whole chunk.
    limit: Option<u64>,
}

impl To16k {
    pub fn new(from_rate: u32, chunk: usize) -> Result<Self, String> {
        let mut me = To16k {
            resampler: None,
            ratio: 1.0,
            pending: Vec::new(),
            out: Vec::new(),
            last_real: 0.0,
            real_in: 0,
            emitted: 0,
            limit: None,
        };
        if from_rate as usize == SR {
            return Ok(me);
        }
        if from_rate == 0 {
            return Err(String::from("the device reported a sample rate of 0 Hz"));
        }
        if chunk == 0 {
            return Err(String::from("the resampler requires a non-empty input chunk"));
        }
        let ratio = SR as f64 / from_rate as f64;
        let params = SincInterpolationParameters {
            sinc_len: 128,
            // Relative to the lower of the two Nyquist frequencies: 0.95 keeps the
            // passband up to ~7.6 kHz and leaves the filter room to roll off.
            f_cutoff: 0.95,
            interpolation: SincInterpolationType::Linear,
            oversampling_factor: 256,
            window: WindowFunction::BlackmanHarris2,
        };
        let r = SincFixedIn::<f32>::new(ratio, 1.0, params, chunk, 1).map_err(|e| {
            format!("rubato could not build a {from_rate} Hz -> {SR} Hz resampler: {e:?}")
        })?;
        me.pending = Vec::with_capacity(chunk);
        me.out = vec![0.0; r.output_frames_max()];
        me.ratio = ratio;
        me.resampler = Some(r);
        Ok(me)
    }

    /// True when this is resampling at all.
    pub fn resamples(&self) -> bool {
        self.resampler.is_some()
    }

    pub fn ratio(&self) -> f64 {
        self.ratio
    }

    /// Total real output frames emitted so far.
    pub fn emitted(&self) -> u64 {
        self.emitted
    }

    /// Feed device-rate mono samples; every complete 16 kHz chunk is handed to
    /// `sink`, in order.
    pub fn push(&mut self, mono: &[f32], sink: &mut dyn FnMut(&[f32])) -> Result<(), String> {
        if let Some(last) = mono.last() {
            self.last_real = *last;
        }
        if self.resampler.is_none() {
            sink(mono);
            self.real_in += mono.len() as u64;
            self.emitted += mono.len() as u64;
            return Ok(());
        }
        self.real_in += mono.len() as u64;
        // A delayed reader can supply several chunks at once. Fill just one
        // fixed-size filter input at a time so the backlog never needs shifting.
        let need = self.next_chunk();
        let mut rest = mono;
        while !rest.is_empty() {
            let take = rest.len().min(need - self.pending.len());
            self.pending.extend_from_slice(&rest[..take]);
            rest = &rest[take..];
            if self.pending.len() == need {
                self.step(sink, need)?;
            }
        }
        Ok(())
    }

    /// Push the filter's tail out and stop. Call once, at the end of the stream:
    /// after it the output holds exactly `round(real_in * ratio)` frames, with
    /// the last of the real audio included rather than left inside the filter.
    pub fn flush(&mut self, sink: &mut dyn FnMut(&[f32])) -> Result<u64, String> {
        if self.resampler.is_none() {
            return Ok(self.emitted);
        }
        let target = (self.real_in as f64 * self.ratio).round() as u64;
        self.limit = Some(target);
        while self.emitted < target {
            let need = self.next_chunk();
            if self.pending.len() < need {
                // Hold the last real sample instead of fading to zero: the
                // filter's look-ahead then continues the audio it already has,
                // and the tail keeps its level all the way to the last sample.
                self.pending.resize(need, self.last_real);
            }
            let before = self.emitted;
            self.step(sink, need)?;
            if self.emitted == before {
                return Err(String::from(
                    "the resampler produced no output while flushing its tail",
                ));
            }
        }
        self.limit = None;
        Ok(self.emitted)
    }

    fn next_chunk(&self) -> usize {
        self.resampler.as_ref().map(|r| r.input_frames_next()).unwrap_or(0)
    }

    /// One chunk through the filter.
    fn step(&mut self, sink: &mut dyn FnMut(&[f32]), need: usize) -> Result<(), String> {
        let Some(r) = self.resampler.as_mut() else {
            return Ok(());
        };
        let produced = {
            let input: &[f32] = &self.pending[..need];
            let wave_in = std::slice::from_ref(&input);
            let mut out_slice: &mut [f32] = &mut self.out[..];
            let wave_out = std::slice::from_mut(&mut out_slice);
            match r.process_into_buffer(wave_in, wave_out, None) {
                Ok((_, produced)) => produced,
                Err(e) => return Err(format!("the resampler failed on a {need}-frame chunk: {e}")),
            }
        };
        self.pending.clear();

        let count = produced.min(self.out.len());
        // Clamp sinc overshoot back into the engine's [-1, 1] contract so live
        // input matches tapped WAV playback bit-for-bit.
        for s in &mut self.out[..count] {
            *s = clean(*s);
        }
        let mut frames: &[f32] = &self.out[..count];
        if let Some(limit) = self.limit {
            let room = limit.saturating_sub(self.emitted) as usize;
            if frames.len() > room {
                frames = &frames[..room];
            }
        }
        if !frames.is_empty() {
            self.emitted += frames.len() as u64;
            sink(frames);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::PI;

    /// Run a whole buffer through in the chunks capture uses, then flush.
    fn run(input: &[f32]) -> Vec<f32> {
        let mut r = To16k::new(48_000, CHUNK).unwrap();
        let mut out = Vec::new();
        for part in input.chunks(CHUNK) {
            r.push(part, &mut |s| out.extend_from_slice(s)).unwrap();
        }
        r.flush(&mut |s| out.extend_from_slice(s)).unwrap();
        out
    }

    #[test]
    fn a_step_stays_aligned_and_the_tail_survives() {
        // One second of "silence then speech": input sample 24000 is the third
        // output sample after 8000, so the edge must land on 8000 and not on
        // 8000 plus the filter's latency.
        let mut input = vec![0.0f32; 24_000];
        input.extend(std::iter::repeat_n(1.0f32, 24_000));
        let out = run(&input);

        assert_eq!(out.len(), 16_000, "the flushed stream must be exactly 1/3 of the input");
        let mid = out.iter().position(|s| *s > 0.5).expect("the step never arrived");
        assert!(
            mid.abs_diff(8_000) <= 2,
            "the step landed at {mid}, not 8000 — the stream is offset"
        );
        assert!(out[7_900] < 0.02, "the silence before the step is not silent: {}", out[7_900]);
        // The last sample is real audio at full level: had the tail been left in
        // the filter it would be missing, and had it been padded with zeros the
        // filter's look-ahead would have faded it out.
        assert!(out[15_999] > 0.98, "the tail was not flushed: {}", out[15_999]);
        assert!(out[15_900..].iter().all(|s| *s > 0.98), "the tail faded out");
        // The silence before the edge is silence (the last few samples are the
        // edge's own pre-ringing, which is what a linear-phase filter does).
        assert!(out[..7_990].iter().all(|s| s.abs() < 0.02));
    }

    #[test]
    fn the_output_rate_is_exactly_one_third_of_the_input() {
        // The tap is what the engine hears: if a chunk of 1024 device frames came
        // out as any number but ~341 samples, the speech would be pitched and the
        // transcript would be of audio that never existed.
        let mut r = To16k::new(48_000, CHUNK).unwrap();
        let input = vec![0.0f32; CHUNK];
        let mut chunk_out = Vec::new();
        for _ in 0..10 {
            let before = r.emitted();
            r.push(&input, &mut |_| {}).unwrap();
            chunk_out.push(r.emitted() - before);
        }
        // The first chunk also carries the filter's warm-up, so only the steady
        // state has to be 1024/3 per chunk — and it must not drift.
        for (i, count) in chunk_out.iter().enumerate().skip(1) {
            assert!(count.abs_diff(341) <= 2, "chunk {i} of 1024 frames became {count} samples");
        }
        let steady: u64 = chunk_out[1..].iter().sum();
        assert!(steady.abs_diff(9 * 341) <= 18, "nine chunks produced {steady} samples, expected ~3069");
        // Nothing has been invented at the end: the 16 kHz stream so far is short
        // of the true length by less than one chunk, and the flush fills exactly
        // that much — no more.
        let before_flush = r.emitted();
        assert!(before_flush <= 3_413 && 3_413 - before_flush < 400, "{before_flush} frames after 10240");
        let mut flushed = 0u64;
        r.flush(&mut |s| flushed += s.len() as u64).unwrap();
        assert_eq!(r.emitted(), 3_413);
        assert_eq!(flushed, 3_413 - before_flush);
    }

    #[test]
    fn content_above_the_new_nyquist_is_removed() {
        // 12 kHz is above 8 kHz, so decimating to 16 kHz would alias it down to
        // 4 kHz without a filter.
        let tone: Vec<f32> = (0..48_000)
            .map(|i| 0.25 * (2.0 * PI * 12_000.0 * i as f32 / 48_000.0).sin())
            .collect();
        let out = run(&tone);
        let rms = (out[100..out.len() - 100].iter().map(|s| s * s).sum::<f32>()
            / (out.len() - 200) as f32)
            .sqrt();
        let before = 0.25 / 2.0f32.sqrt();
        assert!(rms < before * 0.02, "12 kHz survived at {rms:.4} of an input RMS of {before:.4}");
    }

    #[test]
    fn a_native_16k_device_is_passed_through_untouched() {
        let mut r = To16k::new(16_000, CHUNK).unwrap();
        assert!(!r.resamples());
        let input: Vec<f32> = (0..320).map(|i| i as f32 / 320.0).collect();
        let mut out = Vec::new();
        r.push(&input, &mut |s| out.extend_from_slice(s)).unwrap();
        r.flush(&mut |s| out.extend_from_slice(s)).unwrap();
        assert_eq!(out, input);
    }

    #[test]
    fn irregular_and_large_reads_use_one_chunk_and_preserve_every_sample() {
        let input: Vec<f32> = (0..48_216).map(|n| (n as f32 * 0.125).sin()).collect();
        let expected = run(&input);
        let mut r = To16k::new(48_000, CHUNK).unwrap();
        let mut out = Vec::new();
        for part in [&input[..49], &input[49..8192], &input[8192..]] {
            r.push(part, &mut |s| out.extend_from_slice(s)).unwrap();
            assert!(r.pending.len() < CHUNK);
            assert_eq!(r.pending.capacity(), CHUNK);
        }
        r.flush(&mut |s| out.extend_from_slice(s)).unwrap();
        assert_eq!(out, expected);
        assert!(To16k::new(48_000, 0).is_err());
    }

    #[test]
    fn downmix_averages_channels_and_enforces_the_contract() {
        let mut out = Vec::new();
        assert_eq!(downmix(&[0.5, 0.1, -0.5, -0.1], 2, &mut out), 2);
        assert!((out[0] - 0.3).abs() < 1e-6 && (out[1] + 0.3).abs() < 1e-6);
        assert_eq!(downmix(&[f32::NAN, 4.0, -4.0], 1, &mut out), 3);
        assert_eq!(out, [0.0, 1.0, -1.0]);
        assert_eq!(downmix(&[f32::NAN, 1.0, 3.0, 1.0, 0.25], 2, &mut out), 2);
        assert_eq!(out, [0.0, 1.0]);
        assert_eq!(downmix(&[0.0, -1.0, -0.5], 3, &mut out), 1);
        assert_eq!(out, [-0.5]);
    }

    #[test]
    fn output_never_exceeds_unit_range_on_full_scale_step() {
        let mut input = vec![-1.0f32; 24_000];
        input.extend(std::iter::repeat_n(1.0f32, 24_000));
        let out = run(&input);
        assert!(out.iter().all(|&s| s.is_finite() && (-1.0..=1.0).contains(&s)));
    }
}
