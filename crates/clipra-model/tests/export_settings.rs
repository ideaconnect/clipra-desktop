//! The mobile `ExportSettingsTest`: the size estimate of design/canvas/Export.dc.html.

use clipra_model::export::*;
use clipra_model::*;

fn mbps(settings: &ExportSettings) -> f64 {
    settings.video_mbps()
}

fn near(expected: f64, actual: f64) -> bool {
    (expected - actual).abs() <= 0.0001
}

#[test]
fn the_designs_default_is_12_mbps_and_64_mb_for_42_seconds() {
    let settings = ExportSettings::default();
    assert!(near(12.0, mbps(&settings)));
    assert_eq!(
        "~64.3",
        format_estimate(settings.estimated_megabytes(42_000_000), '.')
    );
}

#[test]
fn the_designs_4k_hevc_high_state() {
    // 45 × 0.6 (HEVC) × 1.6 (High) = 43.2 Mbps; 42 s gives 226.8 + 1.3 = 228 MB.
    let settings = ExportSettings {
        resolution: Resolution::Uhd,
        codec: VideoCodec::Hevc,
        quality: ExportQuality::High,
        ..ExportSettings::default()
    };
    assert!(near(43.2, mbps(&settings)));
    assert_eq!(
        "~228",
        format_estimate(settings.estimated_megabytes(42_000_000), '.')
    );
}

#[test]
fn frames_above_30_and_codecs_scale_the_bitrate() {
    let with = |change: fn(&mut ExportSettings)| {
        let mut settings = ExportSettings::default();
        change(&mut settings);
        mbps(&settings)
    };
    assert!(near(18.0, with(|s| s.frame_rate = FrameRate::Fps60)));
    assert!(near(12.0, with(|s| s.frame_rate = FrameRate::Fps30)));
    assert!(near(6.0, with(|s| s.codec = VideoCodec::Av1)));
    assert!(near(
        4.5,
        with(|s| {
            s.resolution = Resolution::Hd;
            s.quality = ExportQuality::Smaller;
        })
    ));
    assert_eq!(12_000_000, ExportSettings::default().video_bitrate());
}

#[test]
fn the_output_keeps_the_project_ratio() {
    let mut project = Project::new("p", "p");
    project.format.ratio = AspectRatio::Landscape16x9;
    let at = |resolution| ExportSettings {
        resolution,
        ..ExportSettings::default()
    };
    assert_eq!(
        Size::new(3840, 2160),
        at(Resolution::Uhd).output_size(&project)
    );
    assert_eq!(
        Size::new(1280, 720),
        at(Resolution::Hd).output_size(&project)
    );
}

#[test]
fn settings_start_from_the_project() {
    let settings = ExportSettings::for_project(&Format {
        resolution: Resolution::Qhd,
        frame_rate: FrameRate::Fps24,
        ..Format::default()
    });
    assert_eq!(Resolution::Qhd, settings.resolution);
    assert_eq!(FrameRate::Fps24, settings.frame_rate);
}

/// A project's first export (#25, mobile `ExportViewModel`): the codec, quality and captions of
/// the Export defaults, at the project's resolution and frame rate. No defaults chosen gives the
/// settings a project started from before.
#[test]
fn the_first_export_starts_from_the_defaults() {
    let format = Format {
        resolution: Resolution::Uhd,
        frame_rate: FrameRate::Fps60,
        ..Format::default()
    };
    let defaults = ExportDefaults {
        codec: VideoCodec::Hevc,
        quality: ExportQuality::High,
        captions: CaptionMode::Srt,
    };
    assert_eq!(
        ExportSettings {
            resolution: Resolution::Uhd,
            frame_rate: FrameRate::Fps60,
            codec: VideoCodec::Hevc,
            quality: ExportQuality::High,
            captions: CaptionMode::Srt,
            ..ExportSettings::default()
        },
        defaults.for_project(&format)
    );
    assert_eq!(
        ExportSettings::for_project(&format),
        ExportDefaults::default().for_project(&format)
    );
}

/// Custom quality is the bitrate typed, whatever the codec, resolution and frame rate, kept
/// between 0.5 and 200 Mbps. Mobile does the same since ideaconnect/clipra#333.
#[test]
fn a_custom_bitrate_is_the_one_typed() {
    let settings = ExportSettings {
        resolution: Resolution::Uhd,
        frame_rate: FrameRate::Fps60,
        codec: VideoCodec::Av1,
        custom_mbps: Some(30.0),
        ..ExportSettings::default()
    };
    assert!(near(30.0, mbps(&settings)));
    assert_eq!(30_000_000, settings.video_bitrate());
    // 30 Mbps for 42 s is 157.5 MB, and 1.3 MB of audio.
    assert_eq!(
        "~159",
        format_estimate(settings.estimated_megabytes(42_000_000), '.')
    );
    // The preset under it stays as it was.
    assert!(near(33.75, settings.preset_mbps()));
    let custom = |mbps| ExportSettings {
        custom_mbps: Some(mbps),
        ..ExportSettings::default()
    };
    assert!(near(0.5, custom(0.1).video_mbps()));
    assert!(near(200.0, custom(900.0).video_mbps()));
    assert!(near(0.5, custom(f64::NAN).video_mbps()));
}

/// Custom is written only when set, as on mobile since ideaconnect/clipra#333, and a project
/// without it reads as its preset.
#[test]
fn a_custom_bitrate_is_saved_only_when_set() {
    let preset = serde_json::to_value(ExportSettings::default()).unwrap();
    assert!(preset.get("customMbps").is_none());
    let custom = ExportSettings {
        custom_mbps: Some(25.0),
        ..ExportSettings::default()
    };
    let json = serde_json::to_value(&custom).unwrap();
    assert_eq!(json["customMbps"], 25.0);
    assert_eq!(json["quality"], "Recommended");
    let back: ExportSettings = serde_json::from_value(json).unwrap();
    assert_eq!(back, custom);
}
