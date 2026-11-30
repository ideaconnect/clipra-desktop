//! What a run reports, and the helpers every run shares: statistics, memory and the machine.

use std::path::Path;

use serde::{Deserialize, Serialize};

/// One measured value, as a run writes it.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Measurement {
    pub id: String,
    /// `None` when the run was skipped or failed (`note` says why).
    pub value: Option<f64>,
    pub unit: String,
    /// How it was measured, and the numbers behind the value.
    pub note: String,
    /// The run's peak resident memory, in megabytes, where the system tells it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peak_mb: Option<f64>,
}

impl Measurement {
    pub fn new(id: &str, value: f64, unit: &str, note: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            value: Some(value),
            unit: unit.into(),
            note: note.into(),
            peak_mb: None,
        }
    }

    pub fn missing(id: &str, unit: &str, why: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            value: None,
            unit: unit.into(),
            note: why.into(),
            peak_mb: None,
        }
    }
}

/// The median of `values` (the mean of the middle two for an even count).
pub fn median(values: &[f64]) -> f64 {
    if values.is_empty() {
        return f64::NAN;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let mid = sorted.len() / 2;
    if sorted.len().is_multiple_of(2) {
        (sorted[mid - 1] + sorted[mid]) / 2.0
    } else {
        sorted[mid]
    }
}

pub fn max(values: &[f64]) -> f64 {
    values.iter().copied().fold(f64::NAN, f64::max)
}

pub fn min(values: &[f64]) -> f64 {
    values.iter().copied().fold(f64::NAN, f64::min)
}

/// A `key: value` line of a `/proc` style status file, in kilobytes.
fn status_kb(text: &str, key: &str) -> Option<f64> {
    let line = text.lines().find(|l| l.starts_with(key))?;
    line[key.len()..]
        .trim()
        .trim_end_matches("kB")
        .trim()
        .parse()
        .ok()
}

/// The peak resident memory of this process so far, in megabytes (Linux; `None` elsewhere).
pub fn own_peak_mb() -> Option<f64> {
    let text = std::fs::read_to_string("/proc/self/status").ok()?;
    status_kb(&text, "VmHWM:").map(|kb| kb / 1024.0)
}

/// The peak resident memory of process `pid` so far, in megabytes (Linux; `None` elsewhere).
pub fn peak_mb_of(pid: u32) -> Option<f64> {
    let text =
        std::fs::read_to_string(Path::new("/proc").join(pid.to_string()).join("status")).ok()?;
    status_kb(&text, "VmHWM:").map(|kb| kb / 1024.0)
}

/// The system's load average over the last minute (Linux; `None` elsewhere): other work on the
/// machine slows the runs that use the CPU.
pub fn load_average() -> Option<f64> {
    std::fs::read_to_string("/proc/loadavg")
        .ok()?
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}

/// The CPU's name (Linux; `None` elsewhere).
pub fn cpu_name() -> Option<String> {
    let text = std::fs::read_to_string("/proc/cpuinfo").ok()?;
    let line = text.lines().find(|l| l.starts_with("model name"))?;
    Some(line.split_once(':')?.1.trim().to_string())
}

/// The operating system's name and version (`PRETTY_NAME` of os-release; `None` elsewhere).
pub fn os_name() -> Option<String> {
    let text = std::fs::read_to_string("/etc/os-release").ok()?;
    let line = text.lines().find(|l| l.starts_with("PRETTY_NAME="))?;
    Some(line["PRETTY_NAME=".len()..].trim_matches('"').to_string())
}

/// The memory of the machine, in gigabytes (Linux; `None` elsewhere).
pub fn memory_gb() -> Option<f64> {
    let text = std::fs::read_to_string("/proc/meminfo").ok()?;
    status_kb(&text, "MemTotal:").map(|kb| kb / 1024.0 / 1024.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn median_of_odd_and_even_counts() {
        assert_eq!(median(&[3.0, 1.0, 2.0]), 2.0);
        assert_eq!(median(&[4.0, 1.0, 2.0, 3.0]), 2.5);
        assert!(median(&[]).is_nan());
    }

    #[test]
    fn reads_status_lines() {
        let text = "Name:\tclipra\nVmHWM:\t  204800 kB\nVmRSS:\t1024 kB\n";
        assert_eq!(status_kb(text, "VmHWM:"), Some(204800.0));
        assert_eq!(status_kb(text, "VmSwap:"), None);
    }
}
