//! A project that is only sound becomes a WAV file (#326, mobile `SoundExportTest`): what the
//! header says, both sides of the stereo mix, its length to the sample at both rates, and what a
//! video export guarantees too: pause, cancel, missing media, no original overwritten. No GPU is
//! needed, so these tests run everywhere.
//!
//! The sounds are written and read here byte by byte, not with the writer under test.

#[path = "common/unreadable.rs"]
mod unreadable;

use std::f64::consts::TAU;
use std::ops::Range;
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
use clipra_media::MediaError;
use clipra_ml::ModelStore;
use clipra_model::export::{ExportExtra, ExportSettings, SoundFormat};
use clipra_model::speed_curve::SpeedCurve;
use clipra_model::{
    Clip, ClipType, Layer, LoudnessTargets, MediaAsset, MediaKind, MediaRef, Project, Speed, shared,
};
use unreadable::unreadable_from_1s;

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

/// The ways a clip reads its sound: as it is, through Sonic at a speed and on a ramp, and back
/// to front, there on a ramp too.
fn ways() -> [(&'static str, Speed); 5] {
    let speed = |rate, ramp: Option<&str>, reverse| Speed {
        rate,
        ramp: ramp.map(String::from),
        reverse,
        ..Speed::default()
    };
    [
        ("1x", speed(1.0, None, false)),
        ("2x", speed(2.0, None, false)),
        ("a ramp", speed(1.0, Some("montage"), false)),
        ("reversed", speed(1.0, None, true)),
        ("a reversed ramp", speed(1.0, Some("montage"), true)),
    ]
}

/// Adds a layer to `project` with a clip of `file` that plays `stretch` of it at `speed`, from
/// `start_us` on. The file's name is its media id: a reversed sound is cached under it.
fn add_sound(
    project: &mut Project,
    file: &Path,
    start_us: i64,
    stretch: Range<i64>,
    speed: &Speed,
) {
    let id = file.file_name().unwrap().to_string_lossy().into_owned();
    project.media.push(MediaAsset {
        has_audio: true,
        duration_us: 3_000_000,
        ..MediaAsset::new(id.clone(), file_uri(file), MediaKind::Audio)
    });
    let length_us = SpeedCurve::timeline_duration(speed, stretch.end - stretch.start);
    let clip = Clip {
        source: Some(MediaRef::new(id.clone(), stretch.start, stretch.end)),
        speed: speed.clone(),
        ..Clip::new(id.clone(), ClipType::Audio, start_us, length_us)
    };
    project.layers.push(Layer {
        clips: shared([clip]),
        ..Layer::new(id)
    });
}

/// `file` alone, `stretch` of it at `speed`.
fn alone(file: &Path, stretch: Range<i64>, speed: &Speed) -> Project {
    let mut project = Project::new("p", "Trip");
    add_sound(&mut project, file, 0, stretch, speed);
    project
}

/// Asserts that `result` is the error of a sound that can't be read, and that it names `file`.
fn assert_unreadable(file: &Path, what: &str, result: &Result<ExportResult, ExportError>) {
    match result {
        Err(error @ ExportError::Clip { file: named, .. }) => {
            assert_eq!(named, file, "{what}");
            let text = error.to_string();
            assert!(text.contains(&*file.to_string_lossy()), "{what}: {text}");
        }
        _ => panic!("{what}: {result:?}"),
    }
}

/// The first second of `result`'s left side has the tone of `tones.wav`.
fn assert_tone_of_tones(what: &str, result: Result<ExportResult, ExportError>) {
    let done = result.unwrap_or_else(|e| panic!("{what}: {e}"));
    let wav = read_wav(&done.path);
    let heard = loudness_of(LEFT_HZ, &wav.left[..RATE as usize], RATE);
    assert!((heard - AMPLITUDE).abs() < 0.001, "{what}: {heard}");
}

/// A sound that can't be read to where its clip needs it fails the export, which names the file
/// and keeps nothing (#432), however the clip reads it.
#[test]
fn a_sound_that_cant_be_read_to_where_its_clip_needs_it_fails_the_export() {
    let dir = Dir::new("unreadable");
    let broken = unreadable_from_1s(&dir.0, "tone-fragments.m4a");
    for (way, speed) in ways() {
        let project = alone(&broken, 0..3_000_000, &speed);
        let result = export(&dir, &project, &at_rate(48_000));
        assert_unreadable(&broken, way, &result);
        assert_eq!(dir.exported(), [""; 0], "{way}");
    }
}

/// A raw AAC file that ends inside a packet's header has all of its sound: it exports like the
/// whole file, however the clip reads it, also where the clip is longer than the sound (#442).
#[test]
fn a_sound_that_ends_inside_a_header_exports_like_the_whole_one() {
    let dir = Dir::new("inside-a-header");
    let whole = media("tone.aac");
    let mut bytes = std::fs::read(&whole).unwrap();
    bytes.extend_from_within(..3);
    let stray = dir.join("stray.aac");
    std::fs::write(&stray, bytes).unwrap();
    for (way, speed) in ways() {
        let exported = |file: &Path| {
            let project = alone(file, 0..3_000_000, &speed);
            let done = export(&dir, &project, &at_rate(48_000));
            let done = done.unwrap_or_else(|e| panic!("{way}: {e}"));
            read_wav(&done.path).left
        };
        let sound = exported(&whole);
        // FFmpeg's sine is at an eighth of full scale.
        assert!(sound.iter().any(|s| *s > 0.1), "{way}: silent");
        assert!(exported(&stray) == sound, "{way}: not the same sound");
    }
}

/// Every reversed clip's sound is made before the export renders, not only the first one's: with
/// the second clip's file unreadable the export fails and names it.
#[test]
fn a_second_reversed_sound_that_cant_be_read_fails_the_export() {
    let dir = Dir::new("unreadable-second");
    let broken = unreadable_from_1s(&dir.0, "tone-fragments.m4a");
    write_tones(&dir.join("tones.wav"));
    let reversed = Speed {
        reverse: true,
        ..Speed::default()
    };
    let mut project = alone(&dir.join("tones.wav"), 0..3_000_000, &reversed);
    add_sound(&mut project, &broken, 3_000_000, 0..3_000_000, &reversed);
    let result = export(&dir, &project, &at_rate(48_000));
    assert_unreadable(&broken, "reversed", &result);
    assert_eq!(dir.exported(), [""; 0]);
}

/// Only what a clip needs counts (#432): the same file exports its first half second and its
/// first 0.9 s, before what can't be read, and from 2.4 s on, past it. A sound is decoded from
/// 0.2 s before its clip, so a clip from 2 s would start inside it.
#[test]
fn a_sound_clear_of_what_cant_be_read_exports() {
    let dir = Dir::new("unreadable-elsewhere");
    let broken = unreadable_from_1s(&dir.0, "tone-fragments.m4a");
    for stretch in [0..500_000, 0..900_000, 2_400_000..3_000_000] {
        for (way, speed) in ways() {
            let what = format!("{way} of {stretch:?}");
            let project = alone(&broken, stretch.clone(), &speed);
            let out = dir.join("videos").join("trip.wav");
            let control = ExportControl::default();
            // Slower than the decoder, which then reads on to what can't be read while the
            // clip still plays what is before it.
            let result = export_to(
                &dir,
                &project,
                &at_rate(48_000),
                out,
                &control,
                &mut |_, _| std::thread::sleep(Duration::from_millis(20)),
            );
            let done = result.unwrap_or_else(|e| panic!("{what}: {e}"));
            let left = read_wav(&done.path).left;
            let rms = (left.iter().map(|s| s * s).sum::<f64>() / left.len() as f64).sqrt();
            // FFmpeg's sine is at an eighth of full scale: 0.088 RMS.
            assert!(rms > 0.07, "{what}: {rms}");
        }
    }
}

/// A clip that isn't heard fails nothing (#432): on a muted layer, or turned all the way down.
#[test]
fn a_sound_that_cant_be_read_and_isnt_heard_fails_nothing() {
    let dir = Dir::new("unheard");
    let broken = unreadable_from_1s(&dir.0, "tone-fragments.m4a");
    write_tones(&dir.join("tones.wav"));
    for (way, speed) in ways() {
        for muted in [true, false] {
            let mut project = project(&dir.join("tones.wav"), 2_000_000);
            add_sound(&mut project, &broken, 0, 0..3_000_000, &speed);
            let layer = &mut project.layers[1];
            layer.muted = muted;
            if !muted {
                Arc::make_mut(&mut layer.clips[0]).audio.volume = 0.0;
            }
            let what = format!("{way}, muted {muted}");
            assert_tone_of_tones(&what, export(&dir, &project, &at_rate(48_000)));
        }
    }
}

/// A file that is gone before its clip starts was there when the export began: that fails too
/// (#432).
#[test]
fn a_sound_that_is_gone_before_its_clip_starts_fails_the_export() {
    let dir = Dir::new("gone");
    let (first, second) = (dir.join("first.wav"), dir.join("second.wav"));
    write_tones(&first);
    write_tones(&second);
    let mut project = alone(&first, 0..1_000_000, &Speed::default());
    add_sound(
        &mut project,
        &second,
        1_000_000,
        0..1_000_000,
        &Speed::default(),
    );
    let out = dir.join("videos").join("trip.wav");
    let control = ExportControl::default();
    let result = export_to(
        &dir,
        &project,
        &at_rate(48_000),
        out,
        &control,
        &mut |_, _| {
            std::fs::remove_file(&second).ok();
        },
    );
    assert_unreadable(&second, "gone", &result);
    assert_eq!(dir.exported(), [""; 0]);
}

/// Long enough for an export to reach the pause in its preparation.
const HOLD: Duration = Duration::from_millis(400);

/// Two sounds at once: `kept`, normalized, so that the preparation asks for the pause before it
/// measures it, and `second`.
fn beside_a_normalized_sound(kept: &Path, second: &Path) -> Project {
    let mut project = alone(kept, 0..1_000_000, &Speed::default());
    let first = project.layers.last_mut().unwrap();
    Arc::make_mut(&mut first.clips[0]).audio.loudness_target = Some(LoudnessTargets::SOCIAL);
    add_sound(&mut project, second, 0, 0..1_000_000, &Speed::default());
    project
}

/// Exports `project` paused from the start, so that its preparation holds, and does `meanwhile`
/// before it goes on.
fn export_held(
    dir: &Dir,
    project: &Project,
    meanwhile: impl FnOnce(&ExportControl) + Send,
) -> Result<ExportResult, ExportError> {
    let control = ExportControl::default();
    control.pause();
    std::thread::scope(|scope| {
        let control = &control;
        scope.spawn(move || {
            std::thread::sleep(HOLD);
            meanwhile(control);
            control.resume();
        });
        let out = dir.join("videos").join("trip.wav");
        export_to(dir, project, &at_rate(48_000), out, control, &mut |_, _| {})
    })
}

/// A sound whose file goes away while the export gets ready fails it, which names the file and
/// writes nothing (#449).
#[test]
fn a_sound_that_goes_away_while_the_export_gets_ready_fails_it() {
    let dir = Dir::new("went-away");
    let (kept, second) = (dir.join("kept.wav"), dir.join("second.wav"));
    write_tones(&kept);
    write_tones(&second);
    let project = beside_a_normalized_sound(&kept, &second);
    let result = export_held(&dir, &project, |_| std::fs::remove_file(&second).unwrap());
    assert_unreadable(&second, "gone while held", &result);
    assert_eq!(dir.exported(), [""; 0]);
}

/// One sound is missing from the start, which the user agreed to, and another goes away while the
/// export gets ready: it fails and names the second (#449).
#[test]
fn a_sound_that_goes_away_beside_one_left_out_is_named() {
    let dir = Dir::new("agreed-and-gone");
    let (kept, second) = (dir.join("kept.wav"), dir.join("second.wav"));
    write_tones(&kept);
    write_tones(&second);
    let mut project = beside_a_normalized_sound(&kept, &dir.join("agreed.wav"));
    add_sound(&mut project, &second, 0, 0..1_000_000, &Speed::default());
    let result = export_held(&dir, &project, |_| std::fs::remove_file(&second).unwrap());
    assert_unreadable(&second, "gone beside an agreed one", &result);
    assert_eq!(dir.exported(), [""; 0]);
}

/// A sound that is missing when the export starts is left out, as the user agreed to (#449).
#[test]
fn a_sound_that_is_missing_from_the_start_is_left_out() {
    let dir = Dir::new("missing-from-start");
    let kept = dir.join("kept.wav");
    write_tones(&kept);
    let project = beside_a_normalized_sound(&kept, &dir.join("second.wav"));
    export(&dir, &project, &at_rate(48_000)).unwrap();
    assert_eq!(dir.exported(), ["trip.wav"]);
}

/// A cancel during the hold is a cancel, also when a file went away (#449).
#[test]
fn a_cancel_comes_before_a_sound_that_went_away() {
    let dir = Dir::new("went-away-cancel");
    let (kept, second) = (dir.join("kept.wav"), dir.join("second.wav"));
    write_tones(&kept);
    write_tones(&second);
    let project = beside_a_normalized_sound(&kept, &second);
    let result = export_held(&dir, &project, |control| {
        std::fs::remove_file(&second).unwrap();
        control.cancel();
    });
    assert!(matches!(result, Err(ExportError::Cancelled)), "{result:?}");
    assert_eq!(dir.exported(), [""; 0]);
}

/// Damage, a file without sound and a missing file are no file that can't be read (#432): the
/// export goes on without them.
#[test]
fn a_damaged_a_soundless_and_a_missing_sound_fail_nothing() {
    let dir = Dir::new("damaged");
    write_tones(&dir.join("tones.wav"));
    // All of the tone's packets overwritten: nothing of it can be decoded.
    let damaged = dir.join("damaged.m4a");
    let mut bytes = std::fs::read(media("tone-440-44k.m4a")).unwrap();
    let data = bytes.windows(4).position(|name| name == b"mdat").unwrap();
    let size = u32::from_be_bytes(bytes[data - 4..data].try_into().unwrap()) as usize;
    for (i, byte) in bytes[data + 4..data + size - 4].iter_mut().enumerate() {
        *byte = (i * 37 + 11) as u8;
    }
    std::fs::write(&damaged, bytes).unwrap();

    let files = [damaged, media("small-h264.mp4"), dir.join("gone.m4a")];
    for file in files {
        for (way, speed) in ways() {
            let mut project = project(&dir.join("tones.wav"), 2_000_000);
            add_sound(&mut project, &file, 0, 0..1_000_000, &speed);
            let what = format!("{way} of {}", file.display());
            assert_tone_of_tones(&what, export(&dir, &project, &at_rate(48_000)));
        }
    }
}

/// A reversed clip's sound is made in the cache first: where that can't be written, the export
/// fails (#432). A sound that plays forwards needs no cache.
#[test]
fn a_reversed_sound_that_cant_be_cached_fails_the_export() {
    let dir = Dir::new("no-cache");
    write_tones(&dir.join("tones.wav"));
    // A file where the cache's folder should be.
    std::fs::write(dir.join("cache"), b"").unwrap();
    for (way, speed) in ways() {
        let project = alone(&dir.join("tones.wav"), 0..1_000_000, &speed);
        let result = export(&dir, &project, &at_rate(48_000));
        if speed.reverse {
            assert!(
                matches!(result, Err(ExportError::Media(MediaError::Io(_)))),
                "{way}: {result:?}"
            );
        } else {
            let done = result.unwrap_or_else(|e| panic!("{way}: {e}"));
            std::fs::remove_file(done.path).unwrap();
        }
        assert_eq!(dir.exported(), [""; 0], "{way}");
    }
}

/// A test's sound from the repository's `tests/media`.
fn media(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/media")
        .join(name)
}
