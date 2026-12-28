//! Edit by text (mobile #48, #70, `EditByTextViewModel`, `EditByTextPanel`): the transcribed
//! sources as words, fillers and pauses; Cut filler words and Cut pauses with the threshold;
//! click a token to cut or restore it. The cuts are marked across every layer of the timeline
//! and made by Cut, rippling through every layer, as one undo step.

use std::rc::Rc;

use clipra_model::text_cuts::{CutSummary, TokenKind, TranscriptSource};
use clipra_model::{CutChoices, CutTimeRanges, Project, TextCuts};
use slint::{ComponentHandle, ModelRc, VecModel};

use crate::app::Ui;
use crate::editor::EditorVm;
use crate::tr::{fill, fill_named, tr, tr_n, trf};
use crate::{
    CaptionsState, CutBandView, TranscriptSourceView, TranscriptTokenKind, TranscriptTokenView,
};

/// 0:42.0, or 00:05.5 as a `clock`.
pub(crate) fn length(us: i64, clock: bool) -> String {
    let minutes = us / 60_000_000;
    let seconds = us / 1_000_000 % 60;
    let tenths = us / 100_000 % 10;
    if clock {
        format!("{minutes:02}:{seconds:02}.{tenths}")
    } else {
        format!("{minutes}:{seconds:02}.{tenths}")
    }
}

/// Seconds with one decimal in the interface language ("0.5", "0,5" in Polish).
pub(crate) fn seconds(us: i64) -> String {
    crate::tr::decimal(us as f64 / 1e6, 1)
}

/// What Edit by text says about the cuts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CutTexts {
    pub old_length: String,
    pub new_length: String,
    /// "7 cuts · 3.4 s shorter", or "No cuts yet".
    pub cuts: String,
    /// "4 found · um, uh, you know": how many fillers, and which.
    pub fillers: String,
    /// "3 longer than 0.5 s"
    pub pauses: String,
}

pub(crate) fn cut_texts(
    project: &Project,
    sources: &[TranscriptSource],
    choices: &CutChoices,
    summary: &CutSummary,
) -> CutTexts {
    let duration = project.duration_us();
    let cuts = if summary.cuts == 0 {
        tr("No cuts yet")
    } else {
        fill(
            &tr_n(
                "{n} cut · {} s shorter",
                "{n} cuts · {} s shorter",
                i64::from(summary.cuts),
            ),
            &[&seconds(summary.cut_us)],
        )
    };
    let mut words: Vec<String> = Vec::new();
    for token in sources.iter().flat_map(|s| &s.tokens) {
        if token.kind != TokenKind::Filler {
            continue;
        }
        let word = token
            .text
            .to_lowercase()
            .trim_matches(|c: char| !c.is_alphabetic() && c != ' ')
            .to_owned();
        if !words.contains(&word) {
            words.push(word);
        }
    }
    words.truncate(3);
    let found = trf("{} found", &[&summary.fillers]);
    let fillers = if words.is_empty() {
        found
    } else {
        format!("{found} · {}", words.join(", "))
    };
    let pauses = fill_named(
        &tr("{count} longer than {seconds} s"),
        &[
            ("count", summary.long_pauses.to_string()),
            ("seconds", seconds(choices.threshold_us)),
        ],
    );
    CutTexts {
        old_length: length(duration, false),
        new_length: length(duration - summary.cut_us, false),
        cuts,
        fillers,
        pauses,
    }
}

