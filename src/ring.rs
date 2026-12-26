// SPDX-License-Identifier: GPL-3.0-or-later
//
// A single-producer / single-consumer ring of f32 samples.
//
// §6.2 of the specification splits capture in two: the WASAPI callback does a
// copy into a ring and nothing else, and a consumer thread takes the audio out
// and does the expensive work. This is that ring — no locks, no allocation after
// construction, and no unsafe: samples are stored as their bit patterns in
// atomics, so the head/tail handshake is the only synchronisation needed.
//
// Overruns are counted rather than hidden. When the ring is full the producer
// drops the newest samples (dropping the oldest would race with a consumer that
// is reading that slot) and adds to the drop counter, which the reports surface
// as dropped audio. A stalled consumer is then visible in the numbers instead of
// silently shortening the transcript.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};

struct Shared {
    buf: Box<[AtomicU32]>,
    /// `buf.len() - 1`; the capacity is a power of two so indices wrap with a mask.
    mask: usize,
    /// Write index, owned by the producer.
    head: AtomicUsize,
    /// Read index, owned by the consumer.
    tail: AtomicUsize,
    /// Set when the producer will write no more, so the consumer can finish.
    closed: AtomicBool,
    written: AtomicU64,
    read: AtomicU64,
    dropped: AtomicU64,
}

impl Shared {
    /// Split a read or write into at most two contiguous runs across the wrap.
    fn runs(&self, start: usize, len: usize) -> [&[AtomicU32]; 2] {
        let start = start & self.mask;
        let first = len.min(self.buf.len() - start);
        [&self.buf[start..start + first], &self.buf[..len - first]]
    }
}

/// Create a connected pair: one producer (the audio callback) and one consumer
/// (the thread that downmixes, resamples and feeds the engine).
pub struct Ring;

impl Ring {
    /// `capacity_samples` is rounded up to a power of two.
    pub fn new(capacity_samples: usize) -> (Producer, Consumer) {
        let cap = capacity_samples
            .max(2)
            .checked_next_power_of_two()
            .unwrap_or(1usize << (usize::BITS - 1));
        let buf = (0..cap).map(|_| AtomicU32::new(0)).collect::<Vec<_>>().into_boxed_slice();
        let shared = Arc::new(Shared {
            buf,
            mask: cap - 1,
            head: AtomicUsize::new(0),
            tail: AtomicUsize::new(0),
            closed: AtomicBool::new(false),
            written: AtomicU64::new(0),
            read: AtomicU64::new(0),
            dropped: AtomicU64::new(0),
        });
        (Producer { shared: shared.clone() }, Consumer { shared })
    }
}

pub struct Producer {
    shared: Arc<Shared>,
}

impl Producer {
    /// Copy as much of `samples` as fits; returns how many were accepted.
    ///
    /// Allocation-free and lock-free, so this is safe on the audio callback. Any
    /// sample that does not fit is counted as dropped.
    pub fn write(&self, samples: &[f32]) -> usize {
        self.write_frames_iter(samples.iter().copied(), 1)
    }

    /// Write interleaved samples directly from an iterator without allocating,
    /// rounding down to whole `frame_stride`-sample frames on overrun so multi-channel
    /// streams (e.g. 3/5/6-channel mic arrays) never lose channel alignment.
    pub fn write_frames_iter<I>(&self, mut samples: I, frame_stride: usize) -> usize
    where
        I: ExactSizeIterator<Item = f32>,
    {
        let total = samples.len();
        let stride = frame_stride.max(1);
        let head = self.shared.head.load(Ordering::Relaxed);
        let tail = self.shared.tail.load(Ordering::Acquire);
        // The consumer only advances `tail`, so this can only underestimate space.
        let used = head.wrapping_sub(tail);
        let space = self.shared.buf.len().saturating_sub(used);
        let n = (total.min(space) / stride) * stride;
        if n > 0 {
            for run in self.shared.runs(head, n) {
                for (slot, sample) in run.iter().zip(&mut samples) {
                    slot.store(sample.to_bits(), Ordering::Relaxed);
                }
            }
            // Release: the samples written above are visible before the index is.
            self.shared.head.store(head.wrapping_add(n), Ordering::Release);
            self.shared.written.fetch_add(n as u64, Ordering::Relaxed);
        }
        if n < total {
            self.shared.dropped.fetch_add((total - n) as u64, Ordering::Relaxed);
        }
        n
    }

    /// No more samples will be written; the consumer may drain and finish.
    pub fn close(&self) {
        self.shared.closed.store(true, Ordering::Release);
    }

    pub fn written(&self) -> u64 {
        self.shared.written.load(Ordering::Relaxed)
    }

    pub fn dropped(&self) -> u64 {
        self.shared.dropped.load(Ordering::Relaxed)
    }

    pub fn capacity(&self) -> usize {
        self.shared.buf.len()
    }
}

impl Drop for Producer {
    fn drop(&mut self) {
        self.close();
    }
}

pub struct Consumer {
    shared: Arc<Shared>,
}

