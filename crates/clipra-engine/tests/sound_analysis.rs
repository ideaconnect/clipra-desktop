//! Speech and beats (#40) the way clips get them, ported from the mobile `SoundAnalyzerTest`: a
//! recording is decoded, analysed in the background and kept in the media cache, where the
//! resolver and the timeline read them.

use std::f64::consts::PI;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use clipra_engine::cache::{MediaCache, waveform};
use clipra_engine::import::file_uri;
use clipra_engine::jobs::Jobs;
use clipra_engine::render::{MediaResolver, ProjectRender};
use clipra_engine::resolver::{DesktopResolver, Purpose};
use clipra_engine::sound_analysis::{SoundAnalyzer, beats, cached_beats, cached_speech, speech};
use clipra_engine::wav::WavWriter;
use clipra_model::{
    AudioSettings, Clip, ClipType, EditCommand, ExtractAudio, Layer, MediaAsset, MediaKind,
    MediaRef, Project, SetLayerMuted,
};

const RATE: usize = 48_000;

/// A seeded generator of normal deviates (xorshift and Box-Muller), as the mobile tests use
/// `java.util.Random.nextGaussian`.
struct Gaussian(u64);

impl Gaussian {
    fn uniform(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        ((self.0 >> 11) as f64 + 0.5) / (1u64 << 53) as f64
    }

    fn next(&mut self) -> f64 {
        let (u, v) = (self.uniform(), self.uniform());
        (-2.0 * u.ln()).sqrt() * (2.0 * PI * v).cos()
    }
}

struct Setup {
    dir: PathBuf,
    cache: MediaCache,
    analyzer: Arc<SoundAnalyzer>,
    asset: MediaAsset,
}

impl Drop for Setup {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.dir).ok();
    }
}

fn write_wav(path: &Path, samples: &[f32]) {
    let mut writer = WavWriter::create(path, RATE as u32).unwrap();
    writer.write_samples(samples).unwrap();
    writer.finish().unwrap();
}

