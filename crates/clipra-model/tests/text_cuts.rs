//! The mobile `TextCutsTest`: edit by text (#48), the design's numbers, and the stretches of
//! the timeline that go (`CutTimeRanges`) with captions, music and overlays kept in sync.

use std::collections::BTreeSet;
use std::sync::Arc;

use clipra_model::kotlin::round_to_long;
use clipra_model::text_cuts::{CutChoices, TextCuts, Token, TokenKind};
use clipra_model::{
    Animation, AudioSettings, CaptionOptions, CaptionSpec, Clip, ClipType, CreateCaptions,
    CutTimeRanges, DeleteClips, Edge, EditCommand, EditHistory, Layer, LinkGroup, MediaAsset,
    MediaKind, MediaRef, MoveClip, Project, SetSpeed, Speed, TextSpec, Transcript, TrimClip, Word,
    WordKind,
};

const SEC: i64 = 1_000_000;

fn w(text: &str, at: f64, d: f64) -> Word {
    Word::new(text, round_to_long(at * 1e6), round_to_long((at + d) * 1e6))
}

fn filler(text: &str, at: f64, d: f64) -> Word {
    Word {
        kind: WordKind::Filler,
        ..w(text, at, d)
    }
}

fn clip(id: &str, r#type: ClipType, start: i64, duration: i64, source: Option<MediaRef>) -> Clip {
    let mut clip = Clip::new(id, r#type, start, duration);
    clip.source = source;
    clip
}

fn on(id: &str, clip: Clip) -> Layer {
    Layer {
        clips: vec![Arc::new(clip)],
        ..Layer::new(id)
    }
}

/// The project of design/canvas/Transcript.dc.html, its two transcripts in timeline time.
fn project() -> Project {
    let first = vec![
        filler("um", 5.5, 0.4),
        w("We", 6.0, 0.4),
        w("finally", 6.4, 0.5),
        w("made", 6.9, 0.4),
        w("it", 7.3, 0.3),
        w("to", 7.6, 0.3),
        w("Lisbon.", 7.9, 0.9),
        w("The", 9.4, 0.3),
        w("light", 9.7, 0.4),
        w("here", 10.1, 0.3),
        w("is,", 10.4, 0.2),
        filler("uh,", 10.6, 0.3),
        w("unreal.", 10.9, 0.7),
    ];
    let second = vec![
        w("Tomorrow", 12.1, 0.5),
        w("we’re", 12.6, 0.3),
        w("taking", 12.9, 0.4),
        w("the", 13.3, 0.2),
        w("tram", 13.5, 0.4),
        w("up", 13.9, 0.3),
        w("to", 14.2, 0.2),
        w("Alfama,", 14.4, 0.6),
        w("and", 15.6, 0.2),
        w("then", 15.8, 0.4),
        filler("um", 16.2, 0.4),
        w("the", 16.6, 0.2),
        w("train", 16.8, 0.4),
        w("out", 17.2, 0.3),
        w("to", 17.5, 0.2),
        w("Sintra,", 17.7, 0.5),
        w("if", 18.9, 0.2),
        w("the", 19.1, 0.2),
        w("weather", 19.3, 0.5),
        w("holds,", 19.8, 0.6),
        filler("you know.", 20.6, 0.4),
    ];
    let sunset = clip(
        "sunset",
        ClipType::Video,
        0,
        12_000_000,
        Some(MediaRef::new("v", 0, 12_000_000)),
    );
    let voiceover = clip(
        "voice",
        ClipType::Audio,
        12_000_000,
        30_000_000,
        Some(MediaRef::new("a", 12_000_000, 42_000_000)),
    );
    let music = clip(
        "music",
        ClipType::Audio,
        0,
        42_000_000,
        Some(MediaRef::new("m", 0, 42_000_000)),
    );
    let mut title = clip("title", ClipType::Text, 16_000_000, 2_000_000, None);
    title.text = Some(TextSpec::new("Sintra"));
    Project {
        layers: vec![
            on("L1", music),
            on("L2", sunset),
            on("L3", voiceover),
            on("L4", title),
        ],
        transcripts: vec![
            Arc::new(Transcript::new("sunset", "en", first)),
            Arc::new(Transcript::new("voice", "en", second)),
        ],
        caption_options: CaptionOptions {
            new_layer: true,
            ..CaptionOptions::default()
        },
        ..Project::new("p", "p")
    }
}

#[test]
fn the_designs_numbers() {
    let project = project();
    let sources = TextCuts::sources(&project);
    assert_eq!(
        vec!["sunset", "voice"],
        sources
            .iter()
            .map(|s| s.clip.id.as_str())
            .collect::<Vec<_>>()
    );
    let choices = CutChoices::default();
    let summary = TextCuts::summary(&sources, &choices);
    assert_eq!(4, summary.fillers);
    assert_eq!(3, summary.long_pauses);
    assert_eq!(7, summary.cuts);
    assert_eq!(3_400_000, summary.cut_us);
    // 0:42.0 becomes 0:38.6.
    assert_eq!(38_600_000, 42_000_000 - summary.cut_us);

    let stricter = CutChoices {
        threshold_us: 600_000,
        ..choices.clone()
    };
    assert_eq!(1, TextCuts::summary(&sources, &stricter).long_pauses);
    assert_eq!(5, TextCuts::summary(&sources, &stricter).cuts);

    let tokens: Vec<_> = sources.iter().flat_map(|s| &s.tokens).collect();
    let we = tokens.iter().find(|t| t.text == "We").unwrap();
    let um = tokens.iter().find(|t| t.kind == TokenKind::Filler).unwrap();
    let tapped = choices.toggle(we).toggle(um);
    assert_eq!(7, TextCuts::summary(&sources, &tapped).cuts);
    assert!(tapped.is_cut(we));
    assert!(!tapped.is_cut(um));
    // A restored filler stays uncut, and the tapped word cut, once the switches are off.
    let off = CutChoices {
        fillers: false,
        pauses: false,
        ..tapped
    };
    assert_eq!(1, TextCuts::summary(&sources, &off).cuts);
    let none = CutChoices {
        fillers: false,
        pauses: false,
        ..CutChoices::default()
    };
    assert_eq!(0, TextCuts::summary(&sources, &none).cuts);
}

#[test]
fn after_cutting_captions_music_and_overlays_stay_in_sync() {
    let captioned = CreateCaptions::new(["sunset", "voice"])
        .apply(&project())
        .unwrap();
    let sources = TextCuts::sources(&captioned);
    let ranges = TextCuts::ranges(&sources, &CutChoices::default());
    let removed: i64 = ranges.iter().map(|r| r.end() - r.start()).sum();
    assert_eq!(3_400_000, removed);
    let cut = CutTimeRanges::new(ranges.clone())
        .apply(&captioned)
        .unwrap();

    // The length, and the overlay moved up by what was cut before it.
    assert_eq!(42_000_000 - removed, cut.duration_us());
    let before: i64 = ranges
        .iter()
        .filter(|r| *r.end() <= 16_000_000)
        .map(|r| r.end() - r.start())
        .sum();
    assert_eq!(
        16_000_000 - before,
        cut.find_clip("title").unwrap().1.start_us
    );

    // Every caption word shows when its source clip plays it.
    let captions = &cut.layers.last().unwrap().clips;
    assert!(!captions.is_empty());
    for caption in captions {
        for word in &caption.caption.as_ref().unwrap().words {
            let shown = caption.start_us + word.start_us;
            let played = played_at(&cut, &word.text, shown);
            assert!(
                (shown - played).abs() <= 1,
                "{} shown at {shown}, played at {played}",
                word.text
            );
        }
    }
    // The music was cut with everything else and still covers the whole video.
    let music_parts = &cut.layers[0].clips;
    assert_eq!(
        cut.duration_us(),
        music_parts.iter().map(|c| c.duration_us).sum::<i64>()
    );
    assert!(
        music_parts
            .windows(2)
            .all(|w| w[0].end_us() == w[1].start_us)
    );
    // Cut words are gone from the edit-by-text view; the rest remain.
    let after: Vec<_> = TextCuts::sources(&cut)
        .into_iter()
        .flat_map(|s| s.tokens)
        .collect();
    assert!(after.iter().all(|t| t.kind != TokenKind::Filler));
    assert_eq!(
        30,
        after.iter().filter(|t| t.kind == TokenKind::Word).count()
    );
}

#[test]
fn words_cut_together_leave_no_slivers_and_their_caption_goes() {
    let captioned = CreateCaptions::new(["sunset"]).apply(&project()).unwrap();
    let sources = TextCuts::sources(&captioned);
    let tokens = &sources[0].tokens;
    // "We finally made it to Lisbon." has 0.1 s gaps in it, too short to be pauses.
    let mut choices = CutChoices {
        fillers: false,
        pauses: false,
        ..CutChoices::default()
    };
    for text in ["We", "finally", "made", "it", "to", "Lisbon."] {
        choices = choices.toggle(tokens.iter().find(|t| t.text == text).unwrap());
    }
    let ranges = TextCuts::ranges(&sources, &choices);
    assert_eq!(vec![6_000_000..=8_800_000], ranges);
    let cut = CutTimeRanges::new(ranges).apply(&captioned).unwrap();
    let captions: Vec<String> = cut
        .layers
        .last()
        .unwrap()
        .clips
        .iter()
        .map(|c| c.caption.as_ref().unwrap().text())
        .collect();
    assert!(
        captions
            .iter()
            .all(|c| !c.is_empty() && !c.contains("Lisbon"))
    );
    // The source is split around the cut, nothing more.
    assert_eq!(2, cut.layers[1].clips.len());
}

/// Where the source clip that has `text` in its transcript plays it, nearest `near`.
fn played_at(project: &Project, text: &str, near: i64) -> i64 {
    project
        .transcripts
        .iter()
        .flat_map(|transcript| {
            let clip = project.find_clip(&transcript.clip_id).unwrap().1;
            let media = clip.source.as_ref().unwrap();
            transcript
                .words
                .iter()
                .filter(|w| w.text == text)
                .map(move |w| clip.start_us + (w.start_us - media.in_point_us))
                .filter(move |t| (clip.start_us..clip.end_us()).contains(t))
        })
        .min_by_key(|t| (t - near).abs())
        .unwrap()
}

// A cut inside a clip (#275): each end of the clip keeps what belongs to it, and the link
// groups divide at the cut.

/// The animation of a part that keeps the way in, the way out, both or neither; all loop.
fn animation(enter: bool, exit: bool) -> Option<Animation> {
    Some(Animation {
        enter: enter.then(|| "fade".into()),
        enter_us: enter.then_some(400_000),
        exit: exit.then(|| "zoom_out".into()),
        exit_us: exit.then_some(300_000),
        r#loop: Some("pulse".into()),
    })
}

/// A 10 s clip with fades of 0.5 and 0.7 s, both animations and a loop.
fn with_ends(id: &str, r#type: ClipType) -> Clip {
    let mut clip = clip(
        id,
        r#type,
        0,
        10 * SEC,
        Some(MediaRef::new(id, 0, 10 * SEC)),
    );
    clip.audio = AudioSettings {
        volume: 0.8,
        fade_in_us: 500_000,
        fade_out_us: 700_000,
        ..AudioSettings::default()
    };
    clip.animation = animation(true, true);
    clip
}

/// Volume, fade in, fade out and animation.
fn ends(clip: &Clip) -> (f32, i64, i64, Option<Animation>) {
    (
        clip.audio.volume,
        clip.audio.fade_in_us,
        clip.audio.fade_out_us,
        clip.animation.clone(),
    )
}

/// A caption up from `start` to `end`, its one word said from `from` to `to` (timeline times).
fn caption(id: &str, (start, end): (i64, i64), (from, to): (i64, i64)) -> Clip {
    let mut caption = clip(id, ClipType::Caption, start, end - start, None);
    let word = Word::new(id, from - start, to - start);
    caption.caption = Some(CaptionSpec::new(vec![word]));
    caption
}

fn title(id: &str, start: i64, end: i64) -> Clip {
    let mut title = clip(id, ClipType::Text, start, end - start, None);
    title.text = Some(TextSpec::new(id));
    title
}

fn locked(layer: Layer) -> Layer {
    Layer {
        locked: true,
        ..layer
    }
}

fn link(id: &str, clips: &[&str]) -> Arc<LinkGroup> {
    Arc::new(LinkGroup {
        id: id.into(),
        clip_ids: clips.iter().map(|c| c.to_string()).collect(),
    })
}

fn linked(layers: Vec<Layer>, links: Vec<Arc<LinkGroup>>) -> Project {
    Project {
        layers,
        links,
        ..Project::new("p", "p")
    }
}

/// Applies through the history and checks that undo and redo give back both projects.
fn apply(command: impl EditCommand, project: &Project) -> Project {
    let mut history = EditHistory::new(project.clone());
    let edited = history.apply(command).unwrap();
    assert_eq!(*project, *history.undo());
    assert_eq!(edited, history.redo());
    (*edited).clone()
}

/// Cuts the (from, to) stretches.
fn cut(project: &Project, ranges: &[(i64, i64)]) -> Project {
    let ranges = ranges.iter().map(|&(from, to)| from..=to).collect();
    apply(CutTimeRanges::new(ranges), project)
}

fn clips_of<'a>(project: &'a Project, layer: &str) -> Vec<&'a Clip> {
    let layer = project.layers.iter().find(|l| l.id == layer).unwrap();
    layer.clips.iter().map(|c| c.as_ref()).collect()
}

