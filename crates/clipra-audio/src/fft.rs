//! The two FFTs of the mobile app: [`transform`], the in-place radix-2 `f32` transform of
//! `core:audio` (the spectral gate and the beat detector), and [`Fft`], the mixed-radix `f64`
//! transform of `ml:voice` (DeepFilterNet's 960 points).

use std::f64::consts::PI;

/// An in-place radix-2 FFT (`core:audio`'s `Fft.transform`): transforms `re` and `im` (a power
/// of two long); the inverse divides by the length.
///
/// # Panics
///
/// If `re` and `im` differ in length.
pub fn transform(re: &mut [f32], im: &mut [f32], inverse: bool) {
    let n = re.len();
    assert_eq!(im.len(), n, "re and im differ in length");
    let mut j = 0usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut length = 2;
    while length <= n {
        let angle = (if inverse { 2.0 } else { -2.0 }) * PI / length as f64;
        let w_re = angle.cos() as f32;
        let w_im = angle.sin() as f32;
        let mut start = 0;
        while start < n {
            let mut c_re = 1f32;
            let mut c_im = 0f32;
            for k in 0..length / 2 {
                let a = start + k;
                let b = a + length / 2;
                let x_re = re[b] * c_re - im[b] * c_im;
                let x_im = re[b] * c_im + im[b] * c_re;
                re[b] = re[a] - x_re;
                im[b] = im[a] - x_im;
                re[a] += x_re;
                im[a] += x_im;
                let next = c_re * w_re - c_im * w_im;
                c_im = c_re * w_im + c_im * w_re;
                c_re = next;
            }
            start += length;
        }
        length <<= 1;
    }
    if inverse {
        for i in 0..n {
            re[i] /= n as f32;
            im[i] /= n as f32;
        }
    }
}

const MAX_RADIX: usize = 5;

/// A complex FFT of any size made of the factors 2, 3, 4 and 5, such as DeepFilterNet's 960
/// (4 × 4 × 4 × 3 × 5): mixed-radix decimation in time, unnormalized in both directions
/// (`ml:voice`'s `Fft`).
#[derive(Debug, Clone)]
pub struct Fft {
    size: usize,
    factors: Vec<usize>,
    twiddle_re: Vec<f64>,
    twiddle_im: Vec<f64>,
    scratch_re: Vec<f64>,
    scratch_im: Vec<f64>,
    sum_re: [f64; MAX_RADIX],
    sum_im: [f64; MAX_RADIX],
    term_re: [f64; MAX_RADIX],
    term_im: [f64; MAX_RADIX],
}

impl Fft {
    /// An FFT of `size` points.
    ///
    /// # Panics
    ///
    /// If `size` is 0 or has factors other than 2, 3 and 5.
    pub fn new(size: usize) -> Self {
        Self {
            size,
            factors: factorize(size),
            twiddle_re: (0..size)
                .map(|i| (-2.0 * PI * i as f64 / size as f64).cos())
                .collect(),
            twiddle_im: (0..size)
                .map(|i| (-2.0 * PI * i as f64 / size as f64).sin())
                .collect(),
            scratch_re: vec![0.0; size],
            scratch_im: vec![0.0; size],
            sum_re: [0.0; MAX_RADIX],
            sum_im: [0.0; MAX_RADIX],
            term_re: [0.0; MAX_RADIX],
            term_im: [0.0; MAX_RADIX],
        }
    }

    /// The number of points.
    pub fn size(&self) -> usize {
        self.size
    }

    /// Transforms the first [`size`](Self::size) values of `re` and `im` in place; `inverse`
    /// runs the unnormalized inverse.
    pub fn transform(&mut self, re: &mut [f64], im: &mut [f64], inverse: bool) {
        let size = self.size;
        if inverse {
            for v in &mut im[..size] {
                *v = -*v;
            }
        }
        self.recurse(re, im, 0, 1, size, 0, 0);
        for i in 0..size {
            re[i] = self.scratch_re[i];
            im[i] = if inverse {
                -self.scratch_im[i]
            } else {
                self.scratch_im[i]
            };
        }
    }

    /// Writes the DFT of `size / stride` input samples into the scratch at `out_offset`.
    #[allow(clippy::too_many_arguments)]
    fn recurse(
        &mut self,
        re: &[f64],
        im: &[f64],
        in_offset: usize,
        stride: usize,
        n: usize,
        out_offset: usize,
        level: usize,
    ) {
        if n == 1 {
            self.scratch_re[out_offset] = re[in_offset];
            self.scratch_im[out_offset] = im[in_offset];
            return;
        }
        let p = self.factors[level];
        let m = n / p;
        for q in 0..p {
            self.recurse(
                re,
                im,
                in_offset + q * stride,
                stride * p,
                m,
                out_offset + q * m,
                level + 1,
            );
        }
        let size = self.size;
        let step = size / n;
        let radix_step = size / p;
        for k in 0..m {
            // Twiddle the k-th output of each sub-transform, then a DFT of size p across them.
            for q in 0..p {
                let index = out_offset + q * m + k;
                let t = (q * k * step) % size;
                let xr = self.scratch_re[index];
                let xi = self.scratch_im[index];
                self.term_re[q] = xr * self.twiddle_re[t] - xi * self.twiddle_im[t];
                self.term_im[q] = xr * self.twiddle_im[t] + xi * self.twiddle_re[t];
            }
            for r in 0..p {
                let mut acc_re = 0.0;
                let mut acc_im = 0.0;
                for q in 0..p {
                    let t = (q * r * radix_step) % size;
                    acc_re +=
                        self.term_re[q] * self.twiddle_re[t] - self.term_im[q] * self.twiddle_im[t];
                    acc_im +=
                        self.term_re[q] * self.twiddle_im[t] + self.term_im[q] * self.twiddle_re[t];
                }
                self.sum_re[r] = acc_re;
                self.sum_im[r] = acc_im;
            }
            for r in 0..p {
                self.scratch_re[out_offset + r * m + k] = self.sum_re[r];
                self.scratch_im[out_offset + r * m + k] = self.sum_im[r];
            }
        }
    }
}

fn factorize(n: usize) -> Vec<usize> {
    // Kotlin loops forever on 0; here it is refused.
    assert!(n > 0, "FFT size 0");
    let mut factors = Vec::new();
    let mut rest = n;
    for p in [4, 2, 3, 5] {
        while rest.is_multiple_of(p) {
            factors.push(p);
            rest /= p;
        }
    }
    assert!(rest == 1, "FFT size {n} has factors other than 2, 3 and 5");
    factors
}
