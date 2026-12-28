//! A project that is only sound becomes a WAV file (#326, mobile `SoundExportTest`): what the
//! header says, both sides of the stereo mix, its length to the sample at both rates, and what a
//! video export guarantees too: pause, cancel, missing media, no original overwritten. No GPU is
//! needed, so these tests run everywhere.
//!
//! The sounds are written and read here byte by byte, not with the writer under test.

use std::f64::consts::TAU;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use clipra_engine::cache::MediaCache;
use clipra_engine::export::{
    ExportControl, ExportError, ExportResult, SoundServices, export_sound,
};
use clipra_engine::import::file_uri;
use clipra_engine::sound_analysis::SoundAnalyzer;
use clipra_engine::voice_cleaner::VoiceCleaner;
use clipra_ml::ModelStore;
use clipra_model::export::{ExportExtra, ExportSettings, SoundFormat};
use clipra_model::{Clip, ClipType, Layer, MediaAsset, MediaKind, MediaRef, Project, shared};

const RATE: u32 = 48_000;
/// The tone on the left, and the one on the right.
const LEFT_HZ: f64 = 440.0;
const RIGHT_HZ: f64 = 1_000.0;
const AMPLITUDE: f64 = 0.25;
/// No whole number of blocks, of samples at 44.1 kHz or of video frames.
const LENGTH_US: i64 = 1_234_567;

