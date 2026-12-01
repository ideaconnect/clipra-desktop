//! ONNX Runtime (ADR 0005) through `ort`: DeepFilterNet 3 and the converted MediaPipe models,
//! on the GPU through the WebGPU execution provider (Dawn on Vulkan) or on the CPU. Asking for
//! the GPU falls back to the CPU when the GPU path is not available; each model's default is
//! the device ADR 0005 measured faster.
//!
//! The runtime is a shared library loaded when it is first needed, never linked at build time,
//! so the workspace builds without it. `cargo xtask onnxruntime` builds it from its pinned
//! source with the WebGPU provider and without telemetry. It is looked for, in order:
//!
//! 1. the file `CLIPRA_ONNXRUNTIME` names;
//! 2. next to the executable, then in `../lib` from it (the release packages' private `lib/`,
//!    ADR 0006, and the Flatpak's `/app/lib`) and in `../lib/clipra`;
//! 3. in the developer cache where `cargo xtask onnxruntime` installs it:
//!    `$CLIPRA_DEV_CACHE`, else `clipra-dev` in the user's cache folder, then
//!    `onnxruntime/<version>/lib` (or `bin` on Windows).
//!
//! In each folder by its soname first (`libonnxruntime.so.1`, the file the packages and the
//! Flatpak ship), then by its development name (`libonnxruntime.so`).
//!
//! `CLIPRA_NO_ONNX=1` turns it off: [`OnnxRuntime::get`] says it is not available, and the
//! tests that need it skip. `CLIPRA_ONNX_VERBOSE=1` prints ONNX Runtime's own log of every
//! session on stderr, with the execution provider each node runs on.

use std::env;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use ort::session::Session;
use ort::session::builder::GraphOptimizationLevel;
use ort::value::TensorRef;
use thiserror::Error;

/// The ONNX Runtime release Clipra is built and tested with (`cargo xtask onnxruntime`); `ort`
/// refuses a library older than 1.31 when it loads it.
pub const VERSION: &str = "1.31.0";

/// Where a model runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Device {
    /// The GPU, through ONNX Runtime's WebGPU execution provider. Operators it does not have run
    /// on the CPU within the same session.
    Gpu,
    /// ONNX Runtime's CPU execution provider.
    Cpu,
}

impl Device {
    pub fn name(self) -> &'static str {
        match self {
            Device::Gpu => "GPU",
            Device::Cpu => "CPU",
        }
    }
}

/// Why a model could not be loaded or run.
#[derive(Debug, Error)]
pub enum OnnxError {
    /// The runtime library is missing, turned off or could not be loaded.
    #[error("ONNX Runtime is not available: {0}")]
    Unavailable(String),
    /// The runtime refused the model or failed to run it.
    #[error("ONNX Runtime: {0}")]
    Runtime(String),
    /// The model does not have the inputs or outputs Clipra expects.
    #[error("unexpected model: {0}")]
    Model(String),
}

impl<R> From<ort::Error<R>> for OnnxError {
    fn from(e: ort::Error<R>) -> Self {
        OnnxError::Runtime(e.to_string())
    }
}

/// The loaded runtime, one per process.
pub struct OnnxRuntime {
    library: PathBuf,
    build: String,
    // Sessions are made in this environment; it lives as long as the process.
    environment: ort::environment::Environment,
}

static RUNTIME: OnceLock<Result<OnnxRuntime, String>> = OnceLock::new();

impl OnnxRuntime {
    /// The runtime, loaded the first time it is asked for.
    pub fn get() -> Result<&'static OnnxRuntime, OnnxError> {
        RUNTIME
            .get_or_init(load)
            .as_ref()
            .map_err(|why| OnnxError::Unavailable(why.clone()))
    }

    /// Whether the runtime can be loaded.
    pub fn is_available() -> bool {
        Self::get().is_ok()
    }

    /// The library file it was loaded from.
    pub fn library(&self) -> &Path {
        &self.library
    }

    /// How the library was built: "ORT Build Info: git-branch=..., git-commit-id=...,
    /// build type=Release, ...".
    pub fn build_info(&self) -> &str {
        &self.build
    }
}

fn is_set(var: &str) -> bool {
    env::var(var).is_ok_and(|v| !v.is_empty() && v != "0")
}