impl Consumer {
    /// Copy out as much as is available, up to `out.len()`; returns the count.
    pub fn read(&self, out: &mut [f32]) -> usize {
        let tail = self.shared.tail.load(Ordering::Relaxed);
        let head = self.shared.head.load(Ordering::Acquire);
        let n = out.len().min(head.wrapping_sub(tail));
        if n > 0 {
            let mut rest = out;
            for run in self.shared.runs(tail, n) {
                let (dest, remaining) = rest.split_at_mut(run.len());
                for (slot, sample) in run.iter().zip(dest) {
                    *sample = f32::from_bits(slot.load(Ordering::Relaxed));
                }
                rest = remaining;
            }
            self.shared.tail.store(tail.wrapping_add(n), Ordering::Release);
            self.shared.read.fetch_add(n as u64, Ordering::Relaxed);
        }
        n
    }

    /// A hint: samples the producer has written and this side has not read yet.
    pub fn available(&self) -> usize {
        let head = self.shared.head.load(Ordering::Acquire);
        let tail = self.shared.tail.load(Ordering::Relaxed);
        head.wrapping_sub(tail)
    }

    pub fn is_closed(&self) -> bool {
        self.shared.closed.load(Ordering::Acquire)
    }

    pub fn read_total(&self) -> u64 {
        self.shared.read.load(Ordering::Relaxed)
    }

    pub fn dropped(&self) -> u64 {
        self.shared.dropped.load(Ordering::Relaxed)
    }

    pub fn capacity(&self) -> usize {
        self.shared.buf.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_in_order() {
        let (p, c) = Ring::new(8);
        assert_eq!(p.write(&[1.0, 2.0, 3.0]), 3);
        let mut out = [0.0f32; 4];
        assert_eq!(c.read(&mut out), 3);
        assert_eq!(&out[..3], &[1.0, 2.0, 3.0]);
        assert_eq!(c.read(&mut out), 0);
        // Wrapping across the end of the buffer keeps the order.
        assert_eq!(p.write(&[4.0, 5.0, 6.0, 7.0, 8.0, 9.0]), 6);
        let mut out = [0.0f32; 6];
        assert_eq!(c.read(&mut out), 6);
        assert_eq!(out, [4.0, 5.0, 6.0, 7.0, 8.0, 9.0]);
        assert_eq!(p.written(), 9);
        assert_eq!(c.read_total(), 9);
        assert_eq!(p.dropped(), 0);
    }

    #[test]
    fn a_full_ring_counts_what_it_drops() {
        let (p, c) = Ring::new(4);
        assert_eq!(p.capacity(), 4);
        assert_eq!(p.write(&[9.0; 10]), 4);
        assert_eq!(p.dropped(), 6);
        let mut out = [0.0f32; 8];
        assert_eq!(c.read(&mut out), 4);
        // Room again, and the count keeps accumulating rather than resetting.
        assert_eq!(p.write(&[1.0; 5]), 4);
        assert_eq!(p.dropped(), 7);
        assert!(c.available() >= 4);
    }

    #[test]
    fn close_is_visible_to_the_consumer() {
        let (p, c) = Ring::new(4);
        assert!(!c.is_closed());
        p.write(&[1.0]);
        p.close();
        assert!(c.is_closed());
        let mut out = [0.0f32; 2];
        assert_eq!(c.read(&mut out), 1);
    }

    #[test]
    fn dropping_the_producer_closes_the_ring() {
        let (p, c) = Ring::new(4);
        assert_eq!(p.write(&[1.0, 2.0]), 2);
        drop(p);
        assert!(c.is_closed());
        let mut out = [0.0f32; 4];
        assert_eq!(c.read(&mut out), 2);
        assert_eq!(&out[..2], &[1.0, 2.0]);
    }

    #[test]
    fn write_frames_iter_keeps_three_channel_frames_aligned_on_overrun() {
        let (p, c) = Ring::new(8);
        let input = [1.0f32; 12]; // 4 frames of 3 channels
        assert_eq!(p.write_frames_iter(input.iter().copied(), 3), 6);
        assert_eq!(p.dropped(), 6);
        assert_eq!(c.available(), 6);
    }

    #[test]
    fn multichannel_frames_wrap_without_advancing_past_a_partial_frame() {
        let (p, c) = Ring::new(8);
        let mut out = [-1.0; 9];
        assert_eq!(p.write_frames_iter((0..6).map(|i| i as f32), 3), 6);
        assert_eq!(c.read(&mut out), 6);
        // The next frame straddles the end of the ring, and its third sample
        // lands in slot 0. Only two complete frames fit.
        assert_eq!(p.write_frames_iter((6..15).map(|i| i as f32), 3), 6);
        assert_eq!(c.read(&mut out), 6);
        assert_eq!(out, [6., 7., 8., 9., 10., 11., -1., -1., -1.]);
        assert_eq!(c.read_total(), 12);
        assert_eq!(p.written(), 12);
        assert_eq!(p.dropped(), 3);
    }
}
