//! Open-source licenses (mobile `LicensesScreen`, spec section 21, ADR 0002): every component
//! Clipra ships and its license, and a click shows the license text. The components that are not
//! Rust crates are listed here, as in `docs/third-party.md`; the Rust crates are generated from
//! the dependency tree by `cargo xtask licenses` (`licenses/crates.rs`). Cisco's OpenH264 is
//! never shipped, but Cisco's license asks for its text wherever licensing information is shown,
//! so its row is always there.

use std::rc::Rc;

use slint::{ComponentHandle, ModelRc, VecModel};

use crate::app::{Ui, with_ui};
use crate::tr::{tr, trf};
use crate::{LicenseRow, LicensesState, Screen};

mod crates;

/// A Rust crate the app ships, the license it is used under and its text (generated).
#[derive(Clone, Copy, Debug)]
pub struct CrateLicense {
    pub name: &'static str,
    pub version: &'static str,
    /// The crate's SPDX expression.
    pub license: &'static str,
    /// The licenses of the expression Clipra uses it under (ADR 0002's allowlist).
    pub used: &'static str,
    /// Its text in [`crates::TEXTS`].
    pub text: usize,
}

impl CrateLicense {
    pub fn text(&self) -> &'static str {
        crates::TEXTS[self.text]
    }
}

/// The Rust crates the app ships, by name.
pub fn crates() -> &'static [CrateLicense] {
    crates::CRATES
}

/// A component Clipra ships that is not a Rust crate, and its license (docs/third-party.md).
/// `text` is the license text; the libraries inside our FFmpeg build carry theirs in the source
/// offer.
#[derive(Clone, Copy, Debug)]
pub struct Component {
    pub name: &'static str,
    pub license: &'static str,
    pub text: Option<&'static str>,
}

const APACHE: &str = include_str!("../licenses/Apache-2.0.txt");
const LGPL_FFMPEG: &str = include_str!("../licenses/LGPL-2.1-FFmpeg.txt");
/// Cisco's license of its OpenH264 binary (BINARY_LICENSE.txt from openh264.org), verbatim.
const OPENH264_LICENSE: &str = include_str!("../licenses/OpenH264-BINARY_LICENSE.txt");

/// FFmpeg's row, which carries the source offer (ADR 0002), and the libraries inside our
/// FFmpeg build, whose texts come with that source.
const FFMPEG: usize = 0;
const FFMPEG_LIBRARIES: usize = 1;
/// Cisco's OpenH264, downloaded on request (ADR 0002).
const OPENH264: usize = 2;
/// Slint's row: its text is the `slint` crate's.
const SLINT: usize = 3;
/// Eigen, inside ONNX Runtime: MPL-2.0, so its row says where its exact source is (ADR 0002).
const EIGEN: usize = 7;

/// A component's name or license in the interface language: the words around the products'
/// names are translated, the names stay as they are.
fn translated(text: &'static str) -> String {
    match text {
        "FFmpeg (libavformat, libavcodec, libavutil, libswresample, libswscale), linked dynamically" => {
            tr(
                "FFmpeg (libavformat, libavcodec, libavutil, libswresample, libswscale), linked dynamically",
            )
        }
        "dav1d, SVT-AV1 and libopus, inside our FFmpeg build" => {
            tr("dav1d, SVT-AV1 and libopus, inside our FFmpeg build")
        }
        // Cisco's text, which stays as it is in every language.
        "OpenH264 Video Codec provided by Cisco Systems, Inc." => {
            tr("OpenH264 Video Codec provided by Cisco Systems, Inc.")
        }
        "BSD-2-Clause, with Cisco's AVC/H.264 patent license" => {
            tr("BSD-2-Clause, with Cisco's AVC/H.264 patent license")
        }
        "BSD-2-Clause, BSD-3-Clause with the AOM patent license" => {
            tr("BSD-2-Clause, BSD-3-Clause with the AOM patent license")
        }
        "whisper.cpp and ggml" => tr("whisper.cpp and ggml"),
        "ONNX Runtime and the libraries built into it" => {
            tr("ONNX Runtime and the libraries built into it")
        }
        "Dawn and Tint, inside ONNX Runtime" => tr("Dawn and Tint, inside ONNX Runtime"),
        "Eigen, inside ONNX Runtime" => tr("Eigen, inside ONNX Runtime"),
        "Marian NMT, with SentencePiece, ruy, intgemm and the code it builds in" => {
            tr("Marian NMT, with SentencePiece, ruy, intgemm and the code it builds in")
        }
        "DeepFilterNet (libDF, ported to Rust) and the DeepFilterNet 3 model" => {
            tr("DeepFilterNet (libDF, ported to Rust) and the DeepFilterNet 3 model")
        }
        "Sonic, as in AndroidX Media3, ported to Rust" => {
            tr("Sonic, as in AndroidX Media3, ported to Rust")
        }
        "OpenAI Whisper models (ggml conversions), downloaded" => {
            tr("OpenAI Whisper models (ggml conversions), downloaded")
        }
        "MediaPipe selfie segmenter and face detectors" => {
            tr("MediaPipe selfie segmenter and face detectors")
        }
        "Firefox Translations models (Mozilla), downloaded unmodified" => {
            tr("Firefox Translations models (Mozilla), downloaded unmodified")
        }
        other => other.to_string(),
    }
}

