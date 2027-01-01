//! The desktop media resolver: what the render timeline needs from outside the project
//! (ProjectRender's `MediaResolver`). Media are files at the `file://` paths of the project's
//! assets (ADR 0003); the preview uses a proxy when one is made and proxies are on (ADR 0004,
//! point 8); the export always reads originals. Pictures are only described here; the
//! compositor draws them.

use std::collections::HashMap;
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use clipra_model::animations::TextMotion;
use clipra_model::cube_lut::CubeLut;
use clipra_model::{CaptionSpec, MediaAsset, TextSpec, VoiceCleanup};

use crate::cache::MediaCache;
use crate::cutout_file::MaskFile;
use crate::import::uri_path;
use crate::render::media::{CameraMotion, CutoutMasks};
use crate::render::project_render::{MediaResolver, built_in_lut};
use crate::render::timeline::Picture;

/// Which files a render reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Purpose {
    /// The preview: proxies where they are made (and proxies are on).
    Preview { proxies: bool },
    /// The export: originals only.
    Export,
}

pub struct DesktopResolver {
    cache: MediaCache,
    luts_dir: PathBuf,
    purpose: Purpose,
    imported_luts: Mutex<HashMap<String, Option<Arc<CubeLut>>>>,
    /// The person masks opened so far, by media id; a media without masks is looked for again
    /// next time, as they may have been made since.
    cutouts: Mutex<HashMap<String, Arc<MaskFile>>>,
}

impl DesktopResolver {
    pub fn new(cache: MediaCache, luts_dir: impl Into<PathBuf>, purpose: Purpose) -> Self {
        Self {
            cache,
            luts_dir: luts_dir.into(),
            purpose,
            imported_luts: Mutex::new(HashMap::new()),
            cutouts: Mutex::new(HashMap::new()),
        }
    }

    /// The original file of `asset`, when it is where the project says.
    pub fn original(asset: &MediaAsset) -> Option<PathBuf> {
        uri_path(&asset.uri).filter(|p| p.is_file())
    }

    /// The file to read `asset`'s pictures from: a video's proxy once it is made, else the
    /// original, else the proxy that an older Clipra made ([`MediaCache::proxy_of`]); `None` when
    /// none is there.
    pub fn proxy_or_original(cache: &MediaCache, asset: &MediaAsset) -> Option<PathBuf> {
        cache.proxy_of(asset).or_else(|| Self::original(asset))
    }

    /// Whether `asset` is missing (deleted, moved, or a phone's `content://` link): it plays as
    /// missing media until it is relinked (ADR 0003).
    pub fn is_missing(asset: &MediaAsset) -> bool {
        Self::original(asset).is_none()
    }

    fn imported_lut(&self, hash: &str) -> Option<Arc<CubeLut>> {
        let mut luts = self.imported_luts.lock().unwrap();
        luts.entry(hash.to_string())
            .or_insert_with(|| {
                let path = self.luts_dir.join(format!("{hash}.cube"));
                let text = std::fs::read_to_string(&path).ok()?;
                match CubeLut::parse(&text) {
                    Ok(lut) => Some(Arc::new(lut)),
                    Err(e) => {
                        log::warn!("LUT {}: {e:?}", path.display());
                        None
                    }
                }
            })
            .clone()
    }
}

impl MediaResolver for DesktopResolver {
    /// The cleaned or noise-reduced voice (#38, #39) once the background work made it, for the
    /// preview and the export alike (mobile `ProjectMediaResolver.voice`).
    fn voice(
        &self,
        asset: &MediaAsset,
        cleanup: Option<VoiceCleanup>,
        noise: Option<f32>,
    ) -> Option<PathBuf> {
        crate::voice_cleaner::played(&self.cache, &asset.id, cleanup, noise)
    }

    /// A reversed clip's sound (#22) once it is made, for the preview and the export alike.
    fn reversed_sound(
        &self,
        asset: &MediaAsset,
        voice: Option<&Path>,
        from_us: i64,
        to_us: i64,
    ) -> Option<PathBuf> {
        let key = crate::reversed::ReversedSounds::key(asset, voice);
        Some(self.cache.reversed_sound(&key, from_us, to_us)).filter(|f| f.is_file())
    }

    /// The preview's copy of a reversed clip's picture (#229) once it is made; the export reads
    /// the original back to front.
    fn reversed_video(&self, asset: &MediaAsset, from_us: i64, to_us: i64) -> Option<PathBuf> {
        if self.purpose == Purpose::Export {
            return None;
        }
        Some(self.cache.reversed_video(&asset.id, from_us, to_us)).filter(|f| f.is_file())
    }

    fn speech(&self, asset: &MediaAsset) -> Option<Vec<RangeInclusive<i64>>> {
        crate::sound_analysis::cached_speech(&self.cache, &asset.id)
    }

    fn camera_motion(&self, asset: &MediaAsset) -> Option<Arc<CameraMotion>> {
        crate::stabilize::cached(&self.cache.stabilize(&asset.id))
    }

    fn source(&self, asset: &MediaAsset) -> Option<PathBuf> {
        if let Purpose::Preview { proxies: true } = self.purpose {
            return Self::proxy_or_original(&self.cache, asset);
        }
        Self::original(asset)
    }

    fn image(&self, asset: &MediaAsset) -> Option<Picture> {
        Self::original(asset).map(|path| Picture::Photo {
            media_id: asset.id.clone(),
            path,
        })
    }

    fn text(&self, spec: &Arc<TextSpec>, card: bool, width: i32, height: i32) -> Option<Picture> {
        Some(Picture::Text {
            spec: spec.clone(),
            card,
            width,
            height,
            motion: None,
        })
    }

