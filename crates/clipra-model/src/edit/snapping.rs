//! Snapping while dragging. Ported from the mobile `edit/Snapping.kt`.

use crate::project::Project;

/// Snapping while dragging (on by default): a moved edge lands on the playhead, a cut (any clip's
/// start or end) or a beat when it comes within a threshold of one.
pub struct Snapping;

impl Snapping {
    /// Where edges can snap to, leaving out the dragged clip and everything linked to it, as far
    /// as the links reach (#208): they move with it.
    pub fn targets(
        project: &Project,
        playhead_us: i64,
        exclude_clip_id: Option<&str>,
        beats_us: &[i64],
    ) -> Vec<i64> {
        let dragged: Vec<String> = exclude_clip_id.map(String::from).into_iter().collect();
        Self::targets_without(project, playhead_us, &dragged, beats_us)
    }

    /// [`Self::targets`] for several clips dragged together (a selection, #261): leaves out each
    /// of them and everything linked to them, as far as the links reach.
    pub fn targets_without(
        project: &Project,
        playhead_us: i64,
        dragged: &[String],
        beats_us: &[i64],
    ) -> Vec<i64> {
        // A clip already reached has the same chain as the one that reached it.
        let mut excluded: std::collections::HashSet<String> = std::collections::HashSet::new();
        for id in dragged {
            if excluded.insert(id.clone()) {
                excluded.extend(project.linked_chain(id));
            }
        }
        let mut targets = vec![0, playhead_us];
        for layer in &project.layers {
            for clip in layer.clips.iter().filter(|c| !excluded.contains(&c.id)) {
                targets.push(clip.start_us);
                targets.push(clip.end_us());
            }
        }
        targets.extend_from_slice(beats_us);
        targets.sort_unstable();
        targets.dedup();
        targets
    }

    /// The nearest target within `threshold_us` of `time_us`, or `time_us` itself.
    pub fn snap(time_us: i64, targets: &[i64], threshold_us: i64) -> i64 {
        let Some(nearest) = targets.iter().copied().min_by_key(|t| (t - time_us).abs()) else {
            return time_us;
        };
        if (nearest - time_us).abs() <= threshold_us {
            nearest
        } else {
            time_us
        }
    }

    /// Snaps a clip being moved: whichever of its start or end is nearer a target decides, and
    /// the clip keeps its length.
    pub fn snap_move(start_us: i64, duration_us: i64, targets: &[i64], threshold_us: i64) -> i64 {
        let end_us = start_us + duration_us;
        let start = Self::snap(start_us, targets, threshold_us);
        let end = Self::snap(end_us, targets, threshold_us);
        let start_shift = (start != start_us).then(|| (start - start_us).abs());
        let end_shift = (end != end_us).then(|| (end - end_us).abs());
        match (start_shift, end_shift) {
            (None, None) => start_us,
            (_, None) => start,
            (Some(s), Some(e)) if s <= e => start,
            _ => end - duration_us,
        }
    }
}