/// The id of the clip that starts at `start_us` on `layer`.
fn id_at(project: &Project, layer: &str, start_us: i64) -> String {
    let clips = clips_of(project, layer);
    let found = clips.iter().find(|c| c.start_us == start_us);
    found.unwrap().id.clone()
}

fn set<S: AsRef<str>>(ids: &[S]) -> BTreeSet<String> {
    ids.iter().map(|id| id.as_ref().to_string()).collect()
}

/// The link groups as sets, in no order.
fn groups(project: &Project) -> Vec<BTreeSet<String>> {
    let mut groups: Vec<_> = project.links.iter().map(|g| set(&g.clip_ids)).collect();
    groups.sort();
    groups
}

fn sorted(mut groups: Vec<BTreeSet<String>>) -> Vec<BTreeSet<String>> {
    groups.sort();
    groups
}

#[test]
fn a_word_cut_from_a_clip_leaves_each_end_where_it_was() {
    // The music is linked to nothing: the rule is for every clip across the cut.
    let project = linked(
        vec![
            on("music", with_ends("music", ClipType::Audio)),
            on("talk", with_ends("talk", ClipType::Video)),
        ],
        Vec::new(),
    );
    let cut = cut(&project, &[(5 * SEC, 5_500_000)]);
    for layer in ["music", "talk"] {
        let parts = clips_of(&cut, layer);
        assert_eq!(2, parts.len());
        assert_eq!((0.8, 500_000, 0, animation(true, false)), ends(parts[0]));
        assert_eq!((0.8, 0, 700_000, animation(false, true)), ends(parts[1]));
    }
    assert!(cut.links.is_empty());
}

