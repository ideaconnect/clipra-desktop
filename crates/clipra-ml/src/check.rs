//! `clipra --check-ai`: whether the AI features work on this machine, without a window or a
//! GPU. It loads ONNX Runtime as the app does and runs each model built into the app once on a
//! blank picture on the CPU (their default device, ADR 0005), and DeepFilterNet 3 when it is
//! downloaded. It says whether whisper.cpp (Auto captions) and Marian (caption translation) are
//! built in, runs them on the CPU when one of their models is downloaded, and names the GPUs
//! whisper.cpp's Vulkan backend finds. `cargo xtask package` runs it in every staged package and
//! the Flatpak build in `/app`, so a package whose ONNX Runtime is missing or broken, or that
//! lacks whisper.cpp or Marian, is never made.

use crate::ModelStore;
use crate::catalog::ModelCatalog;
use crate::deep_filter_net::OnnxDeepFilterModel;
use crate::onnx::{Device, ModelOptions, OnnxError, OnnxRuntime};
use crate::translate::{CaptionTranslator, Marian, TranslateError};
use crate::vision::{FaceDetector, Picture, Range, SelfieSegmenter};
use crate::whisper::{self, LoadOptions, TranscribeOptions, Whisper, WhisperError};

/// What the line of whisper.cpp or Marian says when the build has none.
const NOT_BUILT_IN: &str = "not part of this build";

/// The part that failed, with its error.
#[derive(Debug, thiserror::Error)]
pub enum CheckError {
    #[error(transparent)]
    Onnx(#[from] OnnxError),
    #[error(transparent)]
    Whisper(#[from] WhisperError),
    #[error(transparent)]
    Translate(#[from] TranslateError),
}

/// The report, one line per part; the first says which library was loaded:
/// `ONNX Runtime: <file> (<build info>)`. An error when the runtime or a model fails.
pub fn check_ai(models: &ModelStore) -> Result<Vec<String>, CheckError> {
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

    report.push(check_whisper(models)?);
    report.push(check_marian(models)?);
    Ok(report)
}

/// `whisper.cpp <version> (...): ...`: whether whisper.cpp is built in, the smallest
/// downloaded Whisper model transcribing a second of silence on the CPU, and the GPUs its
/// Vulkan backend finds.
fn check_whisper(models: &ModelStore) -> Result<String, WhisperError> {
    const USED: &str = "(Auto captions, Edit by text)";
    if !Whisper::is_available() {
        return Ok(format!("whisper.cpp {USED}: {NOT_BUILT_IN}"));
    }
    let name = format!("whisper.cpp {} {USED}", Whisper::version());
    let gpus = vulkan_gpus();
    let downloaded = ModelCatalog::get().whisper().into_iter().find_map(|model| {
        let file = model.download.as_ref()?;
        Some((model, models.file(model, file.installed_name())?))
    });
    let Some((model, path)) = downloaded else {
        return Ok(format!("{name}: built in, no model downloaded; {gpus}"));
    };
    let cpu = LoadOptions {
        use_gpu: false,
        ..LoadOptions::default()
    };
    let silence = vec![0.0; whisper::SAMPLE_RATE as usize];
    Whisper::load(&path, &cpu)?.transcribe(
        &silence,
        &TranscribeOptions::language("en"),
        &mut |_| {},
    )?;
    Ok(format!(
        "{name}: Whisper {} runs on the CPU; {gpus}",
        model.name
    ))
}

/// `Vulkan GPUs: <descriptions>`, or `none`.
fn vulkan_gpus() -> String {
    let gpus = whisper::gpu_devices();
    if gpus.is_empty() {
        "Vulkan GPUs: none".to_owned()
    } else {
        format!("Vulkan GPUs: {}", gpus.join(", "))
    }
}

/// `Marian (...): ...`: whether Marian is built in, and the first downloaded translation
/// direction translating a line (Marian runs on the CPU only, ADR 0005).
fn check_marian(models: &ModelStore) -> Result<String, TranslateError> {
    const NAME: &str = "Marian (caption translation)";
    if !Marian::is_available() {
        return Ok(format!("{NAME}: {NOT_BUILT_IN}"));
    }
    let downloaded = ModelCatalog::get()
        .translations()
        .into_iter()
        .find(|model| models.is_installed(model));
    let Some((from, to)) = downloaded.and_then(|model| model.name.split_once('-')) else {
        return Ok(format!("{NAME}: built in, no model downloaded"));
    };
    let line = "Good morning.".to_owned();
    let translated =
        CaptionTranslator::new(models)
            .translate(std::slice::from_ref(&line), from, to, &|| false)?;
    Ok(format!(
        "{NAME}: {from}-{to} runs on the CPU (\"{line}\" -> \"{}\")",
        translated.join(" ")
    ))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    /// Without models, the lines say whether whisper.cpp and Marian are built in: the packaging
    /// checks read them.
    #[test]
    fn says_whether_whisper_and_marian_are_built_in() {
        let none = ModelStore::new(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("no-models"));
        let whisper = check_whisper(&none).unwrap();
        let marian = check_marian(&none).unwrap();
        if Whisper::is_available() {
            assert_eq!(
                whisper,
                format!(
                    "whisper.cpp {} (Auto captions, Edit by text): built in, no model downloaded; {}",
                    Whisper::version(),
                    vulkan_gpus()
                )
            );
            assert!(!Whisper::version().is_empty());
        } else {
            assert_eq!(
                whisper,
                "whisper.cpp (Auto captions, Edit by text): not part of this build"
            );
        }
        if Marian::is_available() {
            assert_eq!(
                marian,
                "Marian (caption translation): built in, no model downloaded"
            );
        } else {
            assert_eq!(
                marian,
                "Marian (caption translation): not part of this build"
            );
        }
    }

    /// With the models of the dev cache (`$CLIPRA_DEV_CACHE`, default `~/.cache/clipra-dev`,
    /// then `models/`), Whisper and Marian run; skipped without them.
    #[test]
    fn runs_the_downloaded_models() {
        let Some(store) = crate::onnx::dev_caches()
            .into_iter()
            .map(|cache| ModelStore::new(cache.join("models")))
            .find(|store| store.root().is_dir())
        else {
            eprintln!("Skipped: no dev cache with models");
            return;
        };
        let catalog = ModelCatalog::get();
        if Whisper::is_available() && catalog.whisper().iter().any(|m| store.is_installed(m)) {
            let line = check_whisper(&store).unwrap();
            assert!(line.contains(" runs on the CPU; Vulkan GPUs: "), "{line}");
        } else {
            eprintln!("Skipped Whisper: no model in {}", store.root().display());
        }
        if Marian::is_available() && catalog.translations().iter().any(|m| store.is_installed(m)) {
            let line = check_marian(&store).unwrap();
            assert!(
                line.contains(" runs on the CPU (\"Good morning.\" -> \""),
                "{line}"
            );
            assert!(!line.ends_with("-> \"\")"), "{line}");
        } else {
            eprintln!("Skipped Marian: no model in {}", store.root().display());
        }
    }
}
