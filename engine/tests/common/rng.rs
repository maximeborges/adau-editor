//! Seeded pseudo-random numbers for the fuzz tests (deterministic, so failures reproduce), and the
//! `ROBUSTNESS_ITERS` override of their case counts.
#![allow(dead_code)]

/// Xorshift64 generator; the state must be non-zero.
pub struct Rng(pub u64);

impl Rng {
    /// A generator for `seed` (any value, zero included).
    pub fn new(seed: u64) -> Rng {
        Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }
    pub fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    /// Uniform in `0..n` (0 when `n` is 0).
    pub fn below(&mut self, n: u64) -> u64 {
        if n == 0 {
            0
        } else {
            self.next() % n
        }
    }
}

/// Cases to run: `ROBUSTNESS_ITERS` when set, else `default`.
pub fn iters(default: usize) -> usize {
    std::env::var("ROBUSTNESS_ITERS").ok().and_then(|v| v.parse().ok()).unwrap_or(default)
}