#[test]
fn a_part_between_two_cuts_has_neither_end() {
    let project = linked(
        vec![on("talk", with_ends("talk", ClipType::Video))],
        Vec::new(),
    );
    let cut = cut(&project, &[(3 * SEC, 4 * SEC), (7 * SEC, 8 * SEC)]);
    let parts: Vec<_> = clips_of(&cut, "talk").into_iter().map(ends).collect();
    assert_eq!(
        vec![
            (0.8, 500_000, 0, animation(true, false)),
            (0.8, 0, 0, animation(false, false)),
            (0.8, 0, 700_000, animation(false, true)),
        ],
        parts
    );
}

#[test]
fn a_cut_at_a_clips_edge_keeps_both_ends() {
    let project = linked(
        vec![on("talk", with_ends("talk", ClipType::Video))],
        Vec::new(),
    );
    let whole = ends(clips_of(&project, "talk")[0]);
    for range in [(0, SEC), (9 * SEC, 10 * SEC)] {
        let cut = cut(&project, &[range]);
        let parts = clips_of(&cut, "talk");
        assert_eq!(1, parts.len());
        assert_eq!("talk", parts[0].id);
        assert_eq!((0, 9 * SEC), (parts[0].start_us, parts[0].duration_us));
        assert_eq!(whole, ends(parts[0]));
    }
}

