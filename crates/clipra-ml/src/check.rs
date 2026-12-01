//! `clipra --check-ai`: whether the AI features that run on ONNX Runtime work on this machine,
//! without a window or a GPU. It loads the runtime as the app does and runs each model built
//! into the app once on a blank picture on the CPU (their default device, ADR 0005), and
//! DeepFilterNet 3 when it is downloaded. `cargo xtask package` runs it in every staged package
//! and the Flatpak build in `/app`, so a package whose ONNX Runtime is missing or broken is
//! never made.

use crate::ModelStore;
use crate::deep_filter_net::OnnxDeepFilterModel;
use crate::onnx::{Device, ModelOptions, OnnxError, OnnxRuntime};
use crate::vision::{FaceDetector, Picture, Range, SelfieSegmenter};

/// The report, one line per part; the first says which library was loaded:
/// `ONNX Runtime: <file> (<build info>)`. An error when the runtime or a model fails.
pub fn check_ai(models: &ModelStore) -> Result<Vec<String>, OnnxError> {
    let runtime = OnnxRuntime::get()?;
    let mut report = vec![format!(
        "ONNX Runtime: {} ({})",
        runtime.library().display(),
        runtime.build_info()
    )];
    let options = ModelOptions::new(Device::Cpu);

    let side = SelfieSegmenter::SIZE;
    let mut segmenter = SelfieSegmenter::new(options)?;
    let mut mask = vec![0.0; side * side];
    segmenter.segment(&vec![128; side * side * 4], &mut mask)?;
    report.push(format!(
        "selfie segmenter (Cutout, Reframe's Subject mode): runs on the {}",
        segmenter.device().name()
    ));

    for (range, used) in [
        (Range::Short, "Follow face"),
        (Range::Full, "Reframe's Face mode"),
    ] {
        let mut detector = FaceDetector::new(range, options)?;
        let rgba = vec![128; 320 * 240 * 4];
        detector.detect(&Picture::new(320, 240, &rgba))?;
        let name = match range {
            Range::Short => "BlazeFace short range",
            Range::Full => "BlazeFace full range",
        };
        report.push(format!(
            "{name} ({used}): runs on the {}",
            detector.device().name()
        ));
    }

    report.push(match OnnxDeepFilterModel::installed(models, options) {
        Some(model) => format!(
            "DeepFilterNet 3 (AI voice cleanup): opens on the {}",
            model?.device().name()
        ),
        None => "DeepFilterNet 3 (AI voice cleanup): not downloaded".to_string(),
    });
    Ok(report)
}
