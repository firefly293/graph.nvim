//! Deterministic xorshift64 pseudo-random number generator.
//!
//! Used by the physics simulation to scatter unpositioned nodes reproducibly
//! when a seed is provided, or from wall-clock time otherwise.

use std::time::{SystemTime, UNIX_EPOCH};

/// Golden-ratio 64-bit constant used whenever a zero seed is supplied or the
/// system clock cannot be read.
const FALLBACK_SEED: u64 = 0x9e37_79b9_7f4a_7c15;

/// Fast non-cryptographic xorshift64 pseudo-random number generator.
#[derive(Debug, Clone)]
pub struct Rng {
    /// Non-zero internal state for xorshift64.
    state: u64,
}

impl Default for Rng {
    fn default() -> Self {
        Self::from_clock()
    }
}

impl Rng {
    /// Creates a generator initialized with `seed`, substituting
    /// [`FALLBACK_SEED`] if `seed == 0`.
    pub fn seeded(seed: u64) -> Self {
        let state = if seed == 0 { FALLBACK_SEED } else { seed };
        Self { state }
    }

    /// Creates a generator seeded from current wall-clock nanoseconds, falling
    /// back to [`FALLBACK_SEED`] if time retrieval fails or yields zero.
    pub fn from_clock() -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|dur| dur.as_nanos() as u64)
            .unwrap_or(FALLBACK_SEED);
        Self::seeded(nanos)
    }

    /// Advances the generator and returns the next 64-bit unsigned integer.
    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.state = x;
        x
    }

    /// Returns a uniformly distributed `f32` in the half-open interval
    /// `[0.0, 1.0)`.
    pub fn unit(&mut self) -> f32 {
        // Use the top 24 bits, which fit exactly in an `f32` significand.
        let top24 = (self.next_u64() >> 40) as u32;
        top24 as f32 / (1u32 << 24) as f32
    }

    /// Returns a uniformly distributed `f32` in `[lo, hi)`.
    ///
    /// If `lo >= hi`, returns `lo`.
    pub fn range(&mut self, lo: f32, hi: f32) -> f32 {
        if lo >= hi {
            return lo;
        }
        let sample = lo + (hi - lo) * self.unit();
        if sample >= hi { lo } else { sample }
    }
}

#[cfg(test)]
/// Unit tests for [`Rng`].
mod tests {
    use super::*;

    /// Verifies that identical seeds produce identical sequences.
    #[test]
    fn deterministic_for_same_seed() {
        let mut a = Rng::seeded(42);
        let mut b = Rng::seeded(42);
        for _ in 0..64 {
            assert_eq!(a.next_u64(), b.next_u64());
        }
    }

    /// Verifies that a zero seed maps to `FALLBACK_SEED` and does not stall.
    #[test]
    fn zero_seed_does_not_stall() {
        let mut rng = Rng::seeded(0);
        assert_eq!(rng.state, FALLBACK_SEED);
        let first = rng.next_u64();
        let second = rng.next_u64();
        assert_ne!(first, 0);
        assert_ne!(second, 0);
        assert_ne!(first, second);
    }

    /// Verifies that `unit` stays strictly within `[0.0, 1.0)`.
    #[test]
    fn unit_bounds() {
        let mut rng = Rng::seeded(123_456);
        for _ in 0..10_000 {
            let v = rng.unit();
            assert!((0.0..1.0).contains(&v), "unit out of bounds: {v}");
        }
    }

    /// Verifies that `range` stays within `[lo, hi)` and handles degenerate
    /// intervals.
    #[test]
    fn range_bounds() {
        let mut rng = Rng::seeded(987_654);
        for _ in 0..10_000 {
            let v = rng.range(-12.5, 7.25);
            assert!(
                (-12.5..7.25).contains(&v),
                "range sample out of bounds: {v}"
            );
        }
        assert_eq!(rng.range(5.0, 5.0), 5.0);
        assert_eq!(rng.range(8.0, 3.0), 8.0);
    }

    /// Verifies that `from_clock` and `Default` construct valid non-zero RNGs.
    #[test]
    fn clock_and_default_non_zero() {
        let mut rng = Rng::default();
        assert_ne!(rng.state, 0);
        let v = rng.next_u64();
        assert_ne!(v, 0);
    }
}