#[test]
fn a_fade_longer_than_its_part_lasts_the_whole_part() {
    let mut talk = with_ends("talk", ClipType::Video);
    talk.audio.fade_in_us = 3 * SEC;
    talk.audio.fade_out_us = 4 * SEC;
    let project = linked(vec![on("talk", talk)], Vec::new());
    let cut = cut(&project, &[(SEC, 8 * SEC)]);
    let fades: Vec<_> = clips_of(&cut, "talk")
        .iter()
        .map(|c| (c.audio.fade_in_us, c.audio.fade_out_us))
        .collect();
    assert_eq!(vec![(SEC, 0), (0, 2 * SEC)], fades);
}

/// A talk with its detached sound, captions at 1-2 and 7-8 s linked to `captioned`, and a
/// voice-over at 2-9 s with a caption of its own at 7-9 s.
fn talk_with_captions(captioned: &str) -> Project {
    let captions = Layer {
        clips: vec![
            Arc::new(caption("c1", (SEC, 2 * SEC), (SEC, 2 * SEC))),
            Arc::new(caption("c2", (7 * SEC, 8 * SEC), (7 * SEC, 8 * SEC))),
        ],
        ..Layer::new("captions")
    };
    let voice = clip(
        "voice",
        ClipType::Audio,
        2 * SEC,
        7 * SEC,
        Some(MediaRef::new("voice", 0, 7 * SEC)),
    );
    let voice_caption = caption("vc", (7 * SEC, 9 * SEC), (7 * SEC, 9 * SEC));
    linked(
        vec![
            on("talk", with_ends("talk", ClipType::Video)),
            on("sound", with_ends("sound", ClipType::Audio)),
            captions,
            on("voice", voice),
            on("voice captions", voice_caption),
        ],
        vec![
            link("g1", &["talk", "sound"]),
            link("g2", &[captioned, "c1", "c2"]),
            link("g3", &["voice", "vc"]),
        ],
    )
}