impl EditorVm {
    /// Fills Edit by text, and the marks on the timeline.
    pub(super) fn refresh_edit_by_text(&mut self, ui: &Rc<Ui>) {
        let state = ui.window.global::<CaptionsState>();
        if !state.get_edit_by_text() {
            state.set_bands(ModelRc::default());
            return;
        }
        let project = self.project();
        let choices = self.captions.choices.clone();
        let sources = TextCuts::sources(&project);
        let summary = TextCuts::summary(&sources, &choices);
        let ranges = TextCuts::ranges(&sources, &choices);
        let playhead = self.playhead();
        state.set_has_transcript(!sources.is_empty());
        state.set_speech_locked(TextCuts::all_locked(&TextCuts::transcribed(&project)));
        let mut spoken = None;
        let views: Vec<TranscriptSourceView> = sources
            .iter()
            .map(|source| {
                let clip = &source.clip;
                let name = clip
                    .source
                    .as_ref()
                    .and_then(|s| project.asset(&s.media_id))
                    .map(|a| a.display_name.clone())
                    .unwrap_or_default();
                let layer = project.layer_index_of(
                    &project
                        .find_clip(&clip.id)
                        .map(|(l, _)| l.id.clone())
                        .unwrap_or_default(),
                ) + 1;
                let title = [name, format!("L{layer}")]
                    .into_iter()
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join(" · ");
                let tokens: Vec<TranscriptTokenView> = source
                    .tokens
                    .iter()
                    .map(|token| {
                        let on = token.kind != TokenKind::Pause
                            && (token.start_us..token.end_us).contains(&playhead);
                        if on && spoken.is_none() {
                            spoken = Some(token.id.clone());
                        }
                        TranscriptTokenView {
                            text: match token.kind {
                                TokenKind::Pause => {
                                    trf("pause {} s", &[&seconds(token.duration_us())])
                                }
                                _ => token.text.clone(),
                            }
                            .into(),
                            kind: match token.kind {
                                TokenKind::Word => TranscriptTokenKind::Word,
                                TokenKind::Filler => TranscriptTokenKind::Filler,
                                TokenKind::Pause => TranscriptTokenKind::Pause,
                            },
                            cut: choices.is_cut(token),
                            spoken: on,
                        }
                    })
                    .collect();
                TranscriptSourceView {
                    time: length(clip.start_us, true).into(),
                    title: title.into(),
                    tokens: ModelRc::new(VecModel::from(tokens)),
                }
            })
            .collect();
        self.captions.spoken = spoken;
        state.set_sources(ModelRc::new(VecModel::from(views)));
        let texts = cut_texts(&project, &sources, &choices, &summary);
        state.set_cut_fillers(choices.fillers);
        state.set_cut_pauses(choices.pauses);
        state.set_fillers_count(summary.fillers);
        state.set_pauses_count(summary.long_pauses);
        state.set_fillers_note(texts.fillers.into());
        state.set_pauses_note(texts.pauses.into());
        state.set_threshold(choices.threshold_us as f32 / 1e6);
        state.set_threshold_text(trf("{} s", &[&seconds(choices.threshold_us)]).into());
        state.set_old_length(texts.old_length.into());
        state.set_new_length(texts.new_length.into());
        state.set_has_cuts(summary.cuts > 0);
        state.set_cuts_text(texts.cuts.into());
        let pps = ui
            .window
            .global::<crate::EditorState>()
            .get_pixels_per_second();
        let bands: Vec<CutBandView> = ranges
            .iter()
            .map(|r| CutBandView {
                x: *r.start() as f32 / 1e6 * pps,
                width: (r.end() - r.start()) as f32 / 1e6 * pps,
            })
            .collect();
        state.set_bands(ModelRc::new(VecModel::from(bands)));
    }

    /// Marks the word being spoken as the playhead moves.
    pub(super) fn follow_words(&mut self, ui: &Rc<Ui>) {
        let project = self.project();
        let playhead = self.playhead();
        let spoken = TextCuts::sources(&project)
            .iter()
            .flat_map(|s| &s.tokens)
            .find(|t| t.kind != TokenKind::Pause && (t.start_us..t.end_us).contains(&playhead))
            .map(|t| t.id.clone());
        if spoken != self.captions.spoken {
            self.refresh_edit_by_text(ui);
        }
    }

    pub(super) fn open_edit_by_text(&mut self, ui: &Rc<Ui>) {
        ui.window
            .global::<crate::EditorState>()
            .set_tool(crate::EditorTool::Captions);
        ui.window.global::<CaptionsState>().set_edit_by_text(true);
        self.refresh_edit_by_text(ui);
    }

