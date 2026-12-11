//! Follow face (#52) in the effect stack, and Auto-reframe (#53), the screen the editor's format
//! pill opens. Both find faces with the app's one [`FaceTracks`]; Auto-reframe's Subject finds
//! people with person cutout's masks ([`Cutouts`]).

mod follow_face;
mod screen;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use clipra_engine::face_tracks::FaceTracks;
use clipra_engine::reframer::Reframer;
use clipra_ml::onnx::ModelOptions;
use clipra_ml::vision::DEFAULT_DEVICE;

use crate::app::Ui;

pub use screen::{back_to_editor, key, open_later};

pub(crate) use follow_face::{FollowStatus, follow_note, follow_status};

struct Services {
    faces: Arc<FaceTracks>,
    reframer: Arc<Reframer>,
}

thread_local! {
    static SERVICES: RefCell<Option<Services>> = const { RefCell::new(None) };
}

fn services<T>(ui: &Rc<Ui>, f: impl FnOnce(&Services) -> T) -> T {
    SERVICES.with(|s| {
        let mut s = s.borrow_mut();
        let services = s.get_or_insert_with(|| {
            let options = ModelOptions::new(DEFAULT_DEVICE);
            let cache = ui.ctx.cache.clone();
            let faces = Arc::new(FaceTracks::new(cache.clone(), options));
            // The same person masks as the Cutout panel, so one media is never segmented twice.
            let cutouts = crate::cutout::cutouts(ui);
            let reframer = Arc::new(Reframer::new(cache, faces.clone(), cutouts, options));
            Services { faces, reframer }
        });
        f(services)
    })
}

/// The app's face tracker (shared with the agents' tools, #97).
pub(crate) fn faces(ui: &Rc<Ui>) -> Arc<FaceTracks> {
    services(ui, |s| s.faces.clone())
}

/// The app's reframer (shared with the agents' tools, #97).
pub(crate) fn reframer(ui: &Rc<Ui>) -> Arc<Reframer> {
    services(ui, |s| s.reframer.clone())
}

/// Connects Follow face, the mask controls and the Reframe screen.
pub fn bind(ui: &Rc<Ui>) {
    follow_face::bind(ui);
    screen::bind(ui);
}