#[test]
fn each_link_group_divides_at_the_cut_on_its_own() {
    for captioned in ["talk", "sound"] {
        let cut = cut(&talk_with_captions(captioned), &[(5 * SEC, 6 * SEC)]);
        let talk = id_at(&cut, "talk", 5 * SEC);
        let sound = id_at(&cut, "sound", 5 * SEC);
        let voice = id_at(&cut, "voice", 5 * SEC);
        let source = if captioned == "talk" { &talk } else { &sound };
        // Nothing before the cut is linked to the voice-over, so its left part is linked to
        // nothing.
        assert_eq!(
            sorted(vec![
                set(&["talk", "sound"]),
                set(&[&talk, &sound]),
                set(&[captioned, "c1"]),
                set(&[source.as_str(), "c2"]),
                set(&[voice.as_str(), "vc"]),
            ]),
            groups(&cut)
        );
        let group_ids: BTreeSet<&str> = cut.links.iter().map(|g| g.id.as_str()).collect();
        assert_eq!(5, group_ids.len());

        let deleted = apply(
            DeleteClips {
                clip_ids: vec!["talk".into()],
                ripple: false,
            },
            &cut,
        );
        let left: Vec<&str> = deleted
            .layers
            .iter()
            .flat_map(|l| &l.clips)
            .map(|c| c.id.as_str())
            .collect();
        assert_eq!(
            set(&[&talk, &sound, "c2", "voice", &voice, "vc"]),
            set(&left)
        );

        let moved = apply(MoveClip::new(talk.clone(), 20 * SEC), &cut);
        let start = |id: &str| moved.find_clip(id).unwrap().1.start_us;
        assert_eq!(
            (20 * SEC, 20 * SEC, 21 * SEC),
            (start(&talk), start(&sound), start("c2"))
        );
        assert_eq!((0, 0, SEC), (start("talk"), start("sound"), start("c1")));
    }
}