fn load() -> Result<OnnxRuntime, String> {
    if is_set("CLIPRA_NO_ONNX") {
        return Err("CLIPRA_NO_ONNX is set".into());
    }
    let candidates = library_candidates();
    let Some(library) = candidates.iter().find(|p| p.is_file()).cloned() else {
        let looked: Vec<String> = candidates.iter().map(|p| p.display().to_string()).collect();
        return Err(format!(
            "no {} (run `cargo xtask onnxruntime`, or set CLIPRA_ONNXRUNTIME); looked in {}",
            library_name(),
            looked.join(", ")
        ));
    };
    let environment = ort::init_from(&library)
        .map_err(|e| format!("{}: {e}", library.display()))?
        .with_name("clipra")
        // Clipra's build has no telemetry; this keeps any other build quiet as well (ADR 0005).
        .with_telemetry(false)
        .build()
        .map_err(|e| format!("{}: {e}", library.display()))?;
    let build = ort::info().to_owned();
    log::info!("ONNX Runtime from {}: {build}", library.display());
    Ok(OnnxRuntime {
        library,
        build,
        environment,
    })
}

/// The runtime's file name on this system: `libonnxruntime.so`, `onnxruntime.dll`.
pub fn library_name() -> String {
    format!(
        "{}onnxruntime{}",
        env::consts::DLL_PREFIX,
        env::consts::DLL_SUFFIX
    )
}

/// The runtime's file names on this system, in the order they are looked for: the name of its
/// ABI (the soname, `libonnxruntime.so.1`, which the release packages and the Flatpak ship),
/// then [`library_name`]. Windows has only `onnxruntime.dll`.
pub fn library_names() -> Vec<String> {
    let major = VERSION.split('.').next().unwrap_or("1");
    let abi = if cfg!(windows) {
        None
    } else if cfg!(target_os = "macos") {
        Some(format!("libonnxruntime.{major}.dylib"))
    } else {
        Some(format!("{}.{major}", library_name()))
    };
    abi.into_iter().chain([library_name()]).collect()
}

/// The developer caches: `$CLIPRA_DEV_CACHE`, else `clipra-dev` in the user's cache folder
/// (`$XDG_CACHE_HOME`, `~/.cache` or `%LOCALAPPDATA%`, whichever this system has).
pub fn dev_caches() -> Vec<PathBuf> {
    let var = |name: &str| {
        env::var_os(name)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    if let Some(cache) = var("CLIPRA_DEV_CACHE") {
        return vec![cache];
    }
    [
        var("XDG_CACHE_HOME"),
        var("HOME").map(|home| home.join(".cache")),
        var("LOCALAPPDATA"),
    ]
    .into_iter()
    .flatten()
    .map(|cache| cache.join("clipra-dev"))
    .collect()
}

/// Where the runtime is looked for, in order (the module's documentation).
pub fn library_candidates() -> Vec<PathBuf> {
    let exe_dir = env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf));
    candidates_from(
        env::var_os("CLIPRA_ONNXRUNTIME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from),
        exe_dir.as_deref(),
        &dev_caches(),
    )
}

/// [`library_candidates`] for a given setting, executable folder and developer caches.
fn candidates_from(
    file: Option<PathBuf>,
    exe_dir: Option<&Path>,
    caches: &[PathBuf],
) -> Vec<PathBuf> {
    let mut folders = Vec::new();
    if let Some(dir) = exe_dir {
        folders.push(dir.to_path_buf());
        folders.push(dir.join("..").join("lib"));
        folders.push(dir.join("..").join("lib").join("clipra"));
    }
    for cache in caches {
        let root = cache.join("onnxruntime").join(VERSION);
        folders.push(root.join("lib"));
        folders.push(root.join("bin"));
    }
    let names = library_names();
    file.into_iter()
        .chain(
            folders
                .iter()
                .flat_map(|dir| names.iter().map(move |name| dir.join(name))),
        )
        .collect()
}

/// How a model is opened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModelOptions {
    /// Where it should run; [`Device::Gpu`] falls back to the CPU when the GPU path is not
    /// available.
    pub device: Device,
    /// Threads for the CPU's share of the work.
    pub threads: usize,
}

impl ModelOptions {
    pub fn new(device: Device) -> Self {
        Self {
            device,
            threads: default_threads(),
        }
    }

