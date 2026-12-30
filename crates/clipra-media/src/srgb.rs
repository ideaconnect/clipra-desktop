//! A photo's colours in sRGB (#383). A photo's file can say that its numbers stand for other
//! colours: with an ICC profile (Display P3 from an iPhone, Adobe RGB from a camera), or in a HEIC
//! or AVIF by the number of its primaries. The compositor takes every picture for sRGB, so photos
//! are converted once decoded.

use moxcms::{
    CicpColorPrimaries, CicpProfile, ColorProfile, DataColorSpace, Layout, MatrixCoefficients,
    TransferCharacteristics, Transform8BitExecutor, TransformOptions,
};

/// Converts `pixels` (RGBA, straight alpha) from the colours of the ICC profile `icc` to sRGB.
/// Colours outside sRGB are clipped to it, and the alpha stays. The pixels stay as they are when
/// the profile is sRGB's, when it can't be read, when it is one of PQ or HLG, and when it isn't
/// one of RGB colours: a CMYK JPEG is RGB once decoded, but keeps its profile of inks.
pub fn icc_to_srgb(pixels: &mut [u8], icc: &[u8]) {
    let profile = match ColorProfile::new_from_slice(icc) {
        Ok(profile) => profile,
        Err(e) => return log::warn!("a photo's colour profile can't be read: {e}"),
    };
    let hdr = profile.cicp.is_some_and(|c| {
        matches!(
            c.transfer_characteristics,
            TransferCharacteristics::Smpte2084 | TransferCharacteristics::Hlg
        )
    });
    if profile.color_space == DataColorSpace::Rgb && !hdr {
        to_srgb(pixels, &profile);
    }
}

/// Converts `pixels` as [`icc_to_srgb`] does, from sRGB's curve and the primaries with the number
/// `primaries` (ISO/IEC 23091-2, FFmpeg's `AVColorPrimaries`): Display P3's, DCI-P3's or
/// BT.2020's. The pixels stay as they are for any other.
pub(crate) fn primaries_to_srgb(pixels: &mut [u8], primaries: u8) {
    use CicpColorPrimaries::{Bt2020, Smpte431, Smpte432};
    let Ok(color_primaries @ (Bt2020 | Smpte431 | Smpte432)) = primaries.try_into() else {
        return;
    };
    let profile = ColorProfile::new_from_cicp(CicpProfile {
        color_primaries,
        transfer_characteristics: TransferCharacteristics::Srgb,
        matrix_coefficients: MatrixCoefficients::Identity,
        full_range: true,
    });
    to_srgb(pixels, &profile);
}

fn to_srgb(pixels: &mut [u8], from: &ColorProfile) {
    let transform = match from.create_transform_8bit(
        Layout::Rgba,
        &ColorProfile::new_srgb(),
        Layout::Rgba,
        TransformOptions::default(),
    ) {
        Ok(transform) => transform,
        Err(e) => return log::warn!("a photo's colour profile can't be used: {e}"),
    };
    if keeps_colours(&*transform) {
        return;
    }
    // A part at a time, so that no second picture is in memory.
    let mut part = [0; 16 * 1024];
    for pixels in pixels.chunks_mut(part.len()) {
        let part = &mut part[..pixels.len()];
        if let Err(e) = transform.transform(pixels, part) {
            return log::warn!("a photo's colours can't be converted: {e}");
        }
        pixels.copy_from_slice(part);
    }
}

/// Whether `transform` moves no colour by more than a level, tried with nine levels of each
/// channel: sRGB's own profile, in any of its forms. Such a photo keeps its bytes.
fn keeps_colours(transform: &Transform8BitExecutor) -> bool {
    let level = |step: usize| (step * 32).min(255) as u8;
    let colours: Vec<u8> = (0..9 * 9 * 9)
        .flat_map(|i| [level(i % 9), level(i / 9 % 9), level(i / 81), 255])
        .collect();
    let mut moved = vec![0; colours.len()];
    transform.transform(&colours, &mut moved).is_ok()
        && colours.iter().zip(&moved).all(|(a, b)| a.abs_diff(*b) <= 1)
}

#[cfg(test)]
mod tests {
    use moxcms::{ColorProfile, Xyzd, curve_from_gamma};

    use super::*;

    /// The numbers in a file: the eight patches of `scripts/goldens/photos.py`.
    const IN_THE_FILE: [[u8; 3]; 8] = [
        [255, 0, 0],
        [234, 51, 35],
        [117, 251, 76],
        [210, 118, 55],
        [128, 128, 128],
        [0, 0, 255],
        [0, 255, 0],
        [200, 150, 130],
    ];
    /// What they are in sRGB when they are Display P3's, worked out from its primaries and curve.
    const FROM_DISPLAY_P3: [[u8; 3]; 8] = [
        [255, 0, 0],
        [255, 0, 0],
        [3, 255, 0],
        [224, 112, 33],
        [128, 128, 128],
        [0, 0, 255],
        [0, 255, 0],
        [209, 147, 126],
    ];
    /// The same from Adobe RGB.
    const FROM_ADOBE_RGB: [[u8; 3]; 8] = [
        [255, 0, 0],
        [255, 48, 29],
        [0, 251, 50],
        [236, 119, 46],
        [129, 129, 129],
        [0, 0, 255],
        [0, 255, 0],
        [217, 151, 130],
    ];

