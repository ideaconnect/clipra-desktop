//! The export settings a project remembers (#58). Mobile saves them with the project when Export
//! to Gallery is tapped (`ExportViewModel.handOver`); desktop stores them through this command, so
//! they are autosaved like every other change.

use crate::edit::edit_command::{EditCommand, EditRejected};
use crate::export::ExportSettings;
use crate::project::Project;

/// Remembers `settings` as the project's export settings, for its next export. Locked layers
/// don't matter: no clip changes.
#[derive(Clone, Debug, PartialEq)]
pub struct SetExportSettings {
    pub settings: ExportSettings,
}

impl SetExportSettings {
    pub fn new(settings: ExportSettings) -> Self {
        Self { settings }
    }
}

impl EditCommand for SetExportSettings {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        Ok(Project {
            export_settings: Some(self.settings.clone()),
            ..project.clone()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit::EditHistory;
    use crate::export::{CaptionMode, ExportExtra, VideoCodec};
    use crate::format::{FrameRate, Resolution};
    use crate::project::Layer;

    fn settings() -> ExportSettings {
        ExportSettings {
            resolution: Resolution::Hd,
            frame_rate: FrameRate::Fps60,
            codec: VideoCodec::Hevc,
            captions: CaptionMode::Srt,
            extras: [ExportExtra::Cover].into(),
            cover_us: 7_120_000,
            ..ExportSettings::default()
        }
    }

    #[test]
    fn the_project_remembers_its_export_settings() {
        let project = Project::new("p", "Lisbon weekend");
        assert_eq!(project.export_settings, None);
        let edited = SetExportSettings::new(settings()).apply(&project).unwrap();
        assert_eq!(edited.export_settings, Some(settings()));
        assert_eq!(edited.layers, project.layers);
    }

    #[test]
    fn locked_layers_do_not_matter() {
        let mut layer = Layer::new("l1");
        layer.locked = true;
        let project = Project {
            layers: vec![layer],
            ..Project::new("p", "Lisbon weekend")
        };
        let edited = SetExportSettings::new(settings()).apply(&project).unwrap();
        assert_eq!(edited.export_settings, Some(settings()));
    }

    #[test]
    fn the_same_settings_again_add_no_undo_step() {
        let mut history = EditHistory::new(Project::new("p", "Lisbon weekend"));
        history.apply(SetExportSettings::new(settings())).unwrap();
        assert!(history.can_undo());
        history.undo();
        assert!(!history.can_undo());
        history.redo();
        history.apply(SetExportSettings::new(settings())).unwrap();
        history.undo();
        assert_eq!(history.project().export_settings, None);
    }
}