/// What the app ships besides its Rust crates, as docs/third-party.md lists it.
pub const COMPONENTS: &[Component] = &[
    Component {
        name: "FFmpeg (libavformat, libavcodec, libavutil, libswresample, libswscale), linked dynamically",
        license: "LGPL-2.1-or-later",
        text: Some(LGPL_FFMPEG),
    },
    Component {
        name: "dav1d, SVT-AV1 and libopus, inside our FFmpeg build",
        license: "BSD-2-Clause, BSD-3-Clause with the AOM patent license",
        text: None,
    },
    Component {
        name: "OpenH264 Video Codec provided by Cisco Systems, Inc.",
        license: "BSD-2-Clause, with Cisco's AVC/H.264 patent license",
        text: Some(OPENH264_LICENSE),
    },
    Component {
        name: "Slint",
        license: "Slint Royalty-free Desktop, Mobile, and Web Applications License 2.0",
        text: None,
    },
    Component {
        name: "whisper.cpp and ggml",
        license: "MIT",
        text: Some(include_str!("../licenses/MIT-whisper.cpp.txt")),
    },
    Component {
        name: "ONNX Runtime and the libraries built into it",
        license: "MIT, Apache-2.0, BSD, BSL-1.0",
        text: Some(include_str!("../licenses/ONNXRuntime.txt")),
    },
    Component {
        name: "Dawn and Tint, inside ONNX Runtime",
        license: "BSD-3-Clause, Apache-2.0, MIT",
        text: Some(include_str!("../licenses/Dawn.txt")),
    },
    Component {
        name: "Eigen, inside ONNX Runtime",
        license: "MPL-2.0",
        text: Some(include_str!("../licenses/MPL-2.0.txt")),
    },
    Component {
        name: "Marian NMT, with SentencePiece, ruy, intgemm and the code it builds in",
        license: "MIT, Apache-2.0, BSD, zlib",
        text: Some(include_str!("../licenses/Marian.txt")),
    },
    Component {
        name: "RNNoise",
        license: "BSD-3-Clause",
        text: Some(include_str!("../licenses/BSD-3-Clause-RNNoise.txt")),
    },
    Component {
        name: "DeepFilterNet (libDF, ported to Rust) and the DeepFilterNet 3 model",
        license: "MIT",
        text: Some(include_str!("../licenses/MIT-DeepFilterNet.txt")),
    },
    Component {
        name: "Sonic, as in AndroidX Media3, ported to Rust",
        license: "Apache-2.0",
        text: Some(APACHE),
    },
    Component {
        name: "OpenAI Whisper models (ggml conversions), downloaded",
        license: "MIT",
        text: Some(include_str!("../licenses/MIT-Whisper.txt")),
    },
    Component {
        name: "MediaPipe selfie segmenter and face detectors",
        license: "Apache-2.0",
        text: Some(APACHE),
    },
    Component {
        name: "Firefox Translations models (Mozilla), downloaded unmodified",
        license: "MPL-2.0",
        text: Some(include_str!("../licenses/MPL-2.0.txt")),
    },
    Component {
        name: "Bricolage Grotesque",
        license: "OFL-1.1",
        text: Some(include_str!(
            "../../../assets/licenses/OFL-BricolageGrotesque.txt"
        )),
    },
    Component {
        name: "Geist",
        license: "OFL-1.1",
        text: Some(include_str!("../../../assets/licenses/OFL-Geist.txt")),
    },
    Component {
        name: "Geist Mono",
        license: "OFL-1.1",
        text: Some(include_str!("../../../assets/licenses/OFL-GeistMono.txt")),
    },
];

