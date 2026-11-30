//! Where Auto captions and Translate ask for a model that is not on this machine.
//!
//! Downloads belong to the AI models screen (spec section 18, roadmap M8-models): it fetches
//! from the official source, checks SHA-256, asks first on a metered connection and shows the
//! progress. Auto captions and Translate don't download themselves: they ask here, then go on
//! by themselves once the model is installed in the model store (they look every second).

use std::rc::Rc;

use clipra_ml::AiModel;

use crate::app::Ui;

/// Asks for `model` to be downloaded.
///
/// HOOK (M8-models): open the AI models screen at `model` (or start its download through the
/// screen's download manager) once that screen is part of the app. Until then this only logs.
pub(crate) fn request_download(_ui: &Rc<Ui>, model: &AiModel) {
    log::info!(
        "{} is not on this machine: get it on the AI models screen (not built yet)",
        model.id
    );
}
