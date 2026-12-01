//! `cargo xtask models [--check]`: converts the pinned MediaPipe `.tflite` models to the ONNX
//! files in `assets/models/` (ADR 0005), and writes their provenance
//! (`assets/models/provenance.json` and `PROVENANCE.md`). With `--check` it converts into the
//! developer cache instead and fails unless the output is the committed file byte for byte and
//! still matches LiteRT within the tolerance (CI runs this).
//!
//! The models are downloaded from Google's model storage, pinned and checked with SHA-256 (the
//! mobile `ml/vision/build.gradle.kts` list) into the developer cache (`mediapipe/`), never
//! committed. The converter is `xtask/models/convert.py` on tf2onnx, in a Python 3.12
//! environment made by `uv` from `xtask/models/requirements.txt` (every package pinned with its
//! hashes), kept in the developer cache. It checks each converted model against LiteRT running
//! the original on MediaPipe's test portrait, a grey and a noise picture.
//!
//! Needs `uv` (it fetches Python 3.12 when the system has none) and `curl`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{Value, json};

use crate::fetch::{Pinned, dev_cache, fetch, has, run, sha256};

const OPSET: u32 = 17;
/// The largest difference allowed between LiteRT and ONNX Runtime, on any output.
const TOLERANCE: f64 = 1e-3;

struct Model {
    tflite: &'static str,
    onnx: &'static str,
    source: Pinned,
    purpose: &'static str,
}

/// The models mobile bundles, as its `ml/vision/build.gradle.kts` pins them.
const MODELS: [Model; 3] = [
    Model {
        tflite: "selfie_segmenter.tflite",
        onnx: "selfie_segmenter.onnx",
        source: Pinned {
            url: "https://storage.googleapis.com/mediapipe-models/image_segmenter/selfie_segmenter/float16/1/selfie_segmenter.tflite",
            sha256: "191ac9529ae506ee0beefa6b2c945a172dab9d07d1e802a290a4e4038226658b",
        },
        purpose: "Cutout (#50)",
    },
    Model {
        tflite: "blaze_face_short_range.tflite",
        onnx: "blaze_face_short_range.onnx",
        source: Pinned {
            url: "https://storage.googleapis.com/mediapipe-models/face_detector/blaze_face_short_range/float16/1/blaze_face_short_range.tflite",
            sha256: "b4578f35940bf5a1a655214a1cce5cab13eba73c1297cd78e1a04c2380b0152f",
        },
        purpose: "Follow face (#52)",
    },
    Model {
        tflite: "face_detection_full_range_sparse.tflite",
        onnx: "face_detection_full_range_sparse.onnx",
        // The file and generation MediaPipe's own build pins (third_party/external_files.bzl).
        source: Pinned {
            url: "https://storage.googleapis.com/mediapipe-assets/modules/face_detection/face_detection_full_range_sparse.tflite?generation=1782183500697062",
            sha256: "671dd2f9ed11a78436fc21cc42357a803dfc6f73e9fb86541be942d5716c2dce",
        },
        purpose: "Reframe, Face mode (#182)",
    },
];

/// MediaPipe's test portrait (public domain), the check picture.
const PORTRAIT: Pinned = Pinned {
    url: "https://storage.googleapis.com/mediapipe-assets/portrait.jpg",
    sha256: "a6f11efaa834706db23f275b6115058fa87fc7f14362681e6abe14e82749de3e",
};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..")
}