    pub fn with_threads(self, threads: usize) -> Self {
        Self {
            threads: threads.max(1),
            ..self
        }
    }
}

/// The CPU threads a model uses by default: the machine's cores, at most 4, as on mobile.
/// Four is also the fastest for every Clipra model on the reference machine (ADR 0005); more
/// threads only wait on each other in these small networks.
pub fn default_threads() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
        .clamp(1, 4)
}

/// A tensor of `f32`, row-major.
#[derive(Clone, Debug, PartialEq)]
pub struct Tensor {
    pub shape: Vec<usize>,
    pub data: Vec<f32>,
}

/// An input to [`OnnxModel::run`]: its name, shape and values (row-major).
#[derive(Clone, Copy, Debug)]
pub struct Input<'a> {
    pub name: &'a str,
    pub shape: &'a [usize],
    pub data: &'a [f32],
}

impl<'a> Input<'a> {
    pub fn new(name: &'a str, shape: &'a [usize], data: &'a [f32]) -> Self {
        Self { name, shape, data }
    }
}

/// An ONNX model in a session of its own. One thread at a time.
pub struct OnnxModel {
    name: String,
    session: Session,
    device: Device,
}

impl std::fmt::Debug for OnnxModel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OnnxModel")
            .field("name", &self.name)
            .field("device", &self.device)
            .finish_non_exhaustive()
    }
}

