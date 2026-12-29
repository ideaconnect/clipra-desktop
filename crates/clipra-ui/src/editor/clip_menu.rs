//! The clip menu (spec section 3, "Clip tools (also on the clip's right-click menu)", and 3.1):
//! a right click on a clip, or the Menu key or Shift+F10 on it, lists the clip tools its kind
//! takes in the spec's order, then Cut, Copy and Paste, then Delete (#7). Each entry calls what
//! the tool calls where else it is: the timeline toolbar, the inspector's tabs, the Effects
//! panel, the Mask, Cutout and Stabilize panels, Replace (#6). The one-clip entries act on the
//! clip that was right-clicked; Cut, Copy, Paste and Delete on the selection that holds it (#45),
//! and Speed, Audio, Layer and Color open the inspector on it, whose changes go to that selection
//! (#261).

use std::rc::Rc;

use clipra_model::{Clip, ClipType, Project};
use slint::ComponentHandle;

use super::EditorVm;
use super::inspector::tabs_for;
use super::replace::replaceable;
use crate::app::Ui;
use crate::cutout::takes_cutout;
use crate::{ClipMenu, EditorState, EditorTool, InspectorState, InspectorTab, TimelineTool};

/// The clip tools on `clip`'s menu, in the spec's order: those that do something for its kind,
/// by the rules the tools follow where they open (the inspector's tabs, the panels, the
/// commands). Split, Linked and Duplicate take every clip.
pub(super) fn clip_tools(project: &Project, clip: &Clip) -> Vec<ClipMenu> {
    let tabs = tabs_for(project, clip);
    let speed = tabs.contains(&InspectorTab::Speed);
    // Opacity, blend and crop are in the Clip tab. Text and text cards have the Text inspector
    // in the inspector's place (`refresh_library`), without them.
    let clip_tab = tabs.contains(&InspectorTab::Clip)
        && !matches!(clip.r#type, ClipType::Text | ClipType::TextCard);
    // The Stabilize panel and `FreezeFrame` take videos only; `ExtractAudio` a video with a sound
    // to take.
    let video = clip.r#type == ClipType::Video;
    let tools = [
        (ClipMenu::Split, true),
        (ClipMenu::Speed, speed),
        (ClipMenu::Audio, tabs.contains(&InspectorTab::Audio)),
        (ClipMenu::Filters, clip.takes_filters()),
        (ClipMenu::Mask, clip.takes_filters()),
        (ClipMenu::Layer, clip_tab),
        (ClipMenu::Color, tabs.contains(&InspectorTab::Color)),
        (ClipMenu::Cutout, takes_cutout(clip)),
        (ClipMenu::Stabilize, video),
        (ClipMenu::Linked, true),
        (ClipMenu::Duplicate, true),
        (ClipMenu::Crop, clip_tab),
        (ClipMenu::Freeze, video),
        // The Speed tab's switch.
        (ClipMenu::Reverse, speed),
        (ClipMenu::DetachAudio, project.can_detach_audio(clip)),
        (ClipMenu::Replace, replaceable(clip)),
    ];
    tools
        .into_iter()
        .filter_map(|(tool, takes)| takes.then_some(tool))
        .collect()
}

/// Whether an entry of the clip menu, picked on clip `clicked`, leaves the selection as it is
/// (#45). Cut, Copy, Paste and Delete work on the whole selection, so a selection that holds
/// the clip stays, and so do Speed, Audio, Layer and Color, which open the inspector, whose
/// changes go to every selected clip that has them (#261; `opens_inspector`). The other entries
/// work on one clip, the first selected: they select the clip that was right-clicked alone, so
/// that they act on it and the timeline and the inspector show the clip they act on. Without the
/// clip in the selection, every entry selects it alone, as a click does. Mobile keeps one
/// selected clip; only desktop selects several (Ctrl or Shift with a click, a rectangle dragged
/// over the lanes, Ctrl+A, an agent's `select_clips`).
fn menu_keeps_selection(selection: &[String], clicked: &str, action: ClipMenu) -> bool {
    match action {
        ClipMenu::Cut
        | ClipMenu::Copy
        | ClipMenu::Paste
        | ClipMenu::Delete
        | ClipMenu::Speed
        | ClipMenu::Audio
        | ClipMenu::Layer
        | ClipMenu::Color => selection.iter().any(|id| id == clicked),
        ClipMenu::Split
        | ClipMenu::Filters
        | ClipMenu::Mask
        | ClipMenu::Cutout
        | ClipMenu::Stabilize
        | ClipMenu::Linked
        | ClipMenu::Duplicate
        | ClipMenu::Crop
        | ClipMenu::Freeze
        | ClipMenu::Reverse
        | ClipMenu::DetachAudio
        | ClipMenu::Replace => matches!(selection, [only] if only == clicked),
    }
}

/// The entries that open one of the inspector's tabs on the clip (#261): kept in the selection,
/// it goes first, so the inspector shows it.
fn opens_inspector(action: ClipMenu) -> bool {
    matches!(
        action,
        ClipMenu::Speed | ClipMenu::Audio | ClipMenu::Layer | ClipMenu::Color
    )
}

impl EditorVm {
    /// An entry of a clip's menu: on that clip, or on the selection that holds it
    /// (`menu_keeps_selection`).
    pub(super) fn clip_menu(&mut self, ui: &Rc<Ui>, index: i32, action: ClipMenu) {
        let Some(id) = self.clip_at(index) else {
            return;
        };
        if !menu_keeps_selection(&self.selection, &id, action) {
            self.select(ui, id);
        } else if opens_inspector(action) && self.selection.first() != Some(&id) {
            self.selection.retain(|s| *s != id);
            self.selection.insert(0, id);
            self.refresh(ui);
        }
        match action {
            ClipMenu::Split => self.tool(ui, TimelineTool::Split),
            ClipMenu::Speed => self.tool(ui, TimelineTool::Speed),
            ClipMenu::Audio => self.open_tab(ui, InspectorTab::Audio),
            ClipMenu::Filters => self.show_tool(ui, EditorTool::Effects),
            ClipMenu::Mask => self.open_masks(ui, -1),
            // Mobile opens the Layer board on Blend; here they are in the Clip tab.
            ClipMenu::Layer => {
                self.open_tab(ui, InspectorTab::Clip);
                ui.window.global::<InspectorState>().set_focus_opacity(true);
            }
            ClipMenu::Color => self.open_tab(ui, InspectorTab::Color),
            ClipMenu::Cutout => self.open_cutout(ui),
            ClipMenu::Stabilize => self.tool(ui, TimelineTool::Stabilize),
            ClipMenu::Linked => self.tool(ui, TimelineTool::Linked),
            ClipMenu::Duplicate => self.tool(ui, TimelineTool::Duplicate),
            ClipMenu::Crop => {
                self.open_tab(ui, InspectorTab::Clip);
                self.start_cropping(ui);
            }
            ClipMenu::Freeze => self.tool(ui, TimelineTool::Freeze),
            ClipMenu::Reverse => self.toggle_reverse(ui),
            ClipMenu::DetachAudio => self.tool(ui, TimelineTool::DetachAudio),
            ClipMenu::Replace => self.replace_media(ui),
            ClipMenu::Cut => self.copy(true, ui),
            ClipMenu::Copy => self.copy(false, ui),
            ClipMenu::Paste => self.paste(ui),
            ClipMenu::Delete => self.tool(ui, TimelineTool::Delete),
        }
    }

    /// Shows the inspector on `tab` (the toolbar's Speed, the clip menu's Speed, Audio, Layer,
    /// Color and Crop). What takes the inspector's place gives way: the Mask, Cutout and
    /// Stabilize panels close, and Effects, Transitions and Captions hand the library column
    /// back to the media library.
    pub(super) fn open_tab(&mut self, ui: &Rc<Ui>, tab: InspectorTab) {
        self.close_masks(ui);
        self.close_cutout(ui);
        self.close_stabilize(ui);
        let state = ui.window.global::<EditorState>();
        if matches!(
            state.get_tool(),
            EditorTool::Effects | EditorTool::Transitions | EditorTool::Captions
        ) {
            state.set_tool(EditorTool::Media);
            self.refresh(ui);
        }
        self.show_tab(ui, tab);
    }
}

#[cfg(test)]
mod tests {
    use clipra_model::{MediaAsset, MediaKind, MediaRef};

    use super::*;

    const ONE_CLIP_ENTRIES: [ClipMenu; 12] = [
        ClipMenu::Split,
        ClipMenu::Filters,
        ClipMenu::Mask,
        ClipMenu::Cutout,
        ClipMenu::Stabilize,
        ClipMenu::Linked,
        ClipMenu::Duplicate,
        ClipMenu::Crop,
        ClipMenu::Freeze,
        ClipMenu::Reverse,
        ClipMenu::DetachAudio,
        ClipMenu::Replace,
    ];
    const SELECTION_ENTRIES: [ClipMenu; 8] = [
        ClipMenu::Cut,
        ClipMenu::Copy,
        ClipMenu::Paste,
        ClipMenu::Delete,
        ClipMenu::Speed,
        ClipMenu::Audio,
        ClipMenu::Layer,
        ClipMenu::Color,
    ];

    fn ids(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|id| id.to_string()).collect()
    }

    /// After Ctrl+A, Split, Replace and the other one-clip entries picked on a clip further
    /// along act on that clip, not on the first selected one (#45).
    #[test]
    fn one_clip_entries_select_the_right_clicked_clip_alone() {
        let (all, a, c) = (ids(&["a", "b", "c"]), ids(&["a"]), ids(&["c"]));
        for action in ONE_CLIP_ENTRIES {
            assert!(!menu_keeps_selection(&all, "c", action), "{action:?}");
            assert!(!menu_keeps_selection(&all, "a", action), "{action:?}");
            assert!(!menu_keeps_selection(&a, "c", action), "{action:?}");
            // Already the only one selected: nothing to change.
            assert!(menu_keeps_selection(&c, "c", action), "{action:?}");
        }
    }

    /// Cut, Copy, Paste and Delete act on the selection (#45); Speed, Audio, Layer and Color
    /// open the inspector, whose changes go to the whole selection (#261).
    #[test]
    fn the_selection_entries_keep_the_selection_that_holds_the_clip() {
        let (all, ab, c) = (ids(&["a", "b", "c"]), ids(&["a", "b"]), ids(&["c"]));
        for action in SELECTION_ENTRIES {
            assert!(menu_keeps_selection(&all, "c", action), "{action:?}");
            assert!(menu_keeps_selection(&c, "c", action), "{action:?}");
            // A clip outside the selection is selected alone, as a click does.
            assert!(!menu_keeps_selection(&ab, "c", action), "{action:?}");
            assert!(!menu_keeps_selection(&[], "c", action), "{action:?}");
        }
    }

    /// A project with one media file of each kind: a video with sound, a silent one, a photo,
    /// music and a recorded voiceover.
    fn project() -> Project {
        let asset = |id: &str, kind, has_audio, recorded| MediaAsset {
            has_audio,
            recorded,
            ..MediaAsset::new(id, format!("file:///media/{id}"), kind)
        };
        let mut project = Project::new("p", "Menu");
        project.media = vec![
            asset("sound", MediaKind::Video, true, false),
            asset("silent", MediaKind::Video, false, false),
            asset("photo", MediaKind::Photo, false, false),
            asset("music", MediaKind::Audio, true, false),
            asset("voice", MediaKind::Audio, true, true),
        ];
        project
    }

    fn clip(r#type: ClipType, media: Option<&str>) -> Clip {
        Clip {
            source: media.map(|id| MediaRef::new(id, 0, 10_000_000)),
            ..Clip::new("c", r#type, 0, 10_000_000)
        }
    }

    fn tools(r#type: ClipType, media: Option<&str>) -> Vec<ClipMenu> {
        clip_tools(&project(), &clip(r#type, media))
    }

    use ClipMenu::*;

    /// A video takes every clip tool of the spec, in its order; without a sound track it has no
    /// Audio tab, so no Audio (#7).
    #[test]
    fn a_video_takes_every_clip_tool() {
        assert_eq!(
            tools(ClipType::Video, Some("sound")),
            [
                Split,
                Speed,
                Audio,
                Filters,
                Mask,
                Layer,
                Color,
                Cutout,
                Stabilize,
                Linked,
                Duplicate,
                Crop,
                Freeze,
                Reverse,
                DetachAudio,
                Replace
            ]
        );
        let silent = tools(ClipType::Video, Some("silent"));
        assert!(!silent.contains(&Audio), "{silent:?}");
        // No Audio tab, and no sound to detach.
        assert_eq!(
            silent.len(),
            tools(ClipType::Video, Some("sound")).len() - 2
        );
    }

    /// Detach audio needs a sound to take (#349): none in a video without a sound track, one at
    /// volume 0, as after Detach audio, or a frozen frame. The last two keep Audio and Freeze.
    #[test]
    fn detach_audio_needs_a_sound_to_take() {
        let silent = tools(ClipType::Video, Some("silent"));
        assert!(!silent.contains(&DetachAudio), "{silent:?}");

        let mut quiet = clip(ClipType::Video, Some("sound"));
        quiet.audio.volume = 0.0;
        let mut frozen = clip(ClipType::Video, Some("sound"));
        frozen.speed.rate = 0.0;
        for clip in [quiet, frozen] {
            let tools = clip_tools(&project(), &clip);
            assert!(!tools.contains(&DetachAudio), "{tools:?}");
            assert!(tools.contains(&Audio), "{tools:?}");
            assert!(tools.contains(&Freeze), "{tools:?}");
        }
    }

    /// A still has no speed, sound or motion: no Speed, Audio, Stabilize, Freeze, Reverse or
    /// Detach audio.
    #[test]
    fn a_photo_takes_the_picture_tools() {
        assert_eq!(
            tools(ClipType::Photo, Some("photo")),
            [
                Split, Filters, Mask, Layer, Color, Cutout, Linked, Duplicate, Crop, Replace
            ]
        );
    }

    /// Music and a voiceover have no picture: no Filters, Mask, Layer, Color, Cutout, Crop,
    /// Stabilize or Freeze; their speed, sound and file can change.
    #[test]
    fn a_sound_takes_the_sound_tools() {
        let sound = [Split, Speed, Audio, Linked, Duplicate, Reverse, Replace];
        assert_eq!(tools(ClipType::Audio, Some("music")), sound);
        assert_eq!(tools(ClipType::Audio, Some("voice")), sound);
    }

    /// Text and text cards have the Text inspector, with no blend, opacity or crop, and no
    /// media.
    #[test]
    fn text_takes_split_linked_and_duplicate() {
        for r#type in [ClipType::Text, ClipType::TextCard] {
            assert_eq!(tools(r#type, None), [Split, Linked, Duplicate], "{type:?}");
        }
    }

    /// A caption's Clip tab has opacity, blend and crop; it takes no filters.
    #[test]
    fn a_caption_takes_layer_and_crop() {
        assert_eq!(
            tools(ClipType::Caption, None),
            [Split, Layer, Linked, Duplicate, Crop]
        );
    }

    /// An adjustment clip grades and filters the layers below it, with no media of its own.
    #[test]
    fn an_adjustment_clip_takes_the_grade_and_filters() {
        assert_eq!(
            tools(ClipType::Adjustment, None),
            [Split, Filters, Mask, Layer, Color, Linked, Duplicate, Crop]
        );
    }
}
