//! A project's frame: ratio, layout, resolution, frame rate and background (spec section 2).

use serde::{Deserialize, Serialize};

use crate::clip::TextColors;
use crate::kotlin::round_to_int;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Size {
    pub width: i32,
    pub height: i32,
}

impl Size {
    pub const fn new(width: i32, height: i32) -> Self {
        Self { width, height }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum AspectRatio {
    #[default]
    Portrait9x16,
    Landscape16x9,
    Square1x1,
    Portrait4x5,
    Landscape4x3,
    Cinema21x9,
}

impl AspectRatio {
    pub const ALL: [AspectRatio; 6] = [
        AspectRatio::Portrait9x16,
        AspectRatio::Landscape16x9,
        AspectRatio::Square1x1,
        AspectRatio::Portrait4x5,
        AspectRatio::Landscape4x3,
        AspectRatio::Cinema21x9,
    ];

    pub const fn width(self) -> i32 {
        match self {
            AspectRatio::Portrait9x16 => 9,
            AspectRatio::Landscape16x9 => 16,
            AspectRatio::Square1x1 => 1,
            AspectRatio::Portrait4x5 => 4,
            AspectRatio::Landscape4x3 => 4,
            AspectRatio::Cinema21x9 => 21,
        }
    }

    pub const fn height(self) -> i32 {
        match self {
            AspectRatio::Portrait9x16 => 16,
            AspectRatio::Landscape16x9 => 9,
            AspectRatio::Square1x1 => 1,
            AspectRatio::Portrait4x5 => 5,
            AspectRatio::Landscape4x3 => 3,
            AspectRatio::Cinema21x9 => 9,
        }
    }

    /// "9:16", "21:9".
    pub fn label(self) -> String {
        format!("{}:{}", self.width(), self.height())
    }
}

/// Mosaic (split-screen) layouts; `cells` regions that clips can be dropped into.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum Layout {
    #[default]
    Single,
    Split2,
    Split3,
    Grid2x2,
    Grid3x3,
}

impl Layout {
    pub const ALL: [Layout; 5] = [
        Layout::Single,
        Layout::Split2,
        Layout::Split3,
        Layout::Grid2x2,
        Layout::Grid3x3,
    ];

    pub const fn cells(self) -> i32 {
        match self {
            Layout::Single => 1,
            Layout::Split2 => 2,
            Layout::Split3 => 3,
            Layout::Grid2x2 => 4,
            Layout::Grid3x3 => 9,
        }
    }
}

/// The resolution names of the design, with the short side in pixels.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, Hash, Default, PartialOrd, Ord, Serialize, Deserialize,
)]
pub enum Resolution {
    #[serde(rename = "HD")]
    Hd,
    #[default]
    #[serde(rename = "FHD")]
    Fhd,
    #[serde(rename = "QHD")]
    Qhd,
    #[serde(rename = "UHD")]
    Uhd,
}

impl Resolution {
    pub const ALL: [Resolution; 4] = [
        Resolution::Hd,
        Resolution::Fhd,
        Resolution::Qhd,
        Resolution::Uhd,
    ];

    pub const fn short_side(self) -> i32 {
        match self {
            Resolution::Hd => 720,
            Resolution::Fhd => 1080,
            Resolution::Qhd => 1440,
            Resolution::Uhd => 2160,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Resolution::Hd => "HD",
            Resolution::Fhd => "FHD",
            Resolution::Qhd => "2K",
            Resolution::Uhd => "4K",
        }
    }
}

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, Hash, Default, PartialOrd, Ord, Serialize, Deserialize,
)]
pub enum FrameRate {
    Fps24,
    Fps25,
    #[default]
    Fps30,
    Fps50,
    Fps60,
}

impl FrameRate {
    pub const ALL: [FrameRate; 5] = [
        FrameRate::Fps24,
        FrameRate::Fps25,
        FrameRate::Fps30,
        FrameRate::Fps50,
        FrameRate::Fps60,
    ];

    pub const fn fps(self) -> i32 {
        match self {
            FrameRate::Fps24 => 24,
            FrameRate::Fps25 => 25,
            FrameRate::Fps30 => 30,
            FrameRate::Fps50 => 50,
            FrameRate::Fps60 => 60,
        }
    }

    /// One frame of this rate, in microseconds, rounded up (#184). Rounded down, a step from a
    /// clip's edge would land 1 µs short of [`crate::MIN_CLIP_US`], the first place Split works.
    pub const fn frame_us(self) -> i64 {
        let fps = self.fps() as i64;
        (1_000_000 + fps - 1) / fps
    }
}

/// Fills empty space and is the default colour of text cards. Blur fills it with the lowest
/// video or photo on screen, scaled to cover the frame (or its mosaic cell) and blurred (#93),
/// and is black where there is none.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum Background {
    #[default]
    Black,
    White,
    Yellow,
    Blur,
}

