//! The Slint UI and view models (docs/architecture.md, section 11). Only this crate knows Slint.

use std::sync::Arc;

use clipra_gpu::SharedDevice;
use slint::wgpu_30::WGPUConfiguration;

#[allow(clippy::todo)]
mod generated {
    slint::include_modules!();
}
pub use generated::*;

pub mod app;
pub mod captions;
pub mod control;
mod cutout;
pub mod editor;
mod export_run;
pub mod export_vm;
mod file_drop;
pub mod home;
pub mod labels;
pub mod library;
pub mod licenses;
mod links;
pub mod lists;
mod masks;
pub mod models_vm;
pub mod onboarding;
pub mod openh264_vm;
pub mod panes;
pub mod reframe;
pub mod settings_vm;
pub mod spike;
pub mod support;
pub mod tr;

#[cfg(test)]
mod theme_gen;

/// Makes Slint render with the app's shared device (ADR 0001), so frames from the engine are
/// shown without a copy. Call before creating any window.
pub fn use_shared_device(gpu: &Arc<SharedDevice>) -> Result<(), slint::PlatformError> {
    slint::BackendSelector::new()
        .require_wgpu_30(WGPUConfiguration::Manual {
            instance: gpu.instance.clone(),
            adapter: gpu.adapter.clone(),
            device: gpu.device.clone(),
            queue: gpu.queue.clone(),
        })
        .select()
}