    fn animated_text(
        &self,
        spec: &Arc<TextSpec>,
        card: bool,
        width: i32,
        height: i32,
        motion: &TextMotion,
    ) -> Option<Picture> {
        Some(Picture::Text {
            spec: spec.clone(),
            card,
            width,
            height,
            motion: Some(motion.clone()),
        })
    }

    fn caption(
        &self,
        caption: &Arc<CaptionSpec>,
        current: i32,
        width: i32,
        height: i32,
    ) -> Option<Picture> {
        Some(Picture::Caption {
            caption: caption.clone(),
            current,
            width,
            height,
        })
    }

    /// The person masks the cutout job made (#50), for the preview and the export alike.
    fn cutout(&self, asset: &MediaAsset) -> Option<Arc<dyn CutoutMasks>> {
        let mut open = self.cutouts.lock().unwrap();
        if let Some(masks) = open.get(&asset.id) {
            return Some(masks.clone());
        }
        let masks = Arc::new(MaskFile::open(&self.cache.cutout(&asset.id))?);
        open.insert(asset.id.clone(), masks.clone());
        Some(masks)
    }

    fn lut(&self, id: &str) -> Option<Arc<CubeLut>> {
        match id.split_once(':') {
            Some(("builtin", _)) | None => built_in_lut(id),
            Some(("imported", hash)) => self.imported_lut(hash),
            Some(_) => None,
        }
    }
}

/// Copies a `.cube` file into the LUT library under its content hash (spec section 9: imported
/// LUTs live outside the project), and returns its id (`imported:<hash>`).
pub fn import_lut(luts_dir: &Path, file: &Path) -> std::io::Result<String> {
    let (hash, _) = clipra_media::fingerprint(file)?;
    std::fs::create_dir_all(luts_dir)?;
    std::fs::copy(file, luts_dir.join(format!("{hash}.cube")))?;
    let name = file
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    std::fs::write(luts_dir.join(format!("{hash}.name")), name)?;
    Ok(format!("imported:{hash}"))
}

#[cfg(test)]
mod tests {
    use clipra_model::MediaKind;

    use super::*;
    use crate::import::file_uri;

    /// Only a video is read from its proxy. A photo can have an old one, which 1.1.0 made when it
    /// took the photo for a video (#418).
    #[test]
    fn only_a_video_is_read_from_its_proxy() {
        let root = std::env::temp_dir().join(format!("clipra-proxy-{}", crate::library::new_id()));
        let cache = MediaCache::new(root.join("cache"));
        let write = |path: &Path| {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "file").unwrap();
        };
        let original = root.join("original");
        let proxy = cache.proxy("m");
        for (kind, takes_proxy) in [
            (MediaKind::Video, true),
            (MediaKind::Photo, false),
            (MediaKind::Audio, false),
        ] {
            let asset = MediaAsset::new("m", file_uri(&original), kind);
            let read = || DesktopResolver::proxy_or_original(&cache, &asset);
            std::fs::remove_dir_all(&root).ok();
            assert_eq!(None, read(), "{kind:?}: nothing there");
            write(&original);
            assert_eq!(Some(original.clone()), read(), "{kind:?}: no proxy");
            assert_eq!(None, cache.proxy_of(&asset), "{kind:?}: no proxy");
            write(&proxy);
            let expected = if takes_proxy { &proxy } else { &original };
            assert_eq!(Some(expected.clone()), read(), "{kind:?}: both");
            std::fs::remove_file(&original).unwrap();
            let expected = takes_proxy.then(|| proxy.clone());
            assert_eq!(expected, read(), "{kind:?}: no original");
            assert_eq!(expected, cache.proxy_of(&asset), "{kind:?}: no original");
        }
        std::fs::remove_dir_all(root).ok();
    }

    /// The proxy that 1.1.0 made, some of whose pictures show early or late, is read only while
    /// neither the new one nor the original is there (#452), and goes once the new one is.
    #[test]
    fn an_old_proxy_is_read_only_while_nothing_else_is_there() {
        let root = std::env::temp_dir().join(format!("clipra-proxy-{}", crate::library::new_id()));
        let cache = MediaCache::new(root.join("cache"));
        let original = root.join("original");
        let (old, new) = (root.join("cache/proxies/m.mp4"), cache.proxy("m"));
        std::fs::create_dir_all(new.parent().unwrap()).unwrap();
        for file in [&original, &old, &new] {
            std::fs::write(file, "file").unwrap();
        }
        let video = MediaAsset::new("m", file_uri(&original), MediaKind::Video);
        let photo = MediaAsset::new("m", file_uri(&original), MediaKind::Photo);
        let read = |asset| DesktopResolver::proxy_or_original(&cache, asset);

        assert_eq!(Some(new.clone()), read(&video), "all three");
        std::fs::remove_file(&original).unwrap();
        assert_eq!(Some(new.clone()), read(&video), "both proxies");
        std::fs::remove_file(&new).unwrap();
        assert_eq!(Some(old.clone()), read(&video), "the old one");
        assert_eq!(Some(old.clone()), cache.proxy_of(&video), "the old one");
        assert_eq!(None, read(&photo), "a photo's old one");
        std::fs::write(&original, "file").unwrap();
        assert_eq!(Some(original.clone()), read(&video), "and the original");
        assert_eq!(None, cache.proxy_of(&video), "and the original");

        std::fs::write(&new, "file").unwrap();
        cache.remove_old_proxy("m");
        assert!(!old.exists());
        assert!(new.exists() && original.exists());
        // Nothing to do without one.
        cache.remove_old_proxy("m");
        std::fs::remove_dir_all(root).ok();
    }
}