    pub(super) fn close_edit_by_text(&mut self, ui: &Rc<Ui>) {
        ui.window.global::<CaptionsState>().set_edit_by_text(false);
        self.refresh_edit_by_text(ui);
        self.refresh_transcript(ui);
    }

    fn choose(&mut self, ui: &Rc<Ui>, change: impl FnOnce(&CutChoices) -> CutChoices) {
        self.captions.choices = change(&self.captions.choices);
        self.refresh_edit_by_text(ui);
    }

    pub(super) fn set_cut_fillers(&mut self, ui: &Rc<Ui>, on: bool) {
        self.choose(ui, |c| CutChoices {
            fillers: on,
            ..c.clone()
        });
    }

    pub(super) fn set_cut_pauses(&mut self, ui: &Rc<Ui>, on: bool) {
        self.choose(ui, |c| CutChoices {
            pauses: on,
            ..c.clone()
        });
    }

    /// The pause threshold, in tenths of a second from 0.3 to 2 s.
    pub(super) fn set_threshold(&mut self, ui: &Rc<Ui>, seconds: f32) {
        let us = ((seconds * 10.0).round() as i64 * 100_000)
            .clamp(CutChoices::MIN_THRESHOLD_US, CutChoices::MAX_THRESHOLD_US);
        if us != self.captions.choices.threshold_us {
            self.choose(ui, |c| CutChoices {
                threshold_us: us,
                ..c.clone()
            });
        }
    }

    /// Cuts or restores token `index` of source `source`.
    pub(super) fn token_clicked(&mut self, ui: &Rc<Ui>, source: i32, index: i32) {
        let project = self.project();
        let sources = TextCuts::sources(&project);
        let token = usize::try_from(source)
            .ok()
            .and_then(|s| sources.get(s))
            .and_then(|s| usize::try_from(index).ok().and_then(|i| s.tokens.get(i)));
        if let Some(token) = token {
            let token = token.clone();
            self.choose(ui, |c| c.toggle(&token));
        }
    }

    /// Restores every cut: nothing is cut until something is clicked or switched on.
    pub(super) fn restore_all(&mut self, ui: &Rc<Ui>) {
        self.choose(ui, |c| CutChoices {
            fillers: false,
            pauses: false,
            threshold_us: c.threshold_us,
            ..CutChoices::default()
        });
    }

    /// Makes the cuts, rippling through every layer, as one undo step; then back to the
    /// captions.
    pub(super) fn make_cuts(&mut self, ui: &Rc<Ui>) {
        let project = self.project();
        let ranges = TextCuts::ranges(&TextCuts::sources(&project), &self.captions.choices);
        if ranges.is_empty() {
            return;
        }
        if self.edit(ui, CutTimeRanges::new(ranges)) {
            self.captions.choices = CutChoices {
                fillers: false,
                pauses: false,
                threshold_us: self.captions.choices.threshold_us,
                ..CutChoices::default()
            };
            self.close_edit_by_text(ui);
        }
    }
}

/// Ported from the mobile `EditByTextScreenTest`: the design's speech, its cuts and what they
/// come to.
#[cfg(test)]
mod tests {
    use clipra_model::{
        Clip, ClipType, Layer, MediaAsset, MediaKind, MediaRef, Transcript, Word, WordKind,
    };

    use super::*;
    use std::sync::Arc;

    fn w(text: &str, at: f64, d: f64, filler: bool) -> Word {
        Word::with(
            text,
            (at * 1e6).round() as i64,
            ((at + d) * 1e6).round() as i64,
            1.0,
            if filler {
                WordKind::Filler
            } else {
                WordKind::Word
            },
        )
    }

