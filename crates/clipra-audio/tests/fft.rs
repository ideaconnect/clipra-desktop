//! Both FFTs: the radix-2 one (mobile's `SpectralGateTest.theFftGoesThereAndBack`) and the
//! mixed-radix one (mobile's `DeepFilterNetTest.theFftMatchesTheDefinition`).

mod common;

use std::f64::consts::PI;

use clipra_audio::{Fft, fft};
use common::{JavaRandom, KotlinRandom, assert_near};

#[test]
fn the_fft_goes_there_and_back() {
    let mut random = JavaRandom::new(1);
    let mut re: Vec<f32> = (0..1024).map(|_| random.next_float() - 0.5).collect();
    let mut im = vec![0f32; 1024];
    let original = re.clone();
    fft::transform(&mut re, &mut im, false);
    // A cosine of 3 cycles lands in bin 3.
    let mut cosine: Vec<f32> = (0..1024)
        .map(|i| (2.0 * PI * 3.0 * f64::from(i) / 1024.0).cos() as f32)
        .collect();
    let mut c_im = vec![0f32; 1024];
    fft::transform(&mut cosine, &mut c_im, false);
    assert_near(512.0, f64::from(cosine[3]), 1e-2);
    fft::transform(&mut re, &mut im, true);
    for (a, b) in original.iter().zip(&re) {
        assert_near(f64::from(*a), f64::from(*b), 1e-4);
    }
}

#[test]
fn the_fft_matches_the_definition() {
    let n = 960;
    let mut random = KotlinRandom::new(5);
    let re: Vec<f64> = (0..n).map(|_| random.next_double_in(-1.0, 1.0)).collect();
    let im: Vec<f64> = (0..n).map(|_| random.next_double_in(-1.0, 1.0)).collect();
    let mut fft_re = re.clone();
    let mut fft_im = im.clone();
    Fft::new(n).transform(&mut fft_re, &mut fft_im, false);
    for k in [0, 1, 7, 480, 959] {
        let mut sr = 0.0;
        let mut si = 0.0;
        for t in 0..n {
            let a = -2.0 * PI * k as f64 * t as f64 / n as f64;
            sr += re[t] * a.cos() - im[t] * a.sin();
            si += re[t] * a.sin() + im[t] * a.cos();
        }
        assert_near(sr, fft_re[k], 1e-9);
        assert_near(si, fft_im[k], 1e-9);
    }
    Fft::new(n).transform(&mut fft_re, &mut fft_im, true);
    for t in 0..n {
        assert_near(re[t] * n as f64, fft_re[t], 1e-8);
    }
}
