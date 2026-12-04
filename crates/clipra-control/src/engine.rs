//! What the tools use off the UI thread in both modes: the app's folders and library, the media
//! cache, the models, the background sound and picture work (Stabilize, Cutout, Follow face,
//! Auto-reframe), and the GPU.

use std::sync::{Arc, OnceLock};

use clipra_engine::FrameImporter;
use clipra_engine::cache::MediaCache;
use clipra_engine::cutouts::Cutouts;
use clipra_engine::face_tracks::FaceTracks;
use clipra_engine::library::Library;
use clipra_engine::reframer::Reframer;
use clipra_engine::sound_analysis::SoundAnalyzer;
use clipra_engine::stabilize::Stabilizer;
use clipra_engine::voice_cleaner::VoiceCleaner;
use clipra_gpu::SharedDevice;
use clipra_media::HwDevice;
use clipra_ml::ModelStore;
use clipra_ml::onnx::ModelOptions;
use clipra_ml::vision::DEFAULT_DEVICE;
use clipra_platform::AppDirs;

/// The GPU: the shared device, hardware video on it when there is some, and the frame importer.
#[derive(Clone)]
pub struct Gpu {
    pub device: Arc<SharedDevice>,
    pub hw: Option<Arc<HwDevice>>,
    pub importer: Arc<FrameImporter>,
}

impl Gpu {
    /// The GPU of this machine, as the app opens it (`CLIPRA_ALLOW_SOFTWARE_GPU=1` allows a
    /// software one). Without hardware video, video decodes in software.
    pub fn open() -> Result<Self, String> {
        let device = SharedDevice::create(SharedDevice::software_allowed_by_env())
            .map_err(|e| format!("No usable GPU: {e}"))?;
        let device = Arc::new(device);
        let hw = HwDevice::vulkan(device.clone())
            .map_err(|e| log::warn!("no hardware video: {e}"))
            .ok()
            .map(Arc::new);
        let importer = FrameImporter::new(device.clone()).map_err(|e| e.to_string())?;
        Ok(Self {
            device,
            hw,
            importer: Arc::new(importer),
        })
    }
}

/// The app's services, shared by every tool call.
pub struct Engine {
    pub dirs: AppDirs,
    pub library: Library,
    pub cache: MediaCache,
    pub voices: Arc<VoiceCleaner>,
    pub analyzer: Arc<SoundAnalyzer>,
    gpu: OnceLock<Result<Gpu, String>>,
    stabilizer: OnceLock<Arc<Stabilizer>>,
    cutouts: OnceLock<Arc<Cutouts>>,
    faces: OnceLock<Arc<FaceTracks>>,
    reframer: OnceLock<Arc<Reframer>>,
}

impl Engine {
    /// The services the window shares with its tools: the same caches and background work
    /// (one analysis of a media at a time, whoever asks), and its GPU.
    #[allow(clippy::too_many_arguments)]
    pub fn of_window(
        dirs: AppDirs,
        cache: MediaCache,
        voices: Arc<VoiceCleaner>,
        analyzer: Arc<SoundAnalyzer>,
        stabilizer: Arc<Stabilizer>,
        cutouts: Arc<Cutouts>,
        faces: Arc<FaceTracks>,
        reframer: Arc<Reframer>,
        gpu: Gpu,
    ) -> Self {
        let engine = Self {
            library: Library::new(dirs.clone()),
            dirs,
            cache,
            voices,
            analyzer,
            gpu: OnceLock::new(),
            stabilizer: OnceLock::new(),
            cutouts: OnceLock::new(),
            faces: OnceLock::new(),
            reframer: OnceLock::new(),
        };
        engine.gpu.set(Ok(gpu)).ok();
        engine.stabilizer.set(stabilizer).ok();
        engine.cutouts.set(cutouts).ok();
        engine.faces.set(faces).ok();
        engine.reframer.set(reframer).ok();
        engine
    }

    /// The services without a window, on `dirs`; the GPU opens the first time a tool needs it
    /// (frames, export), so editing alone never touches it.
    pub fn headless(dirs: AppDirs) -> Self {
        let cache = MediaCache::new(dirs.cache.clone());
        Self {
            library: Library::new(dirs.clone()),
            voices: Arc::new(VoiceCleaner::new(
                cache.clone(),
                ModelStore::new(dirs.models()),
            )),
            analyzer: Arc::new(SoundAnalyzer::new(cache.clone())),
            cache,
            dirs,
            gpu: OnceLock::new(),
            stabilizer: OnceLock::new(),
            cutouts: OnceLock::new(),
            faces: OnceLock::new(),
            reframer: OnceLock::new(),
        }
    }

    /// The GPU, opened on first use.
    pub fn gpu(&self) -> Result<Gpu, String> {
        self.gpu.get_or_init(Gpu::open).clone()
    }

    /// Whether the GPU is open already (without opening it).
    pub fn gpu_opened(&self) -> Option<Result<String, String>> {
        self.gpu.get().map(|g| {
            g.as_ref()
                .map(|g| g.device.adapter.get_info().name)
                .map_err(Clone::clone)
        })
    }

    pub fn models(&self) -> ModelStore {
        ModelStore::new(self.dirs.models())
    }

    /// Camera motion analysis for Stabilize: on the GPU when there is one, else on the CPU.
    pub fn stabilizer(&self) -> Arc<Stabilizer> {
        self.stabilizer
            .get_or_init(|| {
                let (device, hw) = match self.gpu() {
                    Ok(gpu) => (Some(gpu.device), gpu.hw),
                    Err(_) => (None, None),
                };
                Arc::new(Stabilizer::new(self.cache.clone(), device, hw))
            })
            .clone()
    }

    /// The person masks of Cutout, made with the selfie segmenter.
    pub fn cutouts(&self) -> Arc<Cutouts> {
        self.cutouts
            .get_or_init(|| {
                Arc::new(Cutouts::new(
                    self.cache.clone(),
                    ModelOptions::new(DEFAULT_DEVICE),
                ))
            })
            .clone()
    }

    /// The faces Follow face follows, found with the face detector.
    pub fn faces(&self) -> Arc<FaceTracks> {
        self.faces
            .get_or_init(|| {
                Arc::new(FaceTracks::new(
                    self.cache.clone(),
                    ModelOptions::new(DEFAULT_DEVICE),
                ))
            })
            .clone()
    }

    /// Auto-reframe's tracking of every shot: faces from [`Engine::faces`], people from
    /// [`Engine::cutouts`]'s masks, so one media is never analysed twice.
    pub fn reframer(&self) -> Arc<Reframer> {
        self.reframer
            .get_or_init(|| {
                Arc::new(Reframer::new(
                    self.cache.clone(),
                    self.faces(),
                    self.cutouts(),
                    ModelOptions::new(DEFAULT_DEVICE),
                ))
            })
            .clone()
    }
}
