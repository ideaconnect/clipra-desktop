//! Reversed clips (#22) in the editor: their sound played back to front, and their picture laid
//! out back to front for the preview (#229), made in the background as the project changes and
//! once a cleaned voice they play is ready (mobile `EditorViewModel`: `reversedVideos.requestAll`
//! and `reversedSounds.requestAll`). Until a copy is made the preview reads the media back to
//! front; the editor shows nothing of the work, as on mobile.

use std::rc::Rc;

use clipra_engine::reversed::ReversedSounds;

use super::EditorVm;
use crate::app::Ui;

impl EditorVm {
    /// Queues the reversed sounds and pictures the project's reversed clips don't have yet. A
    /// picture is made from the proxy where the video gets one, so it waits for that.
    pub(super) fn request_reversed(&self, ui: &Rc<Ui>) {
        let project = self.project();
        let making = &self.proxies_making;
        self.reversed
            .request_all(&project, &self.resolver, &|asset| {
                making.contains(&asset.id)
            });
        ReversedSounds::request_all(&ui.ctx.jobs, &project, &ui.ctx.cache);
    }
}
