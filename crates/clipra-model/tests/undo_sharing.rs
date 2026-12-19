//! The projects before and after an undo step share what the command left as it was (#256):
//! the same clip, transcript and link group objects, not equal copies of them. A command that
//! copies them anyway still gives the right project, so only these tests notice.

mod common;

use std::collections::HashMap;
use std::sync::Arc;

use clipra_model::{
    EditCaptionWord, EditCommand, EditHistory, Project, SetLayerMuted, SetTransform, Transform,
};

use common::{VIDEO, interview};

/// The project after `command`, applied through the undo history of `before`.
fn after(before: &Arc<Project>, command: impl EditCommand) -> Arc<Project> {
    let mut history = EditHistory::new(Project::clone(before));
    history.apply(command).expect("the edit is allowed")
}

/// The ids of the clips of `after` that are not the same objects as in `before`, in layer order.
fn copied_clips(before: &Project, after: &Project) -> Vec<String> {
    let old: HashMap<&str, &Arc<_>> = before
        .layers
        .iter()
        .flat_map(|l| l.clips.iter().map(|c| (c.id.as_str(), c)))
        .collect();
    after
        .layers
        .iter()
        .flat_map(|l| &l.clips)
        .filter(|c| old.get(c.id.as_str()).is_none_or(|o| !Arc::ptr_eq(o, c)))
        .map(|c| c.id.clone())
        .collect()
}

fn same_objects<T>(before: &[Arc<T>], after: &[Arc<T>]) -> bool {
    before.len() == after.len() && before.iter().zip(after).all(|(b, a)| Arc::ptr_eq(b, a))
}

#[test]
fn a_layer_flag_shares_every_clip_transcript_and_link_group() {
    let before = Arc::new(interview());
    let muted = after(&before, SetLayerMuted::new("L1", true));
    assert!(muted.layers[0].muted);
    assert_eq!(Vec::<String>::new(), copied_clips(&before, &muted));
    assert!(same_objects(&before.transcripts, &muted.transcripts));
    assert!(same_objects(&before.links, &muted.links));
}

#[test]
fn a_caption_word_shares_every_other_clip() {
    let before = Arc::new(interview());
    let caption = before.layers[1].clips[750].id.clone();
    let retyped = after(&before, EditCaptionWord::new(caption.clone(), 2, "fixed"));
    let (_, clip) = retyped.find_clip(&caption).expect("the caption");
    assert_eq!("fixed", clip.caption.as_ref().unwrap().words[2].text);
    assert_eq!(vec![caption], copied_clips(&before, &retyped));
    assert!(same_objects(&before.transcripts, &retyped.transcripts));
    assert!(same_objects(&before.links, &retyped.links));
}

#[test]
fn a_one_clip_edit_shares_the_captions_and_the_transcript() {
    let before = Arc::new(interview());
    let zoomed = Transform {
        scale: 1.5,
        ..Transform::default()
    };
    let moved = after(&before, SetTransform::new(VIDEO, zoomed));
    let (_, video) = moved.find_clip(VIDEO).expect("the video");
    assert_eq!(1.5, video.transform.value.scale);
    assert_eq!(vec![VIDEO.to_string()], copied_clips(&before, &moved));
    assert!(same_objects(&before.transcripts, &moved.transcripts));
    assert!(same_objects(&before.links, &moved.links));
}