    fn project() -> Project {
        let mut project = Project::new("lisbon", "Lisbon weekend");
        let mut video = MediaAsset::new("v", "file:///1", MediaKind::Video);
        video.display_name = "sunset.mp4".into();
        video.has_audio = true;
        let mut voice = MediaAsset::new("a", "file:///2", MediaKind::Audio);
        voice.display_name = "voiceover.m4a".into();
        voice.has_audio = true;
        project.media = vec![video, voice];
        let mut sunset = Clip::new("sunset", ClipType::Video, 0, 42_000_000);
        sunset.source = Some(MediaRef::new("v", 0, 42_000_000));
        let mut talk = Clip::new("voice", ClipType::Audio, 12_000_000, 10_000_000);
        talk.source = Some(MediaRef::new("a", 12_000_000, 22_000_000));
        project.layers = vec![
            Layer {
                clips: vec![Arc::new(sunset)],
                ..Layer::new("L1")
            },
            Layer {
                clips: vec![Arc::new(talk)],
                ..Layer::new("L2")
            },
        ];
        project.transcripts = vec![
            Arc::new(Transcript::new(
                "sunset",
                "en",
                vec![
                    w("um", 5.5, 0.4, true),
                    w("We", 6.0, 0.4, false),
                    w("finally", 6.4, 0.5, false),
                    w("made", 6.9, 0.4, false),
                    w("it", 7.3, 0.3, false),
                    w("to", 7.6, 0.3, false),
                    w("Lisbon.", 7.9, 0.9, false),
                    w("The", 9.4, 0.3, false),
                    w("light", 9.7, 0.4, false),
                    w("here", 10.1, 0.3, false),
                    w("is,", 10.4, 0.2, false),
                    w("uh,", 10.6, 0.3, true),
                    w("unreal.", 10.9, 0.7, false),
                ],
            )),
            Arc::new(Transcript::new(
                "voice",
                "en",
                vec![
                    w("Tomorrow", 12.1, 0.5, false),
                    w("we’re", 12.6, 0.3, false),
                    w("taking", 12.9, 0.4, false),
                    w("the", 13.3, 0.2, false),
                    w("tram", 13.5, 0.4, false),
                    w("up", 13.9, 0.3, false),
                    w("to", 14.2, 0.2, false),
                    w("Alfama,", 14.4, 0.6, false),
                    w("and", 15.6, 0.2, false),
                    w("then", 15.8, 0.4, false),
                    w("um", 16.2, 0.4, true),
                    w("the", 16.6, 0.2, false),
                    w("train", 16.8, 0.4, false),
                    w("out", 17.2, 0.3, false),
                    w("to", 17.5, 0.2, false),
                    w("Sintra,", 17.7, 0.5, false),
                    w("if", 18.9, 0.2, false),
                    w("the", 19.1, 0.2, false),
                    w("weather", 19.3, 0.5, false),
                    w("holds,", 19.8, 0.6, false),
                    w("you know.", 20.6, 0.4, true),
                ],
            )),
        ];
        project
    }

    fn texts(project: &Project, choices: &CutChoices) -> CutTexts {
        let sources = TextCuts::sources(project);
        let summary = TextCuts::summary(&sources, choices);
        cut_texts(project, &sources, choices, &summary)
    }

    #[test]
    fn edit_by_text_as_designed() {
        let project = project();
        let choices = CutChoices::default();
        let shown = texts(&project, &choices);
        assert_eq!("0:42.0", shown.old_length);
        assert_eq!("0:38.6", shown.new_length);
        assert_eq!("7 cuts · 3.4 s shorter", shown.cuts);
        assert_eq!("4 found · um, uh, you know", shown.fillers);
        assert_eq!("3 longer than 0.5 s", shown.pauses);
        let fillers_kept = CutChoices {
            fillers: false,
            ..choices.clone()
        };
        assert_eq!(
            "3 cuts · 1.9 s shorter",
            texts(&project, &fillers_kept).cuts
        );
        let nothing = CutChoices {
            pauses: false,
            ..fillers_kept
        };
        assert_eq!("No cuts yet", texts(&project, &nothing).cuts);
    }

    #[test]
    fn lengths_and_clocks() {
        assert_eq!("0:42.0", length(42_000_000, false));
        assert_eq!("00:05.5", length(5_500_000, true));
        assert_eq!("1:02.3", length(62_300_000, false));
        assert_eq!("0.5", seconds(500_000));
    }
}