/// One row of the list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row {
    /// "Libraries, models and fonts"
    ComponentsHeading,
    Component(usize),
    /// "Rust crates (423)"
    CratesHeading,
    Crate(usize),
}

/// The list as shown: the components, then the crates.
pub fn rows() -> Vec<Row> {
    std::iter::once(Row::ComponentsHeading)
        .chain((0..COMPONENTS.len()).map(Row::Component))
        .chain(std::iter::once(Row::CratesHeading))
        .chain((0..crates().len()).map(Row::Crate))
        .collect()
}

/// The text a row shows: Slint's comes from its crate.
fn text_of(row: Row) -> Option<&'static str> {
    match row {
        Row::Component(SLINT) => crates()
            .iter()
            .find(|c| c.name == "slint")
            .map(|c| c.text()),
        Row::Component(i) => COMPONENTS[i].text,
        Row::Crate(i) => Some(crates()[i].text()),
        Row::ComponentsHeading | Row::CratesHeading => None,
    }
}

/// License files wrap at about 80 columns; on screen the paragraphs read better joined and left
/// to wrap at the pane's width (mobile `reflow`).
pub fn reflow(text: &str) -> String {
    let mut paragraphs: Vec<Vec<&str>> = vec![Vec::new()];
    for line in text.trim().lines() {
        let line = line.trim();
        match paragraphs.last_mut() {
            Some(current) if !line.is_empty() => current.push(line),
            Some(current) if !current.is_empty() => paragraphs.push(Vec::new()),
            _ => {}
        }
    }
    paragraphs
        .iter()
        .filter(|p| !p.is_empty())
        .map(|p| p.join(" "))
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// Fills the list.
pub fn refresh(ui: &Rc<Ui>) {
    let state = ui.window.global::<LicensesState>();
    let rows: Vec<LicenseRow> = rows()
        .into_iter()
        .map(|row| match row {
            Row::ComponentsHeading => LicenseRow {
                title: tr("Libraries, models and fonts").into(),
                license: Default::default(),
                heading: true,
            },
            Row::CratesHeading => LicenseRow {
                title: trf("Rust crates ({})", &[&crates().len()]).into(),
                license: Default::default(),
                heading: true,
            },
            Row::Component(i) => LicenseRow {
                title: translated(COMPONENTS[i].name).into(),
                license: translated(COMPONENTS[i].license).into(),
                heading: false,
            },
            Row::Crate(i) => {
                let c = crates()[i];
                LicenseRow {
                    title: format!("{} {}", c.name, c.version).into(),
                    license: c.license.into(),
                    heading: false,
                }
            }
        })
        .collect();
    state.set_rows(ModelRc::new(VecModel::from(rows)));
    let selected = usize::try_from(state.get_selected()).unwrap_or(1);
    select(ui, selected);
}

/// Shows the license of the row at `index`.
fn select(ui: &Rc<Ui>, index: usize) {
    let all = rows();
    let Some(&row) = all.get(index) else {
        return;
    };
    let state = ui.window.global::<LicensesState>();
    let (title, license, note) = match row {
        Row::Component(i) => {
            let note = if i == FFMPEG {
                tr(
                    "Clipra uses FFmpeg under the LGPL, built without its GPL parts and linked dynamically. The FFmpeg source code and the configure line of this build are published with each release.",
                )
            } else if i == FFMPEG_LIBRARIES {
                tr("Their license texts come with the FFmpeg source of each release.")
            } else if i == OPENH264 {
                tr(
                    "Not part of Clipra: Clipra downloads Cisco's binary from Cisco only when you ask, to encode H.264 when the GPU can't. Cisco's license follows.",
                )
            } else if i == EIGEN {
                tr(
                    "Clipra uses Eigen under the MPL 2.0, as ONNX Runtime 1.31.0 pins it: the archive of github.com/eigen-mirror/eigen at commit 1d8b82b0, with ONNX Runtime's two s390x build patches. Each package names the exact sources in SOURCE.md, in its onnxruntime license folder.",
                )
            } else {
                String::new()
            };
            (
                translated(COMPONENTS[i].name),
                translated(COMPONENTS[i].license),
                note,
            )
        }
        Row::Crate(i) => {
            let c = crates()[i];
            (
                format!("{} {}", c.name, c.version),
                trf("Used under {}", &[&c.used]),
                String::new(),
            )
        }
        Row::ComponentsHeading | Row::CratesHeading => return,
    };
    state.set_selected(index as i32);
    state.set_title(title.into());
    state.set_license(license.into());
    state.set_note(note.into());
    state.set_has_source_offer(matches!(row, Row::Component(FFMPEG | FFMPEG_LIBRARIES)));
    state.set_text(text_of(row).map(reflow).unwrap_or_default().into());
}

/// Connects the screen's callbacks.
pub fn bind(ui: &Rc<Ui>) {
    let state = ui.window.global::<LicensesState>();
    state.on_select(|index| {
        with_ui(|ui| {
            if let Ok(i) = usize::try_from(index) {
                select(ui, i);
            }
        })
    });
    state.on_open_source_offer(|| {
        if let Err(e) = clipra_platform::open_url(clipra_engine::updates::RELEASES_URL) {
            log::warn!("can't open the releases page: {e}");
        }
    });
    state.on_back(|| with_ui(|ui| ui.window.set_screen(Screen::Settings)));
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    #[test]
    fn every_listed_license_text_ships_with_the_app() {
        for (i, component) in COMPONENTS.iter().enumerate() {
            let row = Row::Component(i);
            match text_of(row) {
                Some(text) => assert!(text.len() > 500, "{}", component.name),
                None => assert_eq!(i, FFMPEG_LIBRARIES, "{}", component.name),
            }
        }
        for c in crates() {
            assert!(c.text().len() > 200, "{} {}", c.name, c.version);
        }
    }

    /// Cisco's license of OpenH264, as its fourth condition asks: the whole text, verbatim (as
    /// openh264.org publishes BINARY_LICENSE.txt, 4,612 bytes), on the licenses screen.
    #[test]
    fn openh264_shows_cisco_s_license_verbatim() {
        assert_eq!(4_612, OPENH264_LICENSE.len());
        for part in [
            "About The Cisco-Provided Binary of OpenH264 Video Codec",
            "Copyright © 2014 Cisco Systems, Inc.",
            "AVC/H.264 Patent Portfolio License Notice",
            "AVC/H.264 Patent Portfolio License Conditions",
            "\"OpenH264 Video Codec provided by Cisco Systems, Inc.\"",
            "4.  Any third-party software that makes use of the Cisco-provided binary",
            "v1.0",
        ] {
            assert!(OPENH264_LICENSE.contains(part), "{part}");
        }
        assert_eq!(text_of(Row::Component(OPENH264)), Some(OPENH264_LICENSE));
        assert!(rows().contains(&Row::Component(OPENH264)));
    }

    /// ONNX Runtime ships with the app (issue #4): the screen names it, everything built into
    /// it with its license text, and Eigen (MPL-2.0, ADR 0002) on a row of its own.
    #[test]
    fn onnx_runtime_and_what_it_carries_are_listed() {
        let text = |name: &str| {
            let i = COMPONENTS
                .iter()
                .position(|c| c.name.starts_with(name))
                .unwrap_or_else(|| panic!("no {name} row"));
            text_of(Row::Component(i)).unwrap()
        };
        let onnx = text("ONNX Runtime");
        for part in [
            "Copyright (c) Microsoft Corporation",
            "Abseil",
            "Protocol Buffers",
            "ONNX (onnx/onnx)",
            "FlatBuffers",
            "RE2",
            "HowardHinnant/date",
            "SafeInt",
            "Microsoft GSL",
            "Boost Software License",
            "nlohmann/json",
            "cpuinfo",
        ] {
            assert!(onnx.contains(part), "{part}");
        }
        let dawn = text("Dawn");
        for part in [
            "The Dawn & Tint Authors",
            "SPIRV-Headers",
            "SPIRV-Tools",
            "Vulkan-Headers",
            "Vulkan-Utility-Libraries",
        ] {
            assert!(dawn.contains(part), "{part}");
        }
        assert!(text("Eigen").contains("Mozilla Public License Version 2.0"));
    }

    #[test]
    fn paragraphs_are_joined_for_the_screen() {
        let license = "MIT License\n\nPermission is hereby granted,\n  free of charge.\n\n\n\
                       THE SOFTWARE\nIS PROVIDED";
        assert_eq!(
            reflow(license),
            "MIT License\n\nPermission is hereby granted, free of charge.\n\n\
             THE SOFTWARE IS PROVIDED"
        );
    }

    /// The crates are the ones of Cargo.lock: run `cargo xtask licenses` after changing
    /// dependencies.
    #[test]
    fn the_crate_list_follows_cargo_lock() {
        let lock =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../Cargo.lock"))
                .expect("Cargo.lock");
        let mut locked = BTreeSet::new();
        for block in lock.split("[[package]]").skip(1) {
            let field = |key: &str| {
                block.lines().find_map(|l| {
                    l.strip_prefix(key)
                        .and_then(|r| r.trim_start().strip_prefix('='))
                        .map(|v| v.trim().trim_matches('"').to_string())
                })
            };
            // The crates.io crates patched in from Clipra's copies in third_party (ADR 0007)
            // ship like the others.
            let third_party = |name: &str| {
                std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../third_party"))
                    .join(name)
                    .is_dir()
            };
            if let (Some(name), Some(version)) = (field("name"), field("version"))
                && (field("source").is_some() || third_party(&name))
            {
                locked.insert(format!("{name} {version}"));
            }
        }
        let listed: BTreeSet<String> = crates()
            .iter()
            .map(|c| format!("{} {}", c.name, c.version))
            .chain(crates::NOT_SHIPPED.iter().map(|s| s.to_string()))
            .collect();
        let unlisted: Vec<_> = locked.difference(&listed).collect();
        let gone: Vec<_> = listed.difference(&locked).collect();
        assert!(
            unlisted.is_empty() && gone.is_empty(),
            "run `cargo xtask licenses`: new in Cargo.lock {unlisted:?}, no longer there {gone:?}"
        );
    }

    #[test]
    fn crates_are_used_under_allowed_licenses() {
        let allowed = [
            "Apache-2.0",
            "Apache-2.0 WITH LLVM-exception",
            "MIT",
            "MIT-0",
            "BSD-2-Clause",
            "BSD-3-Clause",
            "ISC",
            "Zlib",
            "OFL-1.1",
            "Unicode-3.0",
            "BSL-1.0",
            "CC0-1.0",
            "0BSD",
            "CDLA-Permissive-2.0",
            "LicenseRef-Slint-Royalty-free-2.0",
        ];
        for c in crates() {
            for used in c.used.split(" AND ") {
                assert!(allowed.contains(&used), "{} uses {used}", c.name);
            }
        }
        // The app's own crates are not third-party components.
        assert!(crates().iter().all(|c| !c.name.starts_with("clipra")));
        for name in ["slint", "wgpu", "serde", "ureq"] {
            assert!(crates().iter().any(|c| c.name == name), "{name} is missing");
        }
        assert_eq!(COMPONENTS[FFMPEG].license, "LGPL-2.1-or-later");
        assert!(COMPONENTS[EIGEN].name.starts_with("Eigen"));
        assert_eq!(COMPONENTS[EIGEN].license, "MPL-2.0");
        assert_eq!(COMPONENTS[SLINT].name, "Slint");
        assert_eq!(
            COMPONENTS[OPENH264].name,
            clipra_ml::codecs::OPENH264_NOTICE
        );
        let slint = text_of(Row::Component(SLINT)).unwrap();
        assert!(slint.contains("Slint Royalty-free"));
    }
}
