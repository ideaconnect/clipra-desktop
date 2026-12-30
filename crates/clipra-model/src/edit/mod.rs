//! Edit commands and the undo history, ported from the mobile `edit/` package: one submodule per
//! Kotlin file.
//!
//! A command ([`EditCommand`]) takes a project and returns the edited one, or [`EditRejected`]
//! when the edit isn't allowed; [`EditHistory`] applies commands and keeps every project before
//! and after for undo and redo. Commands that make new clips, layers or link groups take their
//! ids from a [`NewId`]: random in the editor, predictable in tests. Where the mobile commands
//! `require` something of their caller (a known filter or transition, a text clip for
//! [`AddText`]), these panic, as those throw.

mod add_adjustment;
mod apply_text_template;
mod caption_commands;
mod caption_translation;
mod clip_commands;
mod color_commands;
mod copy_paste;
mod cut_time_ranges;
mod edit_command;
mod edit_history;
mod effect_commands;
mod follow_face;
mod keyframe_commands;
mod layer_commands;
mod link_commands;
mod links;
mod mosaic_commands;
mod relink_media;
mod rename_project;
mod set_cutout;
mod set_export_settings;
mod set_stabilize;
mod snapping;
mod text_commands;
mod transition_commands;

pub use add_adjustment::AddAdjustment;
pub use apply_text_template::ApplyTextTemplate;
pub use caption_commands::{
    CaptionsIfTheyFit, CreateCaptions, EditCaptionWord, ImportCaptions, MergeCaptions,
    ReplaceInCaptions, SetCaptionLook, SplitCaption,
};
pub use caption_translation::{CaptionSentences, ShowCaptionLanguage, TranslateCaptions};
pub use clip_commands::{
    ApplyVoiceCleanupToAll, DeleteClip, DeleteClips, DuplicateClip, Edge, ExtractAudio,
    FreezeFrame, MIN_CLIP_US, ReplaceMedia, SetAnimation, SetAudio, SetBlend, SetSpeed, SetSpeeds,
    SetTranscripts, SetTransform, SplitClip, SplitClips, TrimClip, random_id,
};
pub use color_commands::{PasteColor, SetColor};
pub use copy_paste::{CopiedClips, PasteClips};
pub use cut_time_ranges::CutTimeRanges;
pub use edit_command::{AllOf, EditCommand, EditRejected, LayerTarget, NewId, Reason};
pub use edit_history::EditHistory;
pub use effect_commands::{
    AddEffect, ApplyFilterToAll, MoveEffect, PasteEffects, RemoveEffect, SetEffectEnabled,
    SetEffectParam, SetEffectStrength, SetFilter, SetMask,
};
pub use follow_face::{FollowFace, FollowFaceIfItFits};
pub use keyframe_commands::{KeyframeTarget, MoveKeyframe, SetKeyframeEasing, ToggleKeyframe};
pub use layer_commands::{
    AddClip, AddLayer, AddSound, DeleteLayer, MoveClip, MoveClips, MoveLayer, SetLayerHidden,
    SetLayerLocked, SetLayerMuted,
};
pub use link_commands::{LinkClips, UnlinkClip};
pub use mosaic_commands::{AddToMosaic, SetCell, SetLayout};
pub use relink_media::RelinkMedia;
pub use rename_project::RenameProject;
pub use set_cutout::SetCutout;
pub use set_export_settings::SetExportSettings;
pub use set_stabilize::SetStabilize;
pub use snapping::Snapping;
pub use text_commands::{AddText, SetText};
pub use transition_commands::{ApplyTransitionToAll, SetTransition};