enum Source<'a> {
    File(&'a Path),
    Memory(&'a [u8]),
}

impl OnnxModel {
    /// The model in the file at `path`.
    pub fn from_file(path: &Path, options: ModelOptions) -> Result<Self, OnnxError> {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        Self::open(name, Source::File(path), options)
    }

    /// The model in `bytes` (a model built into the app), called `name` in messages.
    pub fn from_memory(name: &str, bytes: &[u8], options: ModelOptions) -> Result<Self, OnnxError> {
        Self::open(name.to_owned(), Source::Memory(bytes), options)
    }

    fn open(name: String, source: Source<'_>, options: ModelOptions) -> Result<Self, OnnxError> {
        let runtime = OnnxRuntime::get()?;
        if options.device == Device::Gpu {
            match session(runtime, &source, true, options.threads) {
                Ok(session) => {
                    log::info!("{name} runs on the GPU (WebGPU)");
                    return Ok(Self {
                        name,
                        session,
                        device: Device::Gpu,
                    });
                }
                Err(e) => log::warn!("{name}: the GPU is not available ({e}); using the CPU"),
            }
        }
        let session = session(runtime, &source, false, options.threads)?;
        log::info!("{name} runs on the CPU");
        Ok(Self {
            name,
            session,
            device: Device::Cpu,
        })
    }

    /// The model's name, for messages.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Where the model runs.
    pub fn device(&self) -> Device {
        self.device
    }

    /// The names of the model's inputs, in order.
    pub fn input_names(&self) -> Vec<&str> {
        self.session.inputs().iter().map(|o| o.name()).collect()
    }

    /// The names of the model's outputs, in order.
    pub fn output_names(&self) -> Vec<&str> {
        self.session.outputs().iter().map(|o| o.name()).collect()
    }

    /// The shape of input `index` (`-1` for a size given at run time).
    pub fn input_shape(&self, index: usize) -> Option<Vec<i64>> {
        let outlet = self.session.inputs().get(index)?;
        outlet.dtype().tensor_shape().map(|s| s.to_vec())
    }

    /// The shape of output `index` (`-1` for a size given at run time).
    pub fn output_shape(&self, index: usize) -> Option<Vec<i64>> {
        let outlet = self.session.outputs().get(index)?;
        outlet.dtype().tensor_shape().map(|s| s.to_vec())
    }

    /// Runs the model; its outputs come back in the model's order.
    pub fn run(&mut self, inputs: &[Input<'_>]) -> Result<Vec<Tensor>, OnnxError> {
        self.run_selected(inputs, None)
    }

    /// Runs the model for the outputs named `outputs` only, in that order.
    pub fn run_for(
        &mut self,
        inputs: &[Input<'_>],
        outputs: &[&str],
    ) -> Result<Vec<Tensor>, OnnxError> {
        self.run_selected(inputs, Some(outputs))
    }

    fn run_selected(
        &mut self,
        inputs: &[Input<'_>],
        selected: Option<&[&str]>,
    ) -> Result<Vec<Tensor>, OnnxError> {
        let mut values = Vec::with_capacity(inputs.len());
        for input in inputs {
            let expected: usize = input.shape.iter().product();
            if expected != input.data.len() {
                return Err(OnnxError::Model(format!(
                    "{}: input {} has {} values for the shape {:?}",
                    self.name,
                    input.name,
                    input.data.len(),
                    input.shape
                )));
            }
            let shape: Vec<i64> = input.shape.iter().map(|&d| d as i64).collect();
            let tensor = TensorRef::from_array_view((shape, input.data))?;
            values.push((input.name, tensor));
        }
        let names: Vec<String> = match selected {
            Some(names) => names.iter().map(|n| (*n).to_owned()).collect(),
            None => self.output_names().into_iter().map(str::to_owned).collect(),
        };
        let mut outputs = self.session.run(values)?;
        let mut tensors = Vec::with_capacity(names.len());
        for name in &names {
            let value = outputs
                .remove(name)
                .ok_or_else(|| OnnxError::Model(format!("{}: no output {name}", self.name)))?;
            let (shape, data) = value.try_extract_tensor::<f32>()?;
            tensors.push(Tensor {
                shape: shape.iter().map(|&d| d.max(0) as usize).collect(),
                data: data.to_vec(),
            });
        }
        Ok(tensors)
    }
}

fn session(
    runtime: &OnnxRuntime,
    source: &Source<'_>,
    gpu: bool,
    threads: usize,
) -> Result<Session, OnnxError> {
    let mut builder = Session::builder(&runtime.environment)?
        // All graph optimizations, as mobile (`OptLevel.ALL_OPT`).
        .with_optimization_level(GraphOptimizationLevel::All)?
        .with_intra_threads(threads)?;
    if is_set("CLIPRA_ONNX_VERBOSE") {
        // ONNX Runtime's own log on stderr, with where each node runs.
        builder = builder.with_log_level(ort::logging::LogLevel::Verbose)?;
    }
    if gpu {
        builder = builder
            .with_execution_providers([ort::ep::WebGPU::default().build().error_on_failure()])?;
    }
    let session = match source {
        Source::File(path) => builder.commit_from_file(path)?,
        Source::Memory(bytes) => builder.commit_from_memory(bytes)?,
    };
    Ok(session)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_library_is_looked_for_by_its_system_name() {
        let name = library_name();
        assert!(name.contains("onnxruntime"));
        let names = library_names();
        assert_eq!(names.last(), Some(&name));
        let candidates = library_candidates();
        if env::var_os("CLIPRA_ONNXRUNTIME").is_none() {
            assert!(
                candidates
                    .iter()
                    .all(|p| names.iter().any(|n| p.ends_with(n)))
            );
        }
        assert!(
            candidates
                .iter()
                .any(|p| p.to_string_lossy().contains(VERSION))
                || dev_caches().is_empty()
        );
    }

    /// The release packages and the Flatpak ship the runtime as `lib/libonnxruntime.so.1`
    /// beside `bin/` (`cargo xtask package`, the Flatpak's `onnxruntime` module): the app finds
    /// it there before any developer cache.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_packaged_library_is_found_beside_bin() {
        assert_eq!(
            library_names(),
            ["libonnxruntime.so.1", "libonnxruntime.so"]
        );
        let exe = Path::new("/usr/lib/clipra/bin");
        let cache = PathBuf::from("/home/u/.cache/clipra-dev");
        let candidates = candidates_from(None, Some(exe), std::slice::from_ref(&cache));
        let packaged = exe.join("..").join("lib").join("libonnxruntime.so.1");
        let first = candidates.iter().position(|p| *p == packaged).unwrap();
        assert!(candidates[..first].iter().all(|p| p.starts_with(exe)));
        assert!(candidates[first..].iter().any(|p| p.starts_with(&cache)));
        let flatpak = Path::new("/app/bin");
        assert!(
            candidates_from(None, Some(flatpak), &[])
                .contains(&flatpak.join("..").join("lib").join("libonnxruntime.so.1"))
        );
        let named = PathBuf::from("/opt/ort/libonnxruntime.so");
        assert_eq!(
            candidates_from(Some(named.clone()), Some(exe), &[])[0],
            named
        );
    }
}
