//! The random generators the Kotlin tests use, so the ported tests build the same signals.

#![allow(dead_code)]

/// `java.util.Random`: the 48-bit linear congruential generator and its polar Gaussian.
pub struct JavaRandom {
    seed: u64,
    next_next_gaussian: f64,
    have_next_next_gaussian: bool,
}

const MULTIPLIER: u64 = 0x5_DEEC_E66D;
const ADDEND: u64 = 0xB;
const MASK: u64 = (1 << 48) - 1;

impl JavaRandom {
    pub fn new(seed: i64) -> Self {
        Self {
            seed: (seed as u64 ^ MULTIPLIER) & MASK,
            next_next_gaussian: 0.0,
            have_next_next_gaussian: false,
        }
    }

    fn next(&mut self, bits: u32) -> i32 {
        self.seed = self.seed.wrapping_mul(MULTIPLIER).wrapping_add(ADDEND) & MASK;
        (self.seed >> (48 - bits)) as i32
    }

    pub fn next_float(&mut self) -> f32 {
        self.next(24) as f32 / (1 << 24) as f32
    }

    pub fn next_double(&mut self) -> f64 {
        let high = i64::from(self.next(26)) << 27;
        (high + i64::from(self.next(27))) as f64 * (1.0 / (1u64 << 53) as f64)
    }

    pub fn next_gaussian(&mut self) -> f64 {
        if self.have_next_next_gaussian {
            self.have_next_next_gaussian = false;
            return self.next_next_gaussian;
        }
        loop {
            let v1 = 2.0 * self.next_double() - 1.0;
            let v2 = 2.0 * self.next_double() - 1.0;
            let s = v1 * v1 + v2 * v2;
            if s < 1.0 && s != 0.0 {
                let multiplier = (-2.0 * s.ln() / s).sqrt();
                self.next_next_gaussian = v2 * multiplier;
                self.have_next_next_gaussian = true;
                return v1 * multiplier;
            }
        }
    }
}

/// `kotlin.random.Random(seed: Int)`: Kotlin's XorWow generator.
pub struct KotlinRandom {
    x: i32,
    y: i32,
    z: i32,
    w: i32,
    v: i32,
    addend: i32,
}

impl KotlinRandom {
    pub fn new(seed: i32) -> Self {
        let seed1 = seed;
        let seed2 = seed >> 31;
        let mut random = Self {
            x: seed1,
            y: seed2,
            z: 0,
            w: 0,
            v: !seed1,
            addend: (seed1 << 10) ^ ((seed2 as u32) >> 4) as i32,
        };
        for _ in 0..64 {
            random.next_int();
        }
        random
    }

    pub fn next_int(&mut self) -> i32 {
        let mut t = self.x;
        t ^= ((t as u32) >> 2) as i32;
        self.x = self.y;
        self.y = self.z;
        self.z = self.w;
        let v0 = self.v;
        self.w = v0;
        t = (t ^ (t << 1)) ^ v0 ^ (v0 << 4);
        self.v = t;
        self.addend = self.addend.wrapping_add(362_437);
        t.wrapping_add(self.addend)
    }

    fn next_bits(&mut self, bits: u32) -> i32 {
        ((self.next_int() as u32) >> (32 - bits)) as i32
    }

    pub fn next_double(&mut self) -> f64 {
        let high = i64::from(self.next_bits(26)) << 27;
        (high + i64::from(self.next_bits(27))) as f64 / (1u64 << 53) as f64
    }

    /// `nextDouble(from, until)` for a finite range.
    pub fn next_double_in(&mut self, from: f64, until: f64) -> f64 {
        let r = from + self.next_double() * (until - from);
        if r >= until { until.next_down() } else { r }
    }
}

/// Kotlin's `Double.roundToInt()`: ties up.
pub fn round_to_int(value: f64) -> i32 {
    (value + 0.5).floor() as i32
}

/// JUnit's `assertEquals(expected, actual, delta)`.
#[track_caller]
pub fn assert_near(expected: f64, actual: f64, delta: f64) {
    assert!(
        (expected - actual).abs() <= delta || expected == actual,
        "expected {expected} but was {actual} (delta {delta})"
    );
}

/// Feeds `samples` in blocks of 4096, as the Kotlin tests do.
pub fn feed(samples: &[f32], mut add: impl FnMut(&[f32])) {
    for block in samples.chunks(4096) {
        add(block);
    }
}
