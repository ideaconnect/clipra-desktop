//! The export of a project that is only sound (#326, mobile `ExportRenderer`'s sound): the mix a
//! video would have, written as a 16-bit stereo WAV file. It draws nothing, so it needs no GPU.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use clipra_media::{MediaError, Resampler, SAMPLE_RATE};
use clipra_model::export::ExportSettings;
use clipra_model::{Clip, Project};

use super::{
    ExportControl, ExportError, ExportProgress, ExportResult, Written, is_original, left_out,
    nothing_went_away, partial_path, save,
};
use crate::audio_mix::PreviewMixer;
use crate::cache::MediaCache;
use crate::render::project_render::ProjectRender;
use crate::resolver::{DesktopResolver, Purpose};
use crate::sound_analysis::SoundAnalyzer;
use crate::voice_cleaner::VoiceCleaner;
use crate::wav::{WavWriter, data_size};

/// The sound mixed at once, a tenth of a second: a pause and a cancel wait no longer than that.
const BLOCK: u64 = SAMPLE_RATE as u64 / 10;

/// What [`export_sound`] needs besides the project: the caches, and the background work on the
/// sound that it finishes first.
pub struct SoundServices<'a> {
    pub cache: &'a MediaCache,
    /// The imported LUTs' folder (a hidden clip can have one).
    pub luts: &'a Path,
    pub voices: &'a VoiceCleaner,
    pub analyzer: &'a SoundAnalyzer,
}

/// Exports the sound of `project` into `out`, from the original media, at `settings`' sample rate
/// (as [`ExportSettings::with_writable_sound`] gives it): what the mix needs is made first, as
/// for a video ([`crate::sound_prep::prepare`]). It keeps nothing of an export that fails or is
/// cancelled, and never writes over an original. It fails at once when the file of every sound is
/// missing, and when the sound is too long for a WAV.
pub fn export_sound(
    services: &SoundServices<'_>,
    project: &Arc<Project>,
    settings: &ExportSettings,
    out: PathBuf,
    control: &ExportControl,
    progress: &mut dyn FnMut(ExportProgress),
) -> Result<ExportResult, ExportError> {
    if is_original(project, &out) {
        return Err(ExportError::ReplacesOriginal);
    }
    let settings = settings.with_writable_sound();
    let rate = settings.sound_rate as u32;
    // One more for the resampler, which rounds up.
    data_size(frames_in(project.duration_us(), rate) + 1, 2).map_err(MediaError::from)?;
    let readable = |clip: &Clip| {
        let asset = clip
            .source
            .as_ref()
            .and_then(|s| project.asset(&s.media_id));
        asset.is_some_and(|asset| !DesktopResolver::is_missing(asset))
    };
    if !project.heard_clips().any(readable) {
        return Err(ExportError::MissingMedia);
    }
    let before = left_out(project);
    let resolver = DesktopResolver::new(services.cache.clone(), services.luts, Purpose::Export);
    let prepared = crate::sound_prep::prepare(
        project,
        services.voices,
        services.analyzer,
        services.cache,
        &|| control.stop_check(),
    )?;
    if control.is_cancelled() {
        return Err(ExportError::Cancelled);
    }

    let started = Instant::now();
    let timeline = Arc::new(ProjectRender::timeline(&prepared, &resolver));
    // After the timeline, as in `export_project`.
    nothing_went_away(project, &before)?;
    let mut mixer = PreviewMixer::for_export(timeline, 0);
    let mut resampler = match rate {
        SAMPLE_RATE => None,
        _ => Some(Resampler::new(rate)?),
    };
    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent).map_err(MediaError::from)?;
    }
    let tmp = partial_path(&out);
    // Declared before the writer: an early return drops (closes) the writer first, so the
    // `.part` can be deleted on Windows too.
    let written = Written(vec![tmp.clone()]);
    let mut writer = WavWriter::create_stereo(&tmp, rate).map_err(MediaError::from)?;
    let total = frames_in(project.duration_us(), SAMPLE_RATE);
    let mut done = 0;
    while done < total {
        control.checkpoint()?;
        let frames = BLOCK.min(total - done);
        let mut sound = mixer.mix_for_export(frames as usize)?;
        if let Some(resampler) = &mut resampler {
            sound = resampler.convert(&sound)?;
        }
        writer.write_samples(&sound).map_err(MediaError::from)?;
        done += frames;
        progress(ExportProgress {
            frames_done: done,
            frames_total: total,
            elapsed: started.elapsed(),
        });
    }
    if let Some(resampler) = resampler {
        let rest = resampler.finish()?;
        writer.write_samples(&rest).map_err(MediaError::from)?;
    }
    if control.is_cancelled() {
        return Err(ExportError::Cancelled);
    }
    let frames = writer.frames();
    writer.finish().map_err(MediaError::from)?;
    let extras = save(
        &tmp,
        &out,
        &settings.saved_extras(project),
        Some(project),
        None,
        control,
        written,
    )?;
    Ok(ExportResult {
        path: out,
        frames,
        encoder: "pcm_s16le",
        elapsed: started.elapsed(),
        extras,
    })
}

/// The samples (of each channel) that `duration_us` lasts at `rate`.
fn frames_in(duration_us: i64, rate: u32) -> u64 {
    let micros = duration_us.max(0) as u128 * u128::from(rate);
    ((micros + 500_000) / 1_000_000) as u64
}