    /// The patches, one pixel each, with an alpha of 128.
    fn patches() -> Vec<u8> {
        IN_THE_FILE
            .iter()
            .flat_map(|&[r, g, b]| [r, g, b, 128])
            .collect()
    }

    fn assert_patches(name: &str, pixels: &[u8], want: [[u8; 3]; 8]) {
        for (pixel, want) in pixels.as_chunks::<4>().0.iter().zip(want) {
            assert!(
                pixel.iter().zip(want).all(|(a, b)| a.abs_diff(b) <= 2),
                "{name}: {pixel:?}, not {want:?}"
            );
            assert_eq!(pixel[3], 128, "{name}");
        }
    }

    fn encoded(profile: ColorProfile) -> Vec<u8> {
        profile.encode().unwrap()
    }

    #[test]
    fn display_p3_and_adobe_rgb_come_out_in_srgb() {
        for (name, profile, want) in [
            (
                "Display P3",
                ColorProfile::new_display_p3(),
                FROM_DISPLAY_P3,
            ),
            ("Adobe RGB", ColorProfile::new_adobe_rgb(), FROM_ADOBE_RGB),
        ] {
            let mut pixels = patches();
            icc_to_srgb(&mut pixels, &encoded(profile));
            assert_patches(name, &pixels, want);
        }
    }

    /// sRGB's own profile, its primaries rounded to four digits as many files have them:
    /// converting by it would move colours by a level.
    #[test]
    fn an_srgb_photo_keeps_its_bytes() {
        let mut srgb = ColorProfile::new_srgb();
        srgb.cicp = None;
        srgb.red_colorant = Xyzd {
            x: 0.4361,
            y: 0.2225,
            z: 0.0139,
        };
        srgb.green_colorant = Xyzd {
            x: 0.3851,
            y: 0.7169,
            z: 0.0971,
        };
        srgb.blue_colorant = Xyzd {
            x: 0.1431,
            y: 0.0606,
            z: 0.7141,
        };
        let level = |step: usize| (step * 5).min(255) as u8;
        let cube: Vec<u8> = (0..52 * 52 * 52)
            .flat_map(|i| [level(i % 52), level(i / 52 % 52), level(i / (52 * 52)), 255])
            .collect();
        let mut pixels = cube.clone();
        icc_to_srgb(&mut pixels, &encoded(srgb));
        assert!(pixels == cube);
    }

    /// A profile that moves colours by only a few levels, as the monitor's profile in a Mac's
    /// screenshot can, is converted: sRGB's primaries, with a curve of 2.2 in place of sRGB's.
    #[test]
    fn a_profile_close_to_srgb_s_is_converted() {
        let mut close = ColorProfile::new_srgb();
        close.cicp = None;
        let curve = curve_from_gamma(2.2);
        close.red_trc = Some(curve.clone());
        close.green_trc = Some(curve.clone());
        close.blue_trc = Some(curve);
        // Greys in the file, and what they are in sRGB, worked out from the two curves.
        let greys = [(16, 7), (32, 26), (64, 62), (128, 129), (255, 255)];
        let mut pixels: Vec<u8> = greys.iter().flat_map(|&(g, _)| [g, g, g, 255]).collect();
        icc_to_srgb(&mut pixels, &encoded(close));
        for (pixel, (grey, want)) in pixels.as_chunks::<4>().0.iter().zip(greys) {
            assert!(
                pixel[..3].iter().all(|c| c.abs_diff(want) <= 1),
                "{grey}: {pixel:?}, not {want}"
            );
        }
    }

    /// A grey profile, HDR's, and bytes that are no profile leave the pixels. (One of CMYK inks
    /// is in `timeline_compositor`'s tests, as a file.)
    #[test]
    fn a_profile_that_is_not_one_of_sdr_rgb_leaves_the_pixels() {
        for (name, icc) in [
            ("grey", encoded(ColorProfile::new_gray_with_gamma(2.2))),
            ("PQ", encoded(ColorProfile::new_bt2020_pq())),
            ("HLG", encoded(ColorProfile::new_bt2020_hlg())),
            ("no profile", b"not a profile".to_vec()),
        ] {
            let mut pixels = patches();
            icc_to_srgb(&mut pixels, &icc);
            assert_eq!(pixels, patches(), "{name}");
        }
    }

    /// Display P3's number (12), DCI-P3's (11) and BT.2020's (9) convert; BT.709's (1),
    /// "unspecified" (2), BT.470BG's (5) and a number that means nothing leave the pixels.
    #[test]
    fn primaries_are_converted_by_their_number() {
        for primaries in [1, 2, 5, 200] {
            let mut pixels = patches();
            primaries_to_srgb(&mut pixels, primaries);
            assert_eq!(pixels, patches(), "{primaries}");
        }
        let mut pixels = patches();
        primaries_to_srgb(&mut pixels, 12);
        assert_patches("12", &pixels, FROM_DISPLAY_P3);
        for primaries in [9, 11] {
            let mut pixels = patches();
            primaries_to_srgb(&mut pixels, primaries);
            assert_ne!(pixels, patches(), "{primaries}");
        }
    }
}