pub fn main(args: &[String]) {
    let check = match args {
        [] => false,
        [flag] if flag == "--check" => true,
        _ => panic!("cargo xtask models [--check]"),
    };
    assert!(
        has("uv"),
        "`uv` is needed to make the converter's Python environment"
    );
    let cache = dev_cache();
    let downloads = cache.join("mediapipe");
    let portrait = fetch(&PORTRAIT, &downloads.join("portrait.jpg"));
    let python = environment(&cache);
    let work = cache.join("models-work");
    fs::create_dir_all(&work).expect("create the work folder");
    let assets = root().join("assets/models");
    let committed = read_provenance(&assets);
    let mut entries = Vec::new();
    let mut failures = Vec::new();
    for model in &MODELS {
        let tflite = fetch(&model.source, &downloads.join(model.tflite));
        let out = if check {
            work.join(model.onnx)
        } else {
            assets.join(model.onnx)
        };
        let report = convert(&python, &tflite, &out, &portrait, &work);
        let made = sha256(&out);
        let worst = report["max_abs_diff"]
            .as_object()
            .expect("max_abs_diff")
            .values()
            .filter_map(Value::as_f64)
            .fold(0.0, f64::max);
        println!(
            "{}: {made}, largest difference from LiteRT {worst:.2e}",
            model.onnx
        );
        if worst > TOLERANCE {
            failures.push(format!(
                "{} differs from LiteRT by {worst:.2e} (tolerance {TOLERANCE:.0e})",
                model.onnx
            ));
        }
        if check {
            let expected = committed
                .as_ref()
                .and_then(|p| {
                    p["models"].as_array()?.iter().find_map(|m| {
                        (m["onnx"] == model.onnx).then(|| m["sha256"].as_str().map(str::to_owned))
                    })
                })
                .flatten();
            let on_disk = assets.join(model.onnx);
            let committed_file = on_disk.is_file().then(|| sha256(&on_disk));
            if expected.as_deref() != Some(made.as_str())
                || committed_file.as_deref() != Some(&made)
            {
                failures.push(format!(
                    "{} converts to {made}; the provenance says {expected:?} and the committed \
                     file is {committed_file:?}",
                    model.onnx
                ));
            }
        }
        entries.push(json!({
            "onnx": model.onnx,
            "sha256": made,
            "bytes": fs::metadata(&out).expect("the output").len(),
            "use": model.purpose,
            "license": "Apache-2.0",
            "source": {
                "url": model.source.url,
                "sha256": model.source.sha256,
                "bytes": fs::metadata(&tflite).expect("the source").len(),
            },
            "input": report["input"],
            "outputs": report["outputs"],
            "max_abs_diff": report["max_abs_diff"],
        }));
    }
    if !failures.is_empty() {
        panic!(
            "the converted models do not match:\n{}",
            failures.join("\n")
        );
    }
    if check {
        println!("the committed models are reproducible");
        return;
    }
    let requirements = root().join("xtask/models/requirements.txt");
    let provenance = json!({
        "converter": {
            "command": format!(
                "cargo xtask models (python -I xtask/models/convert.py <model.tflite> \
                 <model.onnx> {OPSET} <portrait.jpg> <work folder>)"
            ),
            "python": "3.12",
            "requirements": "xtask/models/requirements.txt",
            "requirements_sha256": sha256(&requirements),
            "tf2onnx": "1.17.0",
            "tensorflow-cpu": "2.21.0",
            "onnx": "1.23.2",
            "onnx_opset": OPSET,
            "checked_with": "ai-edge-litert 2.4.1 (the .tflite) and onnxruntime 1.31.0 CPU (the .onnx)",
        },
        "check_picture": { "url": PORTRAIT.url, "sha256": PORTRAIT.sha256 },
        "tolerance": TOLERANCE,
        "models": entries,
    });
    let text = serde_json::to_string_pretty(&provenance).expect("JSON") + "\n";
    fs::write(assets.join("provenance.json"), text).expect("write provenance.json");
    fs::write(assets.join("PROVENANCE.md"), markdown(&provenance)).expect("write PROVENANCE.md");
    println!("wrote {}", assets.display());
}

fn read_provenance(assets: &Path) -> Option<Value> {
    let text = fs::read_to_string(assets.join("provenance.json")).ok()?;
    serde_json::from_str(&text).ok()
}

/// The converter's Python, in a pinned environment made once per requirements file.
fn environment(cache: &Path) -> PathBuf {
    let requirements = root().join("xtask/models/requirements.txt");
    let tag = &sha256(&requirements)[..16];
    let venv = cache.join(format!("models-venv-{tag}"));
    let python = |venv: &Path| {
        [venv.join("bin/python"), venv.join("Scripts/python.exe")]
            .into_iter()
            .find(|p| p.is_file())
    };
    let ready = venv.join(".installed");
    if let (Some(python), true) = (python(&venv), ready.is_file()) {
        return python;
    }
    let _ = fs::remove_dir_all(&venv);
    run(Command::new("uv")
        .args(["venv", "--python", "3.12"])
        .arg(&venv)
        .env("UV_PYTHON_DOWNLOADS", "automatic"));
    run(Command::new("uv")
        .args(["pip", "install", "--require-hashes", "-r"])
        .arg(&requirements)
        .env("VIRTUAL_ENV", &venv));
    fs::write(&ready, tag).expect("mark the environment ready");
    python(&venv).expect("the environment's Python")
}