#[test]
fn a_group_with_no_clip_cut_in_two_stays_whole() {
    let mut project = talk_with_captions("talk");
    project.layers.push(on("title", title("title", 0, SEC)));
    project
        .layers
        .push(on("logo", title("logo", 8 * SEC, 9 * SEC)));
    project.links.push(link("by hand", &["title", "logo"]));
    let cut = cut(&project, &[(5 * SEC, 6 * SEC)]);
    assert!(groups(&cut).contains(&set(&["title", "logo"])));
}

#[test]
fn a_linked_clip_on_a_locked_layer_goes_with_the_part_it_mostly_plays_on() {
    let project = linked(
        vec![
            on("talk", with_ends("talk", ClipType::Video)),
            locked(on("early", title("early", 2 * SEC, 5_500_000))),
            locked(on("late", title("late", 4_800_000, 6_800_000))),
        ],
        vec![link("g1", &["talk", "early", "late"])],
    );
    let cut = cut(&project, &[(5 * SEC, 6 * SEC)]);
    assert_eq!(project.layers[1..], cut.layers[1..]);
    let talk = id_at(&cut, "talk", 5 * SEC);
    assert_eq!(
        sorted(vec![set(&["talk", "early"]), set(&[talk.as_str(), "late"])]),
        groups(&cut)
    );
}

#[test]
fn a_caption_part_left_without_words_is_in_no_link_group() {
    // c1 stays up after its word, and c2 is up before its word, as Auto captions leaves them.
    let captions = Layer {
        clips: vec![
            Arc::new(caption("c1", (SEC, 3 * SEC), (SEC, 2 * SEC))),
            Arc::new(caption("c2", (6 * SEC, 9 * SEC), (7 * SEC, 8 * SEC))),
        ],
        ..Layer::new("captions")
    };
    let project = linked(
        vec![on("talk", with_ends("talk", ClipType::Video)), captions],
        vec![link("g1", &["talk", "c1", "c2"])],
    );
    for (from, to) in [(2_200_000, 2_500_000), (6_200_000, 6_500_000)] {
        let cut = cut(&project, &[(from, to)]);
        let talk = id_at(&cut, "talk", from);
        let captions = clips_of(&cut, "captions");
        assert_eq!(2, captions.len());
        assert_eq!(
            sorted(vec![
                set(&["talk", captions[0].id.as_str()]),
                set(&[talk.as_str(), captions[1].id.as_str()]),
            ]),
            groups(&cut)
        );
    }
}

// Clips on locked layers, and reversed ones (#313).

/// `words` said in a 10 s video on L1.
fn spoken(words: Vec<Word>) -> Project {
    let talk = clip(
        "talk",
        ClipType::Video,
        0,
        10 * SEC,
        Some(MediaRef::new("talk", 0, 10 * SEC)),
    );
    let mut video = MediaAsset::new("talk", "file:///talk", MediaKind::Video);
    video.duration_us = 10 * SEC;
    Project {
        media: vec![video],
        transcripts: vec![Arc::new(Transcript::new("talk", "en", words))],
        ..linked(vec![on("L1", talk)], Vec::new())
    }
}

/// "One two" from 1 s, "um" at 5 s and "three four" from 8 s.
fn talk() -> Project {
    spoken(vec![
        w("One", 1.0, 0.4),
        w("two", 1.5, 0.4),
        filler("um", 5.0, 0.5),
        w("three", 8.0, 0.4),
        w("four", 8.5, 0.4),
    ])
}

