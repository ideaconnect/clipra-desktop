//! Where Auto captions and Translate ask for a model that is not on this machine.
//!
//! Downloads belong to the AI models screen (spec section 18, roadmap M8-models): it fetches
//! from the official source, checks SHA-256, asks first on a metered connection and shows the
//! progress. Auto captions and Translate don't download themselves: they ask here, then go on
//! by themselves once the model is installed in the model store (they look every second).

use std::rc::Rc;

use clipra_ml::AiModel;

use crate::app::Ui;

/// Asks for `model` to be downloaded: it joins the AI models screen's download queue, which
/// fetches it from its official source, checks it, and asks first on a metered connection
/// (mobile "Download 148 MB and generate").
pub(crate) fn request_download(ui: &Rc<Ui>, model: &AiModel) {
    ui.models.borrow().manager().download(model);
}