/// Converts one model; the converter's check report.
fn convert(python: &Path, tflite: &Path, out: &Path, portrait: &Path, work: &Path) -> Value {
    let script = root().join("xtask/models/convert.py");
    let output = Command::new(python)
        // Isolated: no user site packages, no PYTHON* variables, not the current folder.
        .arg("-I")
        .arg(&script)
        .arg(tflite)
        .arg(out)
        .arg(OPSET.to_string())
        .arg(portrait)
        .arg(work)
        .env("TF_CPP_MIN_LOG_LEVEL", "3")
        .env("CUDA_VISIBLE_DEVICES", "")
        .output()
        .unwrap_or_else(|e| panic!("could not run {}: {e}", script.display()));
    let stdout = String::from_utf8_lossy(&output.stdout);
    if !output.status.success() {
        panic!(
            "converting {} failed:\n{stdout}\n{}",
            tflite.display(),
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let line = stdout
        .lines()
        .find_map(|l| l.strip_prefix("CLIPRA-CHECK "))
        .expect("the converter's check line");
    serde_json::from_str(line).expect("the check report")
}

fn markdown(provenance: &Value) -> String {
    let converter = &provenance["converter"];
    let mut text = String::from(
        "# Converted models\n\n\
         The MediaPipe models Clipra bundles (ADR 0005), converted from their official `.tflite` \
         files to ONNX. Generated by `cargo xtask models` with `provenance.json`; CI runs \
         `cargo xtask models --check`, which converts them again and fails unless the output is \
         these files byte for byte. The `.tflite` files are downloaded from their official \
         source and never committed.\n\n",
    );
    text += &format!(
        "Converter: tf2onnx {} with TensorFlow (CPU) {} and onnx {}, ONNX opset {}, on Python {} \
         from `{}` (SHA-256 `{}`). Command: `{}`.\n\n\
         Check: {}; the largest difference of any output on MediaPipe's test portrait \
         ({}, SHA-256 `{}`), a grey and a noise picture must stay under {}.\n\n",
        converter["tf2onnx"].as_str().unwrap_or(""),
        converter["tensorflow-cpu"].as_str().unwrap_or(""),
        converter["onnx"].as_str().unwrap_or(""),
        converter["onnx_opset"],
        converter["python"].as_str().unwrap_or(""),
        converter["requirements"].as_str().unwrap_or(""),
        converter["requirements_sha256"].as_str().unwrap_or(""),
        converter["command"].as_str().unwrap_or(""),
        converter["checked_with"].as_str().unwrap_or(""),
        provenance["check_picture"]["url"].as_str().unwrap_or(""),
        provenance["check_picture"]["sha256"].as_str().unwrap_or(""),
        provenance["tolerance"],
    );
    text += "| File | Use | Source | Source SHA-256 | Output SHA-256 | Largest difference | License |\n\
             |---|---|---|---|---|---|---|\n";
    for model in provenance["models"].as_array().into_iter().flatten() {
        let worst = model["max_abs_diff"]
            .as_object()
            .map(|o| {
                o.iter()
                    .map(|(name, v)| format!("{name} {:.1e}", v.as_f64().unwrap_or(0.0)))
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .unwrap_or_default();
        text += &format!(
            "| `{}` ({} bytes) | {} | {} ({} bytes) | `{}` | `{}` | {} | {} |\n",
            model["onnx"].as_str().unwrap_or(""),
            model["bytes"],
            model["use"].as_str().unwrap_or(""),
            model["source"]["url"].as_str().unwrap_or(""),
            model["source"]["bytes"],
            model["source"]["sha256"].as_str().unwrap_or(""),
            model["sha256"].as_str().unwrap_or(""),
            worst,
            model["license"].as_str().unwrap_or(""),
        );
    }
    text += "\nWhat the converter does besides tf2onnx's own conversion: MediaPipe's custom op \
             `Convolution2DTransposeBias` (the selfie segmenter's last layer) becomes a \
             transposed convolution and an add; the full-range model's sparse weights are \
             densified by LiteRT and its `DENSIFY` ops removed before conversion; reshapes that \
             keep their shape are dropped and tensor and node names are numbered by their place \
             in the graph, so the output is reproducible.\n";
    text
}
