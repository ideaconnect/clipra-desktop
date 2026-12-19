//! Which clips Auto captions listens to (mobile #44, #181; the CaptionsSetup board and the
//! tablet's Transcribe tab): the main clips, the voiceover or every layer, and the captions that
//! generating again replaces. The editor and AI agents (`clipra --mcp`) pick the same clips.

use std::collections::HashSet;
use std::sync::Arc;

use crate::clip::{Clip, ClipType};
use crate::project::Project;

/// Which clips Auto captions listens to (CaptionsSetup board).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ListenTo {
    #[default]
    MainClips,
    Voiceover,
    AllTracks,
}

/// The clips `listen_to` picks in `project`: the video clips with sound on the lowest layer that
/// has any (Main clips), sound clips (Voiceover), or every clip with sound (All layers). Muted
/// layers are left out.
pub fn sources(project: &Project, listen_to: ListenTo) -> Vec<&Clip> {
    let has_sound = |clip: &Clip| {
        clip.source
            .as_ref()
            .and_then(|s| project.asset(&s.media_id))
            .is_some_and(|a| a.has_audio)
    };
    let video = |clip: &Clip| clip.r#type == ClipType::Video && has_sound(clip);
    let sound = |clip: &Clip| clip.r#type == ClipType::Audio && has_sound(clip);
    let layers = project.layers.iter().filter(|l| !l.muted);
    match listen_to {
        ListenTo::MainClips => layers
            .into_iter()
            .find(|l| l.clips.iter().any(|c| video(c)))
            .map(|l| {
                l.clips
                    .iter()
                    .map(Arc::as_ref)
                    .filter(|c| video(c))
                    .collect()
            })
            .unwrap_or_default(),
        ListenTo::Voiceover => layers
            .flat_map(|l| l.clips.iter().map(Arc::as_ref))
            .filter(|c| sound(c))
            .collect(),
        ListenTo::AllTracks => layers
            .flat_map(|l| l.clips.iter().map(Arc::as_ref))
            .filter(|c| video(c) || sound(c))
            .collect(),
    }
}