/// A folder of a test's own, deleted when it ends.
struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "clipra-export-sound-{name}-{}",
            clipra_engine::library::new_id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn join(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    /// The names in `videos`, the folder the tests export into.
    fn exported(&self) -> Vec<String> {
        let Ok(files) = std::fs::read_dir(self.join("videos")) else {
            return Vec::new();
        };
        let mut names: Vec<String> = files
            .map(|f| f.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

/// Two seconds of a tone on each side, as a 48 kHz stereo WAV.
fn write_tones(path: &Path) {
    let frames = RATE * 2;
    let mut bytes = Vec::new();
    bytes.extend(b"RIFF");
    bytes.extend((36 + frames * 4).to_le_bytes());
    bytes.extend(b"WAVEfmt ");
    bytes.extend(16u32.to_le_bytes());
    bytes.extend([1, 0, 2, 0]);
    bytes.extend(RATE.to_le_bytes());
    bytes.extend((RATE * 4).to_le_bytes());
    bytes.extend([4, 0, 16, 0]);
    bytes.extend(b"data");
    bytes.extend((frames * 4).to_le_bytes());
    for i in 0..frames {
        for hz in [LEFT_HZ, RIGHT_HZ] {
            let v = AMPLITUDE * (TAU * hz * f64::from(i) / f64::from(RATE)).sin();
            bytes.extend(((v * 32767.0).round() as i16).to_le_bytes());
        }
    }
    std::fs::write(path, bytes).unwrap();
}

/// A WAV file read back: what its header says, and its samples side by side.
struct Wav {
    channels: u16,
    rate: u32,
    bits: u16,
    left: Vec<f64>,
    right: Vec<f64>,
}

fn read_wav(path: &Path) -> Wav {
    let bytes = std::fs::read(path).unwrap();
    let u16_at = |at: usize| u16::from_le_bytes(bytes[at..at + 2].try_into().unwrap());
    let u32_at = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    assert_eq!(&bytes[0..4], b"RIFF");
    assert_eq!(u32_at(4) as usize, bytes.len() - 8, "the RIFF length");
    assert_eq!(&bytes[8..16], b"WAVEfmt ");
    assert_eq!(u16_at(20), 1, "PCM");
    let (channels, rate, bits) = (u16_at(22), u32_at(24), u16_at(34));
    assert_eq!(u32_at(28), rate * u32::from(channels * bits / 8));
    assert_eq!(u16_at(32), channels * bits / 8);
    assert_eq!(&bytes[36..40], b"data");
    assert_eq!(u32_at(40) as usize, bytes.len() - 44, "the data's length");
    let side = |at: usize| {
        bytes[44..]
            .as_chunks::<4>()
            .0
            .iter()
            .map(|f| f64::from(i16::from_le_bytes([f[at], f[at + 1]])) / 32767.0)
            .collect()
    };
    Wav {
        channels,
        rate,
        bits,
        left: side(0),
        right: side(2),
    }
}

/// How loud the tone of `hz` is in `samples`: its amplitude, over a whole number of its waves.
fn loudness_of(hz: f64, samples: &[f64], rate: u32) -> f64 {
    let waves = (samples.len() as f64 * hz / f64::from(rate)).floor();
    let n = (waves * f64::from(rate) / hz).round() as usize;
    let (mut a, mut b) = (0.0, 0.0);
    for (i, s) in samples[..n].iter().enumerate() {
        let at = TAU * hz * i as f64 / f64::from(rate);
        a += s * at.cos();
        b += s * at.sin();
    }
    2.0 * a.hypot(b) / n as f64
}

/// `file` alone on the timeline, for `length_us`.
fn project(file: &Path, length_us: i64) -> Project {
    let asset = MediaAsset {
        has_audio: true,
        duration_us: 2_000_000,
        ..MediaAsset::new("tones", file_uri(file), MediaKind::Audio)
    };
    let clip = Clip {
        source: Some(MediaRef::new("tones", 0, length_us)),
        ..Clip::new("c", ClipType::Audio, 0, length_us)
    };
    Project {
        media: vec![asset],
        layers: vec![Layer {
            clips: shared([clip]),
            ..Layer::new("L1")
        }],
        ..Project::new("p", "Trip")
    }
}

fn at_rate(sound_rate: i32) -> ExportSettings {
    ExportSettings {
        sound_rate,
        ..ExportSettings::default()
    }
}

/// Exports `project` into `out`; `progress` gets how many samples are done, and of how many.
fn export_to(
    dir: &Dir,
    project: &Project,
    settings: &ExportSettings,
    out: PathBuf,
    control: &ExportControl,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<ExportResult, ExportError> {
    let cache = MediaCache::new(dir.join("cache"));
    let voices = VoiceCleaner::new(cache.clone(), ModelStore::new(dir.join("models")));
    let analyzer = SoundAnalyzer::new(cache.clone());
    let luts = dir.join("luts");
    let services = SoundServices {
        cache: &cache,
        luts: &luts,
        voices: &voices,
        analyzer: &analyzer,
    };
    export_sound(
        &services,
        &Arc::new(project.clone()),
        settings,
        out,
        control,
        &mut |p| progress(p.frames_done, p.frames_total),
    )
}

fn export(
    dir: &Dir,
    project: &Project,
    settings: &ExportSettings,
) -> Result<ExportResult, ExportError> {
    let out = dir.join("videos").join("trip.wav");
    let control = ExportControl::default();
    export_to(dir, project, settings, out, &control, &mut |_, _| {})
}

/// The rate and the channels in the header, each tone on its own side, and the project's length
/// to a sample: at 44.1 kHz the resampler holds the last 16 back until it is told of the end.
#[test]
fn a_sound_keeps_its_sides_and_its_length_at_both_rates() {
    let dir = Dir::new("tones");
    write_tones(&dir.join("tones.wav"));
    let project = project(&dir.join("tones.wav"), LENGTH_US);
    for rate in ExportSettings::SOUND_RATES {
        let done = export(&dir, &project, &at_rate(rate)).unwrap();
        let wav = read_wav(&done.path);
        let rate = rate as u32;
        assert_eq!((wav.channels, wav.rate, wav.bits), (2, rate, 16));
        assert_eq!(done.frames, wav.left.len() as u64);

        let samples = LENGTH_US as f64 * f64::from(rate) / 1e6;
        let off = wav.left.len() as f64 - samples;
        assert!(off.abs() <= 1.0, "{rate} Hz: {off:+.2} samples");

        for (side, samples, own, other) in [
            ("left", &wav.left, LEFT_HZ, RIGHT_HZ),
            ("right", &wav.right, RIGHT_HZ, LEFT_HZ),
        ] {
            let (own, other) = (
                loudness_of(own, samples, rate),
                loudness_of(other, samples, rate),
            );
            assert!(
                (own - AMPLITUDE).abs() < 0.001,
                "{side} at {rate} Hz: {own}"
            );
            assert!(other < 0.001, "{side} at {rate} Hz has the other: {other}");
            // Up to the last sample: the tone doesn't fade or stop early.
            let end = &samples[samples.len() - rate as usize / 100..];
            let peak = end.iter().fold(0f64, |p, s| p.max(s.abs()));
            assert!(peak > 0.9 * AMPLITUDE, "{side} ends at {peak}");
        }
        assert_eq!(dir.exported(), ["trip.wav"], "no .part is left");
    }
}

/// At the engine's own rate the file holds the media's samples, each within a 16-bit step.
#[test]
fn a_sound_at_48_khz_is_the_medias_own() {
    let dir = Dir::new("same");
    write_tones(&dir.join("tones.wav"));
    let project = project(&dir.join("tones.wav"), 2_000_000);
    let done = export(&dir, &project, &at_rate(48_000)).unwrap();
    let (made, media) = (read_wav(&done.path), read_wav(&dir.join("tones.wav")));
    assert_eq!(made.left.len(), media.left.len());
    let off = |a: &[f64], b: &[f64]| {
        let each = a.iter().zip(b).map(|(a, b)| (a - b).abs());
        each.fold(0f64, f64::max) * 32767.0
    };
    assert!(off(&made.left, &media.left) < 1.5);
    assert!(off(&made.right, &media.right) < 1.5);
}

/// What can't be written yet is exported as WAV at 48 kHz.
#[test]
fn an_mp3_at_96_khz_is_exported_as_wav_at_48_khz() {
    let dir = Dir::new("mp3");
    write_tones(&dir.join("tones.wav"));
    let settings = ExportSettings {
        sound_format: SoundFormat::Mp3,
        ..at_rate(96_000)
    };
    let project = project(&dir.join("tones.wav"), LENGTH_US);
    let done = export(&dir, &project, &settings).unwrap();
    assert_eq!(read_wav(&done.path).rate, 48_000);
}

/// A paused export writes nothing more until it is resumed, and then the same file.
#[test]
fn a_paused_and_resumed_sound_is_the_same_file() {
    let dir = Dir::new("pause");
    write_tones(&dir.join("tones.wav"));
    let project = project(&dir.join("tones.wav"), LENGTH_US);
    let whole = export(&dir, &project, &at_rate(44_100)).unwrap();

    let control = ExportControl::default();
    let done = AtomicU64::new(0);
    let (paused, pauses) = mpsc::channel();
    // Taken by the one pause.
    let mut paused = Some(paused);
    let out = dir.join("videos").join("paused.wav");
    let result = std::thread::scope(|scope| {
        let (control, done) = (&control, &done);
        scope.spawn(move || {
            pauses.recv().unwrap();
            let at = done.load(Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(300));
            let still = done.load(Ordering::SeqCst);
            control.resume();
            assert_eq!(still, at, "it went on while paused");
        });
        let mut last = 0;
        export_to(
            &dir,
            &project,
            &at_rate(44_100),
            out,
            control,
            &mut |n, total| {
                assert!(last < n && n <= total);
                last = n;
                done.store(n, Ordering::SeqCst);
                if n >= total / 2
                    && let Some(paused) = paused.take()
                {
                    control.pause();
                    paused.send(()).unwrap();
                }
            },
        )
    });
    let resumed = result.unwrap();
    let bytes = |r: &ExportResult| std::fs::read(&r.path).unwrap();
    assert!(bytes(&resumed) == bytes(&whole), "not the same bytes");
}

/// A cancel ends a paused export without a resume, and leaves the folder empty.
#[test]
fn a_sound_cancelled_while_paused_leaves_nothing() {
    let dir = Dir::new("cancel");
    write_tones(&dir.join("tones.wav"));
    let project = project(&dir.join("tones.wav"), LENGTH_US);
    let settings = ExportSettings {
        extras: [ExportExtra::Project].into(),
        ..at_rate(48_000)
    };
    let control = Arc::new(ExportControl::default());
    let (ended, end) = mpsc::channel();
    let (paused, pauses) = mpsc::channel();
    let held = control.clone();
    let thread = std::thread::spawn(move || {
        let out = dir.join("videos").join("trip.wav");
        let result = export_to(&dir, &project, &settings, out, &held, &mut |_, _| {
            held.pause();
            paused.send(dir.exported()).unwrap();
        });
        ended.send((result, dir.exported())).unwrap();
    });
    let wait = Duration::from_secs(10);
    assert_eq!(pauses.recv_timeout(wait).unwrap(), ["trip.wav.part"]);
    assert!(end.recv_timeout(Duration::from_millis(200)).is_err());
    control.cancel();
    let (result, left) = end.recv_timeout(wait).expect("the cancel ends it");
    assert!(matches!(result, Err(ExportError::Cancelled)), "{result:?}");
    assert_eq!(left, [""; 0]);
    thread.join().unwrap();
}

/// With the file of every sound gone the export fails, instead of a silent file of the right
/// length. A file of a clip that isn't heard doesn't help; one sound that is there does.
#[test]
fn a_sound_with_every_file_missing_fails() {
    let dir = Dir::new("missing");
    let mut project = project(&dir.join("gone.wav"), LENGTH_US);
    let missing = export(&dir, &project, &at_rate(48_000));
    assert!(
        matches!(missing, Err(ExportError::MissingMedia)),
        "{missing:?}"
    );

    write_tones(&dir.join("tones.wav"));
    let there = MediaAsset {
        uri: file_uri(&dir.join("tones.wav")),
        id: "there".into(),
        ..project.media[0].clone()
    };
    project.media.push(there);
    let second = Clip {
        source: Some(MediaRef::new("there", 0, LENGTH_US)),
        ..Clip::new("d", ClipType::Audio, 0, LENGTH_US)
    };
    project.layers.push(Layer {
        muted: true,
        clips: shared([second]),
        ..Layer::new("L2")
    });
    let muted = export(&dir, &project, &at_rate(48_000));
    assert!(matches!(muted, Err(ExportError::MissingMedia)), "{muted:?}");
    assert_eq!(dir.exported(), [""; 0]);

    project.layers[1].muted = false;
    export(&dir, &project, &at_rate(48_000)).unwrap();
    assert_eq!(dir.exported(), ["trip.wav"]);
}

/// The project's own `.wav` is never written over.
#[test]
fn a_sound_never_replaces_an_original() {
    let dir = Dir::new("original");
    let tones = dir.join("tones.wav");
    write_tones(&tones);
    let before = std::fs::read(&tones).unwrap();
    let project = project(&tones, LENGTH_US);
    let control = ExportControl::default();
    let result = export_to(
        &dir,
        &project,
        &at_rate(48_000),
        tones.clone(),
        &control,
        &mut |_, _| {},
    );
    assert!(
        matches!(result, Err(ExportError::ReplacesOriginal)),
        "{result:?}"
    );
    assert!(std::fs::read(&tones).unwrap() == before);
    assert!(!dir.join("tones.wav.part").exists());
}

/// A WAV holds 6 h 12 min at 48 kHz (its lengths have 32 bits): a longer sound is refused before
/// the first sample.
#[test]
fn a_sound_too_long_for_a_wav_is_refused_at_once() {
    let dir = Dir::new("long");
    write_tones(&dir.join("tones.wav"));
    let project = project(&dir.join("tones.wav"), 7 * 3_600_000_000);
    let out = dir.join("videos").join("trip.wav");
    let control = ExportControl::default();
    let mut mixed = false;
    let result = export_to(
        &dir,
        &project,
        &at_rate(48_000),
        out,
        &control,
        &mut |_, _| {
            // A sound that isn't refused would take minutes.
            mixed = true;
            control.cancel();
        },
    );
    assert!(matches!(result, Err(ExportError::Media(_))), "{result:?}");
    assert!(!mixed);
    assert_eq!(dir.exported(), [""; 0]);
}

/// Next to it the project's `.otio` when it was asked for, and nothing a video would have.
#[test]
fn only_the_project_is_saved_next_to_a_sound() {
    let dir = Dir::new("extras");
    write_tones(&dir.join("tones.wav"));
    let project = project(&dir.join("tones.wav"), LENGTH_US);
    let settings = ExportSettings {
        extras: [
            ExportExtra::Audio,
            ExportExtra::Captions,
            ExportExtra::Cover,
            ExportExtra::Project,
        ]
        .into(),
        ..at_rate(48_000)
    };
    let done = export(&dir, &project, &settings).unwrap();
    let otio = dir.join("videos").join("trip.otio");
    assert_eq!(done.extras, [(ExportExtra::Project, otio)]);
    assert_eq!(dir.exported(), ["trip.otio", "trip.wav"]);
}