/// A sound of the media `media` from `start` to `end`.
fn sound(id: &str, media: &str, start: i64, end: i64) -> Clip {
    let source = MediaRef::new(media, 0, end - start);
    clip(id, ClipType::Audio, start, end - start, Some(source))
}

fn reversed(project: &Project) -> Project {
    let speed = Speed {
        reverse: true,
        ..Speed::default()
    };
    apply(SetSpeed::new("talk", speed), project)
}

/// Cuts only what was tapped: the words with these texts.
fn tapped(project: &Project, texts: &[&str]) -> CutChoices {
    let sources = TextCuts::sources(project);
    let mut choices = CutChoices {
        fillers: false,
        pauses: false,
        ..CutChoices::default()
    };
    for text in texts {
        let mut tokens = sources.iter().flat_map(|s| &s.tokens);
        choices = choices.toggle(tokens.find(|t| t.text == *text).unwrap());
    }
    choices
}

/// The texts of the words and fillers `project` shows that `keep` takes, in time order.
fn words_of(project: &Project, keep: impl Fn(&Token) -> bool) -> Vec<String> {
    TextCuts::sources(project)
        .into_iter()
        .flat_map(|s| s.tokens)
        .filter(|t| t.kind != TokenKind::Pause && keep(t))
        .map(|t| t.text)
        .collect()
}

#[test]
fn a_clip_on_a_locked_layer_gives_no_source() {
    let mut project = talk();
    project.layers[0].locked = true;
    assert!(TextCuts::sources(&project).is_empty());
    // It is still transcribed, and says that it is locked.
    let transcribed = TextCuts::transcribed(&project);
    assert_eq!(1, transcribed.len());
    assert!(transcribed[0].locked);

    // Another layer locked leaves the talk to cut.
    let mut project = talk();
    project
        .layers
        .push(locked(on("title", title("title", 0, SEC))));
    let sources = TextCuts::sources(&project);
    assert_eq!(1, sources.len());
    assert!(!sources[0].locked);
}

#[test]
fn a_clip_heard_from_a_locked_layer_gives_no_source() {
    // The detached sound as Detach audio leaves it, and trimmed apart to 9 s (a J or L cut).
    for end in [10 * SEC, 9 * SEC] {
        let mut project = talk();
        project
            .layers
            .push(locked(on("L2", sound("sound", "talk", 0, end))));
        project.links.push(link("g1", &["talk", "sound"]));
        assert!(TextCuts::sources(&project).is_empty(), "sound to {end}");
    }

    // The same the other way round: the sound is transcribed, and its video is locked.
    let mut project = talk();
    project.layers[0].locked = true;
    project
        .layers
        .push(on("L2", sound("sound", "talk", 0, 10 * SEC)));
    project.links.push(link("g1", &["talk", "sound"]));
    Arc::make_mut(&mut project.transcripts[0]).clip_id = "sound".into();
    assert!(TextCuts::sources(&project).is_empty());
}

#[test]
fn only_a_linked_clip_that_is_heard_with_it_locks_a_clip() {
    let cases = [
        // Captions linked to the talk, as Auto captions leaves them.
        (title("other", 0, SEC), true),
        // Another sound linked by hand.
        (sound("other", "music", 0, 10 * SEC), true),
        // The talk's media at another time.
        (sound("other", "talk", 10 * SEC, 12 * SEC), true),
        // The talk's media at the same time, linked to nothing.
        (sound("other", "talk", 0, 10 * SEC), false),
    ];
    for (other, link_it) in cases {
        let mut project = talk();
        project.layers.push(locked(on("L2", other.clone())));
        if link_it {
            project.links.push(link("g1", &["talk", "other"]));
        }
        assert_eq!(1, TextCuts::sources(&project).len(), "{other:?}");
    }
}