impl Background {
    /// ARGB of the colour behind the layers and of new text cards (#93). Blur's is black: what
    /// shows where nothing is blurred, and a card's colour.
    pub const fn color(self) -> i64 {
        match self {
            Background::Black | Background::Blur => TextColors::BLACK,
            Background::White => TextColors::WHITE,
            Background::Yellow => TextColors::YELLOW,
        }
    }

    /// ARGB of the words of a new text card in [`Background::color`] (#93): white on black,
    /// black on white and yellow, so they stand out.
    pub const fn words_color(self) -> i64 {
        match self {
            Background::Black | Background::Blur => TextColors::WHITE,
            Background::White | Background::Yellow => TextColors::BLACK,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Format {
    pub ratio: AspectRatio,
    pub layout: Layout,
    pub resolution: Resolution,
    #[serde(rename = "frameRate")]
    pub frame_rate: FrameRate,
    pub background: Background,
}

impl Format {
    /// The output size. The resolution is the short side in every ratio; the long side follows
    /// the ratio, rounded to an even number (16:9 4K = 3840 × 2160, 21:9 FHD = 2520 × 1080).
    pub fn output_size(&self) -> Size {
        let p = self.resolution.short_side();
        let (w, h) = (self.ratio.width(), self.ratio.height());
        let even = |value: f64| round_to_int(value / 2.0) * 2;
        if w > h {
            Size::new(even(p as f64 * w as f64 / h as f64), p)
        } else if h > w {
            Size::new(p, even(p as f64 * h as f64 / w as f64))
        } else {
            Size::new(p, p)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn size(ratio: AspectRatio, resolution: Resolution) -> Size {
        Format {
            ratio,
            resolution,
            ..Format::default()
        }
        .output_size()
    }

    #[test]
    fn the_resolution_is_the_short_side() {
        let expected = [
            (
                AspectRatio::Portrait9x16,
                [(720, 1280), (1080, 1920), (1440, 2560), (2160, 3840)],
            ),
            (
                AspectRatio::Landscape16x9,
                [(1280, 720), (1920, 1080), (2560, 1440), (3840, 2160)],
            ),
            (
                AspectRatio::Square1x1,
                [(720, 720), (1080, 1080), (1440, 1440), (2160, 2160)],
            ),
            (
                AspectRatio::Portrait4x5,
                [(720, 900), (1080, 1350), (1440, 1800), (2160, 2700)],
            ),
            (
                AspectRatio::Landscape4x3,
                [(960, 720), (1440, 1080), (1920, 1440), (2880, 2160)],
            ),
            (
                AspectRatio::Cinema21x9,
                [(1680, 720), (2520, 1080), (3360, 1440), (5040, 2160)],
            ),
        ];
        for (ratio, sizes) in expected {
            for (resolution, (w, h)) in Resolution::ALL.iter().zip(sizes) {
                assert_eq!(
                    size(ratio, *resolution),
                    Size::new(w, h),
                    "{ratio:?} {resolution:?}"
                );
            }
        }
    }

    #[test]
    fn the_long_side_is_rounded_to_an_even_number() {
        for ratio in AspectRatio::ALL {
            for resolution in Resolution::ALL {
                let s = size(ratio, resolution);
                assert_eq!(s.width % 2, 0);
                assert_eq!(s.height % 2, 0);
            }
        }
    }

    /// Rounded up (#184): rounded down, a step of [`FrameRate::Fps30`] from a clip's edge would
    /// land 1 µs short of [`crate::MIN_CLIP_US`].
    #[test]
    fn frame_us_rounds_up_so_a_step_never_falls_short_of_a_frame() {
        let steps: Vec<_> = FrameRate::ALL.iter().map(|r| r.frame_us()).collect();
        assert_eq!(vec![41_667, 40_000, 33_334, 20_000, 16_667], steps);
    }

    #[test]
    fn labels() {
        assert_eq!(AspectRatio::Portrait9x16.label(), "9:16");
        assert_eq!(AspectRatio::Cinema21x9.label(), "21:9");
        assert_eq!(Resolution::Qhd.label(), "2K");
        assert_eq!(Resolution::Uhd.label(), "4K");
    }

    #[test]
    fn enums_use_the_kotlin_names() {
        assert_eq!(serde_json::to_string(&Resolution::Uhd).unwrap(), "\"UHD\"");
        assert_eq!(
            serde_json::to_string(&AspectRatio::Square1x1).unwrap(),
            "\"Square1x1\""
        );
        assert_eq!(
            serde_json::to_string(&FrameRate::Fps60).unwrap(),
            "\"Fps60\""
        );
    }
}
