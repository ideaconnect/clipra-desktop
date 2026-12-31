//! What the export makes ready before it draws (mobile `ExportRenderer.prepareVoices` and
//! `measured`): every clip's cleaned voice and noise reduction where the background work has not
//! finished (#38, #39), reversed clips' sound played back to front (#22), so the export never
//! has a silent reversed clip, the speech that ducking needs (#40), and every normalized clip measured
//! on what it plays (#37), so the export reaches the loudness target even when the cleanup took
//! loudness away after the clip was measured.

use std::path::PathBuf;
use std::sync::Arc;

use clipra_model::{Clip, ClipType, MediaAsset, Project};

use crate::cache::MediaCache;
use crate::export::ExportError;
use crate::resolver::DesktopResolver;
use crate::reversed::ReversedSounds;
use crate::sound_analysis::{SoundAnalyzer, loudness};
use crate::voice_cleaner::{VoiceCleaner, played};

/// Makes `project`'s sound ready for the export and gives it back with every normalized clip
/// measured on what it plays. `stopped` may block while the export is paused (#167, mobile
/// `PauseGate.stopCheck`), and ends the work early once the export was cancelled. It fails when a
/// reversed clip's sound can't be made ([`ReversedSounds::prepare_all`]).
pub fn prepare(
    project: &Project,
    voices: &VoiceCleaner,
    analyzer: &SoundAnalyzer,
    cache: &MediaCache,
    stopped: &dyn Fn() -> bool,
) -> Result<Project, ExportError> {
    for clip in project.layers.iter().flat_map(|l| &l.clips) {
        let (cleanup, noise) = (clip.audio.voice_cleanup, clip.audio.noise_reduction);
        if cleanup.is_none() && noise.is_none() {
            continue;
        }
        let Some(asset) = asset_with_sound(project, clip) else {
            continue;
        };
        if stopped() {
            return Ok(project.clone());
        }
        if let Err(e) = voices.prepare(asset, cleanup, noise, stopped) {
            log::warn!("voice cleanup of {} for the export: {e}", asset.id);
        }
    }
    // After the voices: a reversed clip plays its cleaned voice back to front (#22).
    ReversedSounds::prepare_all(project, cache, stopped)?;
    analyzer.prepare(project, stopped);
    Ok(measured(project, cache, stopped))
}

/// `project` with every normalized clip (#37) measured on what the export plays: its cleaned or
/// noise-reduced voice (#38, #39), else its original media, over the clip's own stretch. A clip
/// that can't be measured keeps what it has. `stopped` may block as [`prepare`]'s does; a stop
/// leaves that clip and the rest of them as they are.
pub fn measured(project: &Project, cache: &MediaCache, stopped: &dyn Fn() -> bool) -> Project {
    let mut out = project.clone();
    for clip in out.layers.iter_mut().flat_map(|l| &mut l.clips) {
        if clip.audio.loudness_target.is_none() {
            continue;
        }
        if stopped() {
            break;
        }
        let Some((path, from_us, to_us)) = what_plays(project, clip, cache) else {
            continue;
        };
        match loudness(&path, from_us, to_us) {
            Ok(Some((lufs, peak))) => {
                let audio = &mut Arc::make_mut(clip).audio;
                audio.measured_lufs = Some(lufs);
                audio.true_peak_db = Some(peak);
            }
            Ok(None) => {}
            Err(e) => log::warn!("can't measure {}: {e}", path.display()),
        }
    }
    out
}

/// The file `clip` plays its sound from, and the stretch of it: its cleaned or noise-reduced
/// voice once that is ready, else its original media.
pub fn what_plays(
    project: &Project,
    clip: &Clip,
    cache: &MediaCache,
) -> Option<(PathBuf, i64, i64)> {
    let source = clip.source.as_ref()?;
    let asset = asset_with_sound(project, clip)?;
    let path = played(
        cache,
        &asset.id,
        clip.audio.voice_cleanup,
        clip.audio.noise_reduction,
    )
    .or_else(|| DesktopResolver::original(asset))?;
    Some((path, source.in_point_us, source.out_point_us))
}

fn asset_with_sound<'a>(project: &'a Project, clip: &Clip) -> Option<&'a MediaAsset> {
    let asset = project.asset(&clip.source.as_ref()?.media_id)?;
    (asset.has_audio || clip.r#type == ClipType::Audio).then_some(asset)
}
