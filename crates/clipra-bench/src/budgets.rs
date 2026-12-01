//! The budgets of ADR 0006 (and the two that other documents set), one per measurement, for
//! the reference machine and the minimum machine.

use serde::{Deserialize, Serialize};

/// Which machine's budgets apply.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Machine {
    /// Strix Halo, Radeon 8060S.
    Reference,
    /// Suseł, Radeon 760M.
    Minimum,
}

impl Machine {
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "reference" => Some(Self::Reference),
            "minimum" => Some(Self::Minimum),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Reference => "reference",
            Self::Minimum => "minimum",
        }
    }
}

/// A limit a measured value must keep.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Limit {
    /// The value must be under this (times).
    Under(f64),
    /// The value must be at least this (frame rates).
    AtLeast(f64),
}

impl Limit {
    pub fn holds(self, value: f64) -> bool {
        match self {
            Self::Under(max) => value < max,
            Self::AtLeast(min) => value >= min,
        }
    }

    pub fn describe(self, unit: &str) -> String {
        match self {
            Self::Under(max) => format!("< {} {unit}", trim(max)),
            Self::AtLeast(min) => format!(">= {} {unit}", trim(min)),
        }
    }
}

/// `1.5` as "1.5", `29.0` as "29".
pub fn trim(value: f64) -> String {
    let text = format!("{value:.2}");
    text.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// One row of the table.
pub struct Budget {
    pub id: &'static str,
    /// What is measured, as the table says it.
    pub what: &'static str,
    pub unit: &'static str,
    pub reference: Option<Limit>,
    pub minimum: Option<Limit>,
    /// Where the budget is written.
    pub source: &'static str,
}

impl Budget {
    pub fn limit(&self, machine: Machine) -> Option<Limit> {
        match machine {
            Machine::Reference => self.reference,
            Machine::Minimum => self.minimum,
        }
    }
}

/// Every measurement, in the order of the table. "Real time" for a 60 fps project is read as
/// 59 frames a second or more, as "29 fps or more" is the budget of the 30 fps ones.
pub const BUDGETS: &[Budget] = &[
    Budget {
        id: "start",
        what: "Start to Home (first frame on screen)",
        unit: "s",
        reference: Some(Limit::Under(1.5)),
        minimum: Some(Limit::Under(2.0)),
        source: "ADR 0006",
    },
    Budget {
        id: "start-first",
        what: "First start, empty shader cache",
        unit: "s",
        reference: None,
        minimum: None,
        source: "",
    },
    Budget {
        id: "open",
        what: "Open a 3-layer 4K30 project to its first frame",
        unit: "ms",
        reference: None,
        minimum: None,
        source: "",
    },
    Budget {
        id: "preview-4k30",
        what: "Preview, 4K30, 3 video layers x 2 effects, at 1280x720",
        unit: "fps",
        reference: Some(Limit::AtLeast(29.0)),
        minimum: None,
        source: "ADR 0006",
    },
    Budget {
        id: "preview-1080p60",
        what: "Preview, 1080p60, 6 video layers, at 1280x720",
        unit: "fps",
        reference: Some(Limit::AtLeast(59.0)),
        minimum: None,
        source: "ADR 0006",
    },
    Budget {
        id: "preview-1080p30",
        what: "Preview, 1080p30 from 4K sources, 3 layers x 2 effects, at 1920x1080",
        unit: "fps",
        reference: None,
        minimum: Some(Limit::AtLeast(29.0)),
        source: "ADR 0006",
    },
    Budget {
        id: "seek-4k30",
        what: "Seek, 4K30, 3 layers, no proxies: the frame due on screen",
        unit: "ms",
        reference: None,
        minimum: None,
        source: "",
    },
    // ADR 0006's seek budgets are "a frame on screen": every layer shows a frame of the new
    // place, decoded on the way to the frame due, which follows (decided 2026-11-30,
    // docs/benchmarks.md).
    Budget {
        id: "seek-4k30-first",
        what: "Seek, 4K30, 3 layers, no proxies: a picture of the new place on screen",
        unit: "ms",
        reference: Some(Limit::Under(150.0)),
        minimum: None,
        source: "ADR 0006",
    },
    Budget {
        id: "step-4k30",
        what: "Next frame (Right), 4K30, 3 layers",
        unit: "ms",
        reference: None,
        minimum: None,
        source: "",
    },
    Budget {
        id: "seek-1080p30",
        what: "Seek, 1080p30 from 4K sources, 3 layers: the frame due on screen",
        unit: "ms",
        reference: None,
        minimum: None,
        source: "",
    },
    Budget {
        id: "seek-1080p30-first",
        what: "Seek, 1080p30 from 4K sources, 3 layers: a picture of the new place on screen",
        unit: "ms",
        reference: None,
        minimum: Some(Limit::Under(250.0)),
        source: "ADR 0006",
    },
    Budget {
        id: "step-1080p30",
        what: "Next frame (Right), 1080p30 from 4K sources, 3 layers",
        unit: "ms",
        reference: None,
        minimum: None,
        source: "",
    },
    Budget {
        id: "export-4k30-hevc",
        what: "Export 42 s, 3-layer 4K30, HEVC",
        unit: "s",
        reference: Some(Limit::Under(42.0)),
        minimum: None,
        source: "ADR 0006",
    },
    Budget {
        id: "export-4k30-h264",
        what: "Export 42 s, 3-layer 4K30, H.264",
        unit: "s",
        reference: None,
        minimum: None,
        source: "",
    },
    Budget {
        id: "export-4k30-av1",
        what: "Export 42 s, 3-layer 4K30, AV1",
        unit: "s",
        reference: None,
        minimum: None,
        source: "",
    },
    Budget {
        id: "export-1080p30-hevc",
        what: "Export 42 s, 3-layer 1080p30 from 4K sources, HEVC",
        unit: "s",
        reference: None,
        minimum: Some(Limit::Under(42.0)),
        source: "ADR 0006",
    },
    Budget {
        id: "export-1080p30-h264",
        what: "Export 42 s, 3-layer 1080p30 from 4K sources, H.264",
        unit: "s",
        reference: None,
        minimum: None,
        source: "",
    },
    Budget {
        id: "export-1080p30-av1",
        what: "Export 42 s, 3-layer 1080p30 from 4K sources, AV1",
        unit: "s",
        reference: None,
        minimum: None,
        source: "",
    },
    Budget {
        id: "captions-base",
        what: "Auto captions, Whisper base, 42 s of speech",
        unit: "s",
        reference: Some(Limit::Under(3.0)),
        minimum: Some(Limit::Under(10.0)),
        source: "ADR 0006",
    },
    Budget {
        id: "voice-cleanup",
        what: "AI voice cleanup, DeepFilterNet 3, 42 s of speech",
        unit: "s",
        // ADR 0005: 10 s of speech in under 1 s.
        reference: Some(Limit::Under(4.2)),
        minimum: Some(Limit::Under(4.2)),
        source: "ADR 0005",
    },
    Budget {
        id: "cutout-masks",
        what: "Cutout person masks of a 1080p30 clip (background job)",
        unit: "fps",
        reference: None,
        minimum: None,
        source: "",
    },
    Budget {
        id: "cutout-1080p",
        what: "Preview with Cutout, 1080p30, 2 layers, at 1920x1080",
        unit: "fps",
        reference: Some(Limit::AtLeast(29.0)),
        minimum: None,
        source: "ADR 0006",
    },
    Budget {
        id: "cutout-720p",
        what: "Preview with Cutout, 720p30, 2 layers, at 1280x720",
        unit: "fps",
        reference: None,
        minimum: Some(Limit::AtLeast(29.0)),
        source: "ADR 0006",
    },
    Budget {
        id: "timeline",
        what: "Timeline, 500 clips scrolling and zooming (--timeline-spike)",
        unit: "fps",
        reference: Some(Limit::AtLeast(59.0)),
        minimum: None,
        source: "M1-timeline",
    },
    Budget {
        id: "memory",
        what: "Peak memory (largest run above, resident)",
        unit: "MB",
        reference: None,
        minimum: None,
        source: "",
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_hold_on_their_side() {
        assert!(Limit::Under(1.5).holds(1.49));
        assert!(!Limit::Under(1.5).holds(1.5));
        assert!(Limit::AtLeast(29.0).holds(29.0));
        assert!(!Limit::AtLeast(29.0).holds(28.9));
        assert_eq!(Limit::Under(1.5).describe("s"), "< 1.5 s");
        assert_eq!(Limit::AtLeast(29.0).describe("fps"), ">= 29 fps");
    }

    #[test]
    fn ids_are_unique() {
        for (i, b) in BUDGETS.iter().enumerate() {
            assert!(BUDGETS[..i].iter().all(|o| o.id != b.id), "{}", b.id);
        }
    }
}