fn set_up(name: &str, samples: &[f32]) -> Setup {
    let dir = std::env::temp_dir().join(format!(
        "clipra-analysis-{name}-{}-{}",
        std::process::id(),
        clipra_engine::library::new_id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join(format!("{name}.wav"));
    write_wav(&file, samples);
    let cache = MediaCache::new(dir.join("cache"));
    let asset = MediaAsset {
        display_name: format!("{name}.wav"),
        duration_us: (samples.len() * 1_000_000 / RATE) as i64,
        has_audio: true,
        ..MediaAsset::new(name, file_uri(&file), MediaKind::Audio)
    };
    Setup {
        dir,
        analyzer: Arc::new(SoundAnalyzer::new(cache.clone())),
        cache,
        asset,
    }
}

/// A hum with some hiss, and a voice-like burst from 1 s to 3 s.
fn spoken(seconds: usize) -> Vec<f32> {
    let mut random = Gaussian(5);
    (0..RATE * seconds)
        .map(|i| {
            let t = i as f64 / RATE as f64;
            let voice = if (1.0..=3.0).contains(&t) {
                0.2 * (0.5 + 0.5 * (2.0 * PI * 4.0 * t).sin()) * random.next()
            } else {
                0.0
            };
            (0.04 * (2.0 * PI * 110.0 * t).sin() + 0.002 * random.next() + voice) as f32
        })
        .collect()
}

#[test]
fn speech_is_found_and_kept() {
    let s = set_up("voice", &spoken(6));
    let version = s.cache.voice_version();
    let speech = s.analyzer.prepare_speech(&s.asset).expect("speech");
    assert_eq!(1, speech.len(), "{speech:?}");
    assert!(
        (*speech[0].start() - 1_000_000).abs() <= 100_000,
        "{speech:?}"
    );
    assert!(
        (*speech[0].end() - 3_000_000).abs() <= 150_000,
        "{speech:?}"
    );
    assert_eq!(Some(&speech), cached_speech(&s.cache, &s.asset.id).as_ref());
    let media = DesktopResolver::new(s.cache.clone(), s.dir.join("luts"), Purpose::Export);
    assert_eq!(Some(speech), media.speech(&s.asset));
    // The preview hears of it.
    assert_eq!(version + 1, s.cache.voice_version());
}

#[test]
fn beats_line_up_with_the_kicks() {
    let mut random = Gaussian(9);
    let mut samples: Vec<f32> = (0..RATE * 16)
        .map(|i| {
            (0.04 * (2.0 * PI * 220.0 * i as f64 / RATE as f64).sin() + 0.003 * random.next())
                as f32
        })
        .collect();
    // 100 BPM from 0.4 s.
    let kicks: Vec<f64> = (0..26).map(|i| 0.4 + i as f64 * 0.6).collect();
    for kick in &kicks {
        let start = (kick * RATE as f64) as usize;
        for i in 0..RATE / 10 {
            if start + i >= samples.len() {
                break;
            }
            let t = i as f64 / RATE as f64;
            samples[start + i] +=
                (0.8 * (2.0 * PI * (60.0 - 200.0 * t) * t).sin() * (-t * 30.0).exp()) as f32;
        }
    }
    let s = set_up("music", &samples);
    let beats = s.analyzer.prepare_beats(&s.asset).expect("beats");
    assert!((beats.bpm - 100.0).abs() <= 2.0, "{} BPM", beats.bpm);
    for kick in &kicks[1..kicks.len() - 1] {
        let us = (kick * 1e6) as i64;
        assert!(
            beats.times_us.iter().any(|t| (t - us).abs() <= 30_000),
            "a beat near {kick} s"
        );
    }
    assert_eq!(Some(&beats), cached_beats(&s.cache, &s.asset.id).as_ref());
    assert_eq!(Some(beats), s.analyzer.beats(&s.asset));
}

/// 1.1.0 and older found the sound of some files too early (#303): what they kept is not read, and
/// goes once it is made again.
#[test]
fn what_an_older_clipra_found_is_made_again() {
    let s = set_up("old", &spoken(4));
    let file = s.dir.join("old.wav");
    // Where 1.1.0 kept them, with what no 4 s of sound give.
    let old = [
        ("waveforms/old.peaks", "loud"),
        ("analysis/old.speech", "7000000 8000000"),
        ("analysis/old.beats", "99\n7000000"),
    ]
    .map(|(name, text)| {
        let path = s.cache.root().join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, text).unwrap();
        path
    });
    assert_eq!(cached_speech(&s.cache, "old"), None);
    assert_eq!(cached_beats(&s.cache, "old"), None);

    let found = || {
        (
            waveform(&s.cache, "old", &file).unwrap().unwrap(),
            speech(&s.cache, "old", &file).unwrap().unwrap(),
            beats(&s.cache, "old", &file).unwrap().unwrap(),
        )
    };
    let made = found();
    assert_eq!(made.0.0.len(), 200);
    assert!((made.1[0].start() - 1_000_000).abs() <= 100_000, "{made:?}");
    assert_ne!(made.2.bpm, 99.0);
    for path in &old {
        assert!(!path.exists(), "{} is still there", path.display());
    }
    // Made once: found without the media from now on.
    std::fs::remove_file(&file).unwrap();
    assert_eq!(found(), made);
}

/// Auto-duck under speech (TabletAudio board): once music asks for it, the other clips' speech
/// is found in the background, and the music ducks under it in the timeline.
#[test]
fn music_ducks_under_the_speech_it_asks_for() {
    let s = set_up("autoduck-vo", &spoken(6));
    let vo = s.asset.clone();
    let played: Vec<f32> = (0..RATE * 6)
        .map(|i| (0.1 * (2.0 * PI * 220.0 * i as f64 / RATE as f64).sin()) as f32)
        .collect();
    let song_file = s.dir.join("autoduck-song.wav");
    write_wav(&song_file, &played);
    let song = MediaAsset {
        display_name: "song.wav".into(),
        duration_us: 6_000_000,
        has_audio: true,
        ..MediaAsset::new("autoduck-song", file_uri(&song_file), MediaKind::Audio)
    };
    let six_seconds = 6_000_000;
    let music = Clip {
        source: Some(MediaRef::new(&song.id, 0, six_seconds)),
        audio: AudioSettings {
            duck_under_speech: Some(12.0),
            ..AudioSettings::default()
        },
        ..Clip::new("music", ClipType::Audio, 0, six_seconds)
    };
    let voice = Clip {
        source: Some(MediaRef::new(&vo.id, 0, six_seconds)),
        ..Clip::new("voice", ClipType::Audio, 0, six_seconds)
    };
    let project = Project {
        media: vec![vo.clone(), song.clone()],
        layers: vec![
            Layer {
                clips: vec![Arc::new(music)],
                ..Layer::new("L1")
            },
            Layer {
                clips: vec![Arc::new(voice)],
                ..Layer::new("L2")
            },
        ],
        ..Project::new("autoduck", "Auto-duck")
    };
    // Only the voice's speech is wanted: the music's own isn't needed.
    let wanted: Vec<&str> = s
        .analyzer
        .speech_wanted(&project)
        .iter()
        .map(|a| a.id.as_str())
        .collect();
    assert_eq!(wanted, [vo.id.as_str()]);

    let jobs = Jobs::new(2);
    s.analyzer.request(&jobs, &project);
    jobs.wait_idle();

    assert!(s.analyzer.speech(&vo).is_some());
    assert!(s.analyzer.speech(&song).is_none());
    assert!(s.analyzer.speech_wanted(&project).is_empty());
    let media = DesktopResolver::new(s.cache.clone(), s.dir.join("luts"), Purpose::Export);
    let timeline = ProjectRender::timeline_with(&project, &media, 360, 640, 30);
    let music = &timeline.layers[0].clips[0];
    assert_eq!(1, music.ducks.len());
    let duck = &music.ducks[0];
    assert_eq!(12.0, duck.depth_db);
    assert!(
        (*duck.speech[0].start() - 1_000_000).abs() <= 100_000,
        "{:?}",
        duck.speech
    );
}

/// A clip turned all the way down is heard by nobody (#373): its speech isn't looked for. That
/// of a muted layer is, so that it is there when the layer is turned on again.
#[test]
fn speech_nobody_hears_is_not_looked_for() {
    let s = set_up("silent", &spoken(1));
    let talk = MediaAsset {
        kind: MediaKind::Video,
        ..s.asset.clone()
    };
    let song = MediaAsset {
        has_audio: true,
        ..MediaAsset::new("silent-song", "file://song", MediaKind::Audio)
    };
    let clip = |audio| Clip {
        source: Some(MediaRef::new(&talk.id, 0, 1_000_000)),
        audio,
        ..Clip::new("talk", ClipType::Video, 0, 1_000_000)
    };
    let music = |volume| Clip {
        source: Some(MediaRef::new(&song.id, 0, 1_000_000)),
        audio: AudioSettings {
            volume,
            duck_under_speech: Some(12.0),
            ..AudioSettings::default()
        },
        ..Clip::new("music", ClipType::Audio, 0, 1_000_000)
    };
    let project = |clips: Vec<Clip>| Project {
        media: vec![talk.clone(), song.clone()],
        layers: clips
            .into_iter()
            .enumerate()
            .map(|(i, clip)| Layer {
                clips: vec![Arc::new(clip)],
                ..Layer::new(format!("L{}", i + 1))
            })
            .collect(),
        ..Project::new("silent", "Silent")
    };
    let wanted = |project: &Project| -> Vec<String> {
        let assets = s.analyzer.speech_wanted(project);
        assets.iter().map(|a| a.id.clone()).collect()
    };
    let just_talk = [talk.id.clone()];
    let nothing: [String; 0] = [];

    // A clip that ducks the others.
    let ducking = AudioSettings {
        ducking: Some(12.0),
        ..AudioSettings::default()
    };
    let ducks = project(vec![clip(ducking.clone())]);
    assert_eq!(wanted(&ducks), just_talk);
    let silent = AudioSettings {
        volume: 0.0,
        ..ducking
    };
    assert_eq!(wanted(&project(vec![clip(silent)])), nothing);

    // After Detach audio the sound plays the media, the silent video doesn't.
    let detached = ExtractAudio::new("talk").apply(&ducks).unwrap();
    assert_eq!(wanted(&detached), just_talk);

    let muted = SetLayerMuted::new("L1", true).apply(&ducks).unwrap();
    assert_eq!(wanted(&muted), just_talk);

    // Auto-duck under speech on the music.
    let plain = clip(AudioSettings::default());
    assert_eq!(wanted(&project(vec![music(1.0), plain.clone()])), just_talk);
    assert_eq!(wanted(&project(vec![music(0.0), plain])), nothing);
    let silent = clip(AudioSettings {
        volume: 0.0,
        ..AudioSettings::default()
    });
    assert_eq!(wanted(&project(vec![music(1.0), silent])), nothing);
}

/// Beat markers on a clip: its beats are found in the background once, and not asked for again.
#[test]
fn beats_are_found_for_the_clips_that_show_them() {
    let s = set_up("beats", &spoken(3));
    let clip = Clip {
        source: Some(MediaRef::new(&s.asset.id, 0, 3_000_000)),
        audio: AudioSettings {
            beats: true,
            ..AudioSettings::default()
        },
        ..Clip::new("song", ClipType::Audio, 0, 3_000_000)
    };
    let project = Project {
        media: vec![s.asset.clone()],
        layers: vec![Layer {
            clips: vec![Arc::new(clip)],
            ..Layer::new("L1")
        }],
        ..Project::new("beats", "Beats")
    };
    assert_eq!(1, s.analyzer.beats_wanted(&project).len());
    let jobs = Jobs::new(1);
    s.analyzer.request(&jobs, &project);
    jobs.wait_idle();
    assert!(s.analyzer.beats(&s.asset).is_some());
    assert!(s.analyzer.beats_wanted(&project).is_empty());
}