#[test]
fn words_cut_together_in_a_reversed_clip_go() {
    let project = reversed(&talk());
    let sources = TextCuts::sources(&project);
    let ranges = TextCuts::ranges(&sources, &tapped(&project, &["One", "two"]));
    assert_eq!(vec![8_100_000..=9_000_000], ranges);
    let cut = apply(CutTimeRanges::new(ranges), &project);
    assert_eq!(9_100_000, cut.duration_us());
    assert_eq!(vec!["four", "three", "um"], words_of(&cut, |_| true));
}

#[test]
fn the_pauses_of_a_reversed_clip_are_found() {
    let sources = TextCuts::sources(&reversed(&talk()));
    let pauses: Vec<_> = sources[0]
        .tokens
        .iter()
        .filter(|t| t.kind == TokenKind::Pause)
        .map(|t| (t.start_us, t.end_us))
        .collect();
    assert_eq!(vec![(2_000_000, 4_500_000), (5_000_000, 8_100_000)], pauses);
}

#[test]
fn a_word_cut_before_reverse_is_cut_after_it() {
    let project = talk();
    let choices = tapped(&project, &["One", "three"]);
    assert_eq!(
        vec!["three", "One"],
        words_of(&reversed(&project), |t| choices.is_cut(t))
    );
}

#[test]
fn a_pause_kept_before_reverse_is_kept_after_it() {
    let project = talk();
    let sources = TextCuts::sources(&project);
    // The pause before "um".
    let before_um = sources[0]
        .tokens
        .iter()
        .find(|t| t.kind == TokenKind::Pause && t.end_us == 5 * SEC)
        .unwrap();
    let choices = CutChoices {
        fillers: false,
        ..CutChoices::default()
    }
    .toggle(before_um);
    let sources = TextCuts::sources(&reversed(&project));
    assert_eq!(
        vec![2_000_000..=4_500_000],
        TextCuts::ranges(&sources, &choices)
    );
}

#[test]
fn a_word_cut_before_a_trim_is_cut_after_it() {
    let project = talk();
    let choices = tapped(&project, &["two"]);
    // Past "One".
    let trimmed = apply(TrimClip::new("talk", Edge::Start, 1_450_000), &project);
    assert_eq!(vec!["two"], words_of(&trimmed, |t| choices.is_cut(t)));
}

#[test]
fn the_time_saved_takes_the_gap_between_the_words_cut() {
    let project = talk();
    let sources = TextCuts::sources(&project);
    let summary = TextCuts::summary(&sources, &tapped(&project, &["One", "two"]));
    assert_eq!((2, 900_000), (summary.cuts, summary.cut_us));
}

#[test]
fn a_word_with_no_length_goes_with_the_one_before_it() {
    let project = spoken(vec![
        w("so", 1.0, 0.5),
        w("-", 1.5, 0.0),
        w("yes", 2.0, 0.5),
    ]);
    for project in [reversed(&project), project] {
        let sources = TextCuts::sources(&project);
        let ranges = TextCuts::ranges(&sources, &tapped(&project, &["so", "-"]));
        let removed: i64 = ranges.iter().map(|r| r.end() - r.start()).sum();
        assert_eq!(500_000, removed, "{ranges:?}");
    }
}

#[test]
fn all_locked_only_when_every_transcribed_clip_is() {
    let all_locked = |project: &Project| TextCuts::all_locked(&TextCuts::transcribed(project));
    let mut nothing = linked(vec![on("L1", title("title", 0, SEC))], Vec::new());
    assert!(!all_locked(&nothing));
    nothing.layers[0].locked = true;
    assert!(!all_locked(&nothing));

    let mut project = talk();
    let voice = sound("voice", "voice", 10 * SEC, 12 * SEC);
    project.layers.push(locked(on("L2", voice)));
    let words = vec![w("more", 0.5, 0.5)];
    project
        .transcripts
        .push(Arc::new(Transcript::new("voice", "en", words)));
    assert!(!all_locked(&project));
    project.layers[0].locked = true;
    assert!(all_locked(&project));
}
