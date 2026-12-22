//! Bounded single-producer / single-consumer ring of f32 samples.
//!
//! The producer is the realtime audio callback: it only performs relaxed
//! atomic stores and never blocks or allocates. The consumer is the session
//! worker. Overflow drops the newest samples, which bounds latency and leaves
//! the already buffered audio intact.

use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

pub struct SampleRing {
    buf: Box<[AtomicU32]>,
    mask: usize,
    head: AtomicUsize,
    tail: AtomicUsize,
}

impl SampleRing {
    pub fn with_capacity(capacity: usize) -> Self {
        let capacity = capacity.next_power_of_two().max(8);
        let buf = (0..capacity)
            .map(|_| AtomicU32::new(0))
            .collect::<Vec<_>>()
            .into_boxed_slice();
        Self {
            buf,
            mask: capacity - 1,
            head: AtomicUsize::new(0),
            tail: AtomicUsize::new(0),
        }
    }

    pub fn capacity(&self) -> usize {
        self.buf.len()
    }

    /// Samples currently readable. May be stale by the time a consumer acts,
    /// but only the consumer advances `tail`, so it is an upper bound that the
    /// producer can only grow.
    pub fn available(&self) -> usize {
        let head = self.head.load(Ordering::Acquire);
        let tail = self.tail.load(Ordering::Relaxed);
        head.wrapping_sub(tail)
    }

    /// Push one sample. Returns false when the ring is full (sample dropped).
    pub fn push(&self, sample: f32) -> bool {
        let head = self.head.load(Ordering::Relaxed);
        let tail = self.tail.load(Ordering::Acquire);
        if head.wrapping_sub(tail) >= self.buf.len() {
            return false;
        }
        self.buf[head & self.mask].store(sample.to_bits(), Ordering::Relaxed);
        self.head.store(head.wrapping_add(1), Ordering::Release);
        true
    }

    /// Pop up to `out.len()` samples. Returns how many were written.
    pub fn pop(&self, out: &mut [f32]) -> usize {
        let tail = self.tail.load(Ordering::Relaxed);
        let head = self.head.load(Ordering::Acquire);
        let available = head.wrapping_sub(tail).min(out.len());
        // Relaxed loads paired with the producer's Release store of `head`;
        // the Acquire above already synchronised with all published samples.
        for (offset, slot) in out.iter_mut().take(available).enumerate() {
            let bits = self.buf[tail.wrapping_add(offset) & self.mask].load(Ordering::Relaxed);
            *slot = f32::from_bits(bits);
        }
        if available > 0 {
            self.tail.store(tail.wrapping_add(available), Ordering::Release);
        }
        available
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_samples_in_order() {
        let ring = SampleRing::with_capacity(8);
        assert_eq!(ring.capacity(), 8);
        for i in 0..5 {
            assert!(ring.push(i as f32 + 0.25));
        }
        assert_eq!(ring.available(), 5);
        let mut out = [0.0f32; 8];
        assert_eq!(ring.pop(&mut out), 5);
        assert_eq!(&out[..5], &[0.25, 1.25, 2.25, 3.25, 4.25]);
        assert_eq!(ring.available(), 0);
        assert_eq!(ring.pop(&mut out), 0);
    }

    #[test]
    fn full_ring_drops_newest_and_keeps_oldest() {
        let ring = SampleRing::with_capacity(8);
        for i in 0..8 {
            assert!(ring.push(i as f32));
        }
        assert!(!ring.push(99.0));
        assert!(!ring.push(100.0));
        assert_eq!(ring.available(), 8);
        let mut out = [0.0f32; 8];
        assert_eq!(ring.pop(&mut out), 8);
        assert_eq!(out, [0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0]);
        assert!(ring.push(8.0));
    }

    #[test]
    fn wraps_around_repeatedly() {
        let ring = SampleRing::with_capacity(8);
        let mut out = [0.0f32; 3];
        for round in 0..20 {
            for i in 0..5 {
                assert!(ring.push((round * 10 + i) as f32));
            }
            assert_eq!(ring.pop(&mut out), 3);
            assert_eq!(out, [(round * 10) as f32, (round * 10 + 1) as f32, (round * 10 + 2) as f32]);
            assert_eq!(ring.available(), 2);
            assert_eq!(ring.pop(&mut out), 2);
        }
    }

    #[test]
    fn non_power_of_two_capacity_is_rounded_up() {
        let ring = SampleRing::with_capacity(9);
        assert_eq!(ring.capacity(), 16);
        for i in 0..16 {
            assert!(ring.push(i as f32));
        }
        assert!(!ring.push(16.0));
    }
}