/// The clips in `project` that captions were made from.
fn captioned(project: &Project) -> Vec<&Clip> {
    let ids: HashSet<String> = project
        .original_captions()
        .iter()
        .flat_map(|c| project.linked_partners(&c.id))
        .collect();
    project
        .layers
        .iter()
        .flat_map(|l| l.clips.iter().map(Arc::as_ref))
        .filter(|c| ids.contains(&c.id) && matches!(c.r#type, ClipType::Video | ClipType::Audio))
        .collect()
}

/// The clips that will be transcribed; `again` hears the clips with captions too, whatever
/// `listen_to` says (mobile #181, the tablet's Transcribe tab).
pub fn heard(project: &Project, listen_to: ListenTo, again: bool) -> Vec<&Clip> {
    let mut clips = sources(project, listen_to);
    if again {
        for clip in captioned(project) {
            if !clips.iter().any(|c| c.id == clip.id) {
                clips.push(clip);
            }
        }
    }
    clips
}

/// The captions there are from `clips`, which generating replaces (mobile #181).
pub fn replacing(project: &Project, clips: &[&Clip]) -> usize {
    let ids: HashSet<&str> = clips.iter().map(|c| c.id.as_str()).collect();
    project
        .original_captions()
        .iter()
        .filter(|caption| {
            project
                .linked_partners(&caption.id)
                .iter()
                .any(|id| ids.contains(id.as_str()))
        })
        .count()
}

/// Whether a locked layer holds a caption that generating again over `clips` would replace
/// (#414): the lock refuses the edit before Whisper's result is thrown away.
pub fn replacing_locked(project: &Project, clips: &[&Clip]) -> bool {
    let ids: Vec<String> = clips.iter().map(|c| c.id.clone()).collect();
    let made_from = project.captions_made_from(&ids);
    project
        .layers
        .iter()
        .any(|l| l.locked && l.clips.iter().any(|c| made_from.contains(&c.id)))
}

#[cfg(test)]
mod tests {
    use crate::{CaptionSpec, Layer, LinkGroup, MediaAsset, MediaKind, MediaRef, Word};

    use super::*;

    fn clip(id: &str, media: &str, r#type: ClipType) -> Clip {
        let mut clip = Clip::new(id, r#type, 0, 5_000_000);
        clip.source = Some(MediaRef::new(media, 0, 5_000_000));
        clip
    }

    fn asset(id: &str, kind: MediaKind, has_audio: bool) -> MediaAsset {
        let mut asset = MediaAsset::new(id, format!("file:///{id}"), kind);
        asset.has_audio = has_audio;
        asset
    }

    /// The mobile `CaptionsSetupScreenTest` project.
    fn project() -> Project {
        let mut project = Project::new("lisbon", "Lisbon weekend");
        project.media = vec![
            asset("talk", MediaKind::Video, true),
            asset("view", MediaKind::Video, false),
            asset("voice", MediaKind::Audio, true),
        ];
        project.layers = vec![
            Layer {
                clips: vec![
                    Arc::new(clip("a", "talk", ClipType::Video)),
                    Arc::new(clip("b", "view", ClipType::Video)),
                ],
                ..Layer::new("L1")
            },
            Layer {
                clips: vec![Arc::new(clip("c", "talk", ClipType::Video))],
                ..Layer::new("L2")
            },
            Layer {
                clips: vec![Arc::new(clip("d", "voice", ClipType::Audio))],
                ..Layer::new("L3")
            },
        ];
        project
    }

    fn ids(clips: &[&Clip]) -> Vec<String> {
        clips.iter().map(|c| c.id.clone()).collect()
    }

    #[test]
    fn sources_follow_listen_to() {
        let project = project();
        assert_eq!(vec!["a"], ids(&sources(&project, ListenTo::MainClips)));
        assert_eq!(vec!["d"], ids(&sources(&project, ListenTo::Voiceover)));
        assert_eq!(
            vec!["a", "c", "d"],
            ids(&sources(&project, ListenTo::AllTracks))
        );
        let mut muted = project.clone();
        muted.layers[0].muted = true;
        assert_eq!(vec!["c"], ids(&sources(&muted, ListenTo::MainClips)));
    }

    /// With captions made before from the clips listened to, generating replaces them.
    #[test]
    fn generating_again_replaces_the_captions() {
        let mut captioned = project();
        let caption = Clip {
            caption: Some(CaptionSpec::new(vec![Word::new("Hello", 0, 500_000)])),
            ..Clip::new("cap", ClipType::Caption, 0, 2_000_000)
        };
        captioned.layers.push(Layer {
            clips: vec![Arc::new(caption)],
            ..Layer::new("L4")
        });
        captioned.links = vec![Arc::new(LinkGroup {
            id: "g".into(),
            clip_ids: vec!["a".into(), "cap".into()],
        })];
        let main = sources(&captioned, ListenTo::MainClips);
        assert_eq!(1, replacing(&captioned, &main));
        // Listening to the voiceover leaves that caption be.
        let voice = sources(&captioned, ListenTo::Voiceover);
        assert_eq!(0, replacing(&captioned, &voice));
        // The Transcribe tab hears the captioned clip again too.
        assert_eq!(
            vec!["d", "a"],
            ids(&heard(&captioned, ListenTo::Voiceover, true))
        );
    }

    /// `replacing_locked` follows only the captions Generate would replace (#414): a lock on
    /// another clip's captions, or on the source's own layer, does not block it.
    #[test]
    fn replacing_locked_follows_only_the_captions_generate_would_replace() {
        fn captioned(id: &str) -> Clip {
            Clip {
                caption: Some(CaptionSpec::new(Vec::new())),
                ..Clip::new(id, ClipType::Caption, 0, 1_000_000)
            }
        }

        // R1: the clip's own captions on a locked layer.
        let mut r1 = project();
        r1.layers.push(Layer {
            clips: vec![Arc::new(captioned("cap-a"))],
            locked: true,
            ..Layer::new("L4")
        });
        r1.links = vec![Arc::new(LinkGroup {
            id: "g1".into(),
            clip_ids: vec!["a".into(), "cap-a".into()],
        })];
        assert!(replacing_locked(&r1, &sources(&r1, ListenTo::MainClips)));

        // R4: another clip's captions on their own locked layer; Main clips listens to "a".
        let mut r4 = project();
        r4.layers.push(Layer {
            clips: vec![Arc::new(captioned("cap-c"))],
            locked: true,
            ..Layer::new("L4")
        });
        r4.links = vec![Arc::new(LinkGroup {
            id: "g2".into(),
            clip_ids: vec!["c".into(), "cap-c".into()],
        })];
        assert!(!replacing_locked(&r4, &sources(&r4, ListenTo::MainClips)));

        // R5: the source's own layer locked, with no caption linked to it yet.
        let mut r5 = project();
        r5.layers[0].locked = true;
        assert!(!replacing_locked(&r5, &sources(&r5, ListenTo::MainClips)));

        // R8: a detached sound's locked captions, linked to the sound alone, not to its video.
        let mut r8 = Project::new("p2", "p2");
        r8.media = vec![
            asset("talk2", MediaKind::Video, true),
            asset("voice2", MediaKind::Audio, true),
        ];
        r8.layers = vec![
            Layer {
                clips: vec![Arc::new(clip("v", "talk2", ClipType::Video))],
                ..Layer::new("L1")
            },
            Layer {
                clips: vec![Arc::new(clip("snd", "voice2", ClipType::Audio))],
                ..Layer::new("L3")
            },
            Layer {
                clips: vec![Arc::new(captioned("cap-snd"))],
                locked: true,
                ..Layer::new("L4")
            },
        ];
        r8.links = vec![
            Arc::new(LinkGroup {
                id: "g-video-sound".into(),
                clip_ids: vec!["v".into(), "snd".into()],
            }),
            Arc::new(LinkGroup {
                id: "g-sound-caption".into(),
                clip_ids: vec!["snd".into(), "cap-snd".into()],
            }),
        ];
        // Main clips listens to the video, which doesn't reach the caption in one hop.
        assert!(!replacing_locked(&r8, &sources(&r8, ListenTo::MainClips)));
        // Voiceover listens to the sound itself, which does.
        assert!(replacing_locked(&r8, &sources(&r8, ListenTo::Voiceover)));
    }
}
