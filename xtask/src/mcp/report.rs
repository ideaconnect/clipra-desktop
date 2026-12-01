//! What the tools answer. For a job: its outcome, its commands, the errors and warnings found in
//! its output (rustc, clippy, rustfmt, the test harness, cargo deny, CMake, make, C and C++
//! compilers, Python), the test totals and the last lines. Short enough for an agent to read
//! whole: the full output is in the log, and `job_log` reads it.

use std::collections::HashSet;
use std::fmt::{self, Write};
use std::sync::Arc;
use std::time::Duration;

use super::jobs::{Job, Outcome, Status};

/// Lines of errors and warnings in a report.
const HIGHLIGHT_LINES: usize = 120;
/// Characters of a line in a report.
const LINE_CHARS: usize = 300;
/// Characters of a line read with `job_log`.
const LOG_LINE_CHARS: usize = 2000;
/// Characters of a whole answer.
const TEXT_CHARS: usize = 60_000;
/// An output this short is shown whole, rather than its errors and its end.
const SHORT_OUTPUT: usize = 50;

pub struct Reply {
    pub text: String,
    pub is_error: bool,
}

impl Reply {
    pub fn ok(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            is_error: false,
        }
    }

    pub fn error(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            is_error: true,
        }
    }
}

/// The report of a job, as the tool that started it and `job_wait` answer.
pub fn job(job: &Job) -> Reply {
    let state = job.state();
    let lines: Vec<&str> = state.lines.iter().map(String::as_str).collect();
    let elapsed = duration(job.elapsed(&state));
    let mut out = String::new();
    let _ = match state.outcome {
        Some(outcome) => writeln!(
            out,
            "{}: {} after {elapsed} (job {})",
            job.tool,
            outcome.word(),
            job.id
        ),
        None => writeln!(out, "{}: running for {elapsed} (job {})", job.tool, job.id),
    };
    for step in &state.steps {
        let (word, detail) = match &step.status {
            Status::Waiting => ("waiting", String::new()),
            Status::Running(since) => ("running", format!(" ({})", duration(since.elapsed()))),
            Status::Passed(took) => ("passed", format!(" ({})", duration(*took))),
            Status::Failed(why, took) => ("FAILED", format!(" ({}): {why}", duration(*took))),
            Status::Skipped => ("skipped", String::new()),
        };
        let _ = writeln!(out, "  {word:<8} {}{detail}", step.label);
    }
    if state.outcome.is_none() {
        let id = job.id;
        let _ = if job.settled(&state) {
            writeln!(
                out,
                "It runs until it is closed: job_log with id {id} reads its output, job_cancel \
                 with id {id} stops it."
            )
        } else {
            writeln!(
                out,
                "It keeps running: job_wait with id {id} waits for it again, job_log reads its \
                 output, job_cancel stops it."
            )
        };
    }
    if let Some(totals) = test_totals(&lines) {
        let _ = writeln!(out, "Tests: {totals}");
    }
    let total = state.total_lines();
    let _ = match &job.log_path {
        Some(path) => writeln!(out, "Log: {} ({total} lines)", path.display()),
        None => writeln!(out, "Output: {total} lines (job_log reads them)"),
    };
    let start = if lines.len() <= SHORT_OUTPUT && state.dropped == 0 {
        let _ = writeln!(out, "\nOutput:");
        0
    } else {
        let found = highlights(&lines);
        if !found.lines.is_empty() {
            let _ = writeln!(out, "\nErrors and warnings:");
            for line in &found.lines {
                let _ = writeln!(out, "{}", clip(line, LINE_CHARS));
            }
            if found.omitted > 0 {
                let _ = writeln!(out, "[{} more lines of them in the log]", found.omitted);
            }
        }
        let tail = match state.outcome {
            Some(Outcome::Failed) => 40,
            Some(_) => 15,
            None => 25,
        };
        // What the errors above showed already is not shown again.
        let start = lines.len().saturating_sub(tail).max(found.end);
        if start < lines.len() {
            let _ = writeln!(out, "\nLast lines of the output:");
        }
        start
    };
    for line in &lines[start..] {
        let _ = writeln!(out, "{}", clip(line, LINE_CHARS));
    }
    Reply {
        text: limit(out),
        is_error: state.outcome == Some(Outcome::Failed),
    }
}

/// The jobs of this server, newest first.
pub fn list(jobs: &[Arc<Job>]) -> String {
    if jobs.is_empty() {
        return "No jobs yet.".to_string();
    }
    let mut out = String::new();
    for job in jobs.iter().rev() {
        let state = job.state();
        let elapsed = duration(job.elapsed(&state));
        let _ = match state.outcome {
            Some(outcome) => writeln!(
                out,
                "job {} {}: {} after {elapsed}, {} lines",
                job.id,
                job.tool,
                outcome.word(),
                state.total_lines()
            ),
            None => writeln!(
                out,
                "job {} {}: running for {elapsed}, now `{}`",
                job.id,
                job.tool,
                job.running_step(&state).unwrap_or_default()
            ),
        };
    }
    out
}

/// What `job_log` reads.
pub struct LogQuery {
    pub tail: Option<usize>,
    pub offset: Option<usize>,
    pub limit: usize,
    pub grep: Option<String>,
}

/// Lines of a job's output with their numbers: the last ones, a range, or those that contain a
/// text (from `offset` on).
pub fn log(job: &Job, query: &LogQuery) -> String {
    let state = job.state();
    let first = state.dropped + 1;
    let total = state.total_lines();
    let numbered = state
        .lines
        .iter()
        .enumerate()
        .map(|(i, line)| (first + i, line.as_str()));
    let from = query.offset.unwrap_or(1).max(1);
    let mut more = None;
    let selected: Vec<(usize, &str)> = if let Some(grep) = &query.grep {
        let needle = grep.to_lowercase();
        let mut matches = numbered
            .filter(|(n, line)| *n >= from && line.to_lowercase().contains(&needle))
            .take(query.limit + 1)
            .collect::<Vec<_>>();
        if matches.len() > query.limit {
            more = matches.pop().map(|(n, _)| n);
        }
        matches
    } else if let Some(tail) = query.tail {
        numbered
            .skip(state.lines.len().saturating_sub(tail))
            .collect()
    } else {
        let selected: Vec<_> = numbered
            .skip(from.saturating_sub(first))
            .take(query.limit)
            .collect();
        let last = selected.last().map_or(from.saturating_sub(1), |(n, _)| *n);
        if last < total {
            more = Some(last + 1);
        }
        selected
    };
    let mut out = String::new();
    let state_word = state.outcome.map_or("running", Outcome::word);
    let _ = writeln!(
        out,
        "job {} {} ({state_word}): {total} lines{}",
        job.id,
        job.tool,
        job.log_path
            .as_ref()
            .map(|p| format!(", log {}", p.display()))
            .unwrap_or_default()
    );
    if state.dropped > 0 && from < first {
        let _ = writeln!(
            out,
            "Lines 1 to {} are only in the log file.",
            state.dropped
        );
    }
    if selected.is_empty() {
        let _ = writeln!(out, "No lines match.");
    }
    for (n, line) in &selected {
        let _ = writeln!(out, "{n:>6}  {}", clip(line, LOG_LINE_CHARS));
    }
    if let Some(next) = more {
        let _ = writeln!(out, "More from offset {next}.");
    }
    limit(out)
}

/// Seconds, minutes or hours, for people.
pub fn duration(d: Duration) -> String {
    let s = d.as_secs();
    if s < 60 {
        format!("{s}s")
    } else if s < 3600 {
        format!("{}m {}s", s / 60, s % 60)
    } else {
        format!("{}h {}m", s / 3600, s % 3600 / 60)
    }
}

fn clip(line: &str, chars: usize) -> String {
    match line.char_indices().nth(chars) {
        Some((cut, _)) => format!("{} [...]", &line[..cut]),
        None => line.to_string(),
    }
}

fn limit(mut text: String) -> String {
    if let Some((cut, _)) = text.char_indices().nth(TEXT_CHARS) {
        text.truncate(cut);
        text.push_str("\n[cut: the rest is in the log]\n");
    }
    text
}

/// The totals of the test harness's `test result:` lines.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Totals {
    pub passed: u64,
    pub failed: u64,
    pub ignored: u64,
    pub filtered: u64,
    pub runs: u64,
}

impl fmt::Display for Totals {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} passed, {} failed, {} ignored",
            self.passed, self.failed, self.ignored
        )?;
        if self.filtered > 0 {
            write!(f, ", {} filtered out", self.filtered)?;
        }
        write!(f, " ({} test runs)", self.runs)
    }
}

pub fn test_totals(lines: &[&str]) -> Option<Totals> {
    let mut totals = Totals::default();
    for line in lines {
        let Some(rest) = line.trim_start().strip_prefix("test result: ") else {
            continue;
        };
        totals.runs += 1;
        for part in rest.split(';') {
            let part = part.trim();
            let part = part
                .strip_prefix("ok.")
                .or_else(|| part.strip_prefix("FAILED."))
                .unwrap_or(part);
            let mut words = part.split_whitespace();
            let (Some(n), Some(what)) = (words.next(), words.next()) else {
                continue;
            };
            let Ok(n) = n.parse::<u64>() else {
                continue;
            };
            match what {
                "passed" => totals.passed += n,
                "failed" => totals.failed += n,
                "ignored" => totals.ignored += n,
                "filtered" => totals.filtered += n,
                _ => {}
            }
        }
    }
    (totals.runs > 0).then_some(totals)
}

#[derive(Debug, Default)]
pub struct Found {
    pub lines: Vec<String>,
    /// Lines left out to keep the report short.
    pub omitted: usize,
    /// Where the last block shown ends in the output (exclusive).
    pub end: usize,
}

/// How far a highlighted block reaches.
#[derive(Clone, Copy)]
enum Extent {
    /// To the first blank line (rustc, cargo deny, rustfmt).
    Paragraph(usize),
    /// Over the lines indented below it (CMake).
    Indented(usize),
    /// The indented lines and the line after them (a Python traceback and its exception).
    Traceback(usize),
    /// A failed test's output, to the list of failures.
    TestOutput(usize),
    /// A number of lines.
    Lines(usize),
}

/// Whether a line starts a block worth showing, how far it reaches, and whether it is a warning
/// (shown after the errors).
fn starts(line: &str) -> Option<(Extent, bool)> {
    let t = line.trim_end();
    if is_diagnostic(t, "error") {
        return Some((Extent::Paragraph(60), false));
    }
    if is_diagnostic(t, "warning") {
        let noise = (t.contains(" generated ") && t.contains(" warning"))
            || t.starts_with("warning: build failed, waiting for other jobs");
        return (!noise).then_some((Extent::Paragraph(40), true));
    }
    if t.starts_with("Diff in ") {
        return Some((Extent::Paragraph(30), false));
    }
    if t.starts_with("---- ") && (t.ends_with(" stdout ----") || t.ends_with(" stderr ----")) {
        return Some((Extent::TestOutput(60), false));
    }
    if (t.starts_with("test ") && t.ends_with(" ... FAILED"))
        || t.starts_with("test result: FAILED")
    {
        return Some((Extent::Lines(1), false));
    }
    if t.contains("panicked at") {
        return Some((Extent::Paragraph(8), false));
    }
    if t.contains(": error:") || t.contains(": fatal error:") {
        return Some((Extent::Lines(3), false));
    }
    if t.starts_with("CMake Error") {
        return Some((Extent::Indented(20), false));
    }
    if t.starts_with("Traceback (most recent call last)") {
        return Some((Extent::Traceback(40), false));
    }
    if (t.starts_with("make") || t.starts_with("gmake")) && t.contains(": ***") {
        return Some((Extent::Lines(1), false));
    }
    if t.starts_with("FAILED: ") {
        return Some((Extent::Lines(2), false));
    }
    if ["ERROR", "Error:", "fatal:", "FATAL"]
        .iter()
        .any(|p| t.starts_with(p))
    {
        return Some((Extent::Indented(10), false));
    }
    None
}

/// `error: ...`, `error[E0308]: ...`, `warning: ...`.
fn is_diagnostic(line: &str, word: &str) -> bool {
    line.strip_prefix(word)
        .is_some_and(|rest| rest.starts_with(':') || rest.starts_with('['))
}

/// A line the server writes between commands (`$ cargo test`, `-- passed`).
fn is_marker(line: &str) -> bool {
    line.starts_with("$ ") || line.starts_with("-- ")
}

fn indented(line: &str) -> bool {
    line.trim().is_empty() || line.starts_with(' ') || line.starts_with('\t')
}

/// Where the block that starts at `i` ends (exclusive), and how many of its lines to show.
fn extent(lines: &[&str], i: usize, kind: Extent) -> (usize, usize) {
    let mut end = i + 1;
    let within = |end: usize| end < lines.len() && end - i < 2000 && !is_marker(lines[end]);
    let max = match kind {
        Extent::Paragraph(max) => {
            while within(end)
                && !lines[end].trim().is_empty()
                && !is_diagnostic(lines[end], "error")
                && !is_diagnostic(lines[end], "warning")
            {
                end += 1;
            }
            max
        }
        Extent::Indented(max) | Extent::Traceback(max) => {
            while within(end) && indented(lines[end]) {
                end += 1;
            }
            if matches!(kind, Extent::Traceback(_)) && within(end) {
                end += 1;
            }
            while end > i + 1 && lines[end - 1].trim().is_empty() {
                end -= 1;
            }
            max
        }
        Extent::TestOutput(max) => {
            while within(end) && lines[end] != "failures:" && !lines[end].starts_with("---- ") {
                end += 1;
            }
            while end > i + 1 && lines[end - 1].trim().is_empty() {
                end -= 1;
            }
            max
        }
        Extent::Lines(n) => {
            end = (i + n).min(lines.len());
            n
        }
    };
    (end, max)
}

/// The errors and warnings in some output: each block once, errors first.
pub fn highlights(lines: &[&str]) -> Found {
    let mut errors = Vec::new();
    let mut warnings = Vec::new();
    let mut seen = HashSet::new();
    let mut i = 0;
    while i < lines.len() {
        let Some((kind, warning)) = starts(lines[i]) else {
            i += 1;
            continue;
        };
        let (end, max) = extent(lines, i, kind);
        let mut block: Vec<String> = lines[i..end.min(i + max)]
            .iter()
            .map(|l| l.to_string())
            .collect();
        if end - i > max {
            block.push(format!("    [{} more lines]", end - i - max));
        }
        let block_end = end;
        i = end;
        if seen.insert(block.join("\n")) {
            if warning {
                warnings.push((block, block_end));
            } else {
                errors.push((block, block_end));
            }
        }
    }
    let mut found = Found::default();
    for (block, end) in errors.into_iter().chain(warnings) {
        let gap = usize::from(!found.lines.is_empty());
        if found.lines.len() + gap + block.len() > HIGHLIGHT_LINES {
            found.omitted += block.len();
            continue;
        }
        if gap == 1 {
            found.lines.push(String::new());
        }
        found.lines.extend(block);
        found.end = found.end.max(end);
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(text: &str) -> Vec<String> {
        let lines: Vec<&str> = text.lines().collect();
        highlights(&lines).lines
    }

    #[test]
    fn compiler_errors_come_before_warnings() {
        let out = "\
   Compiling clipra-model v0.1.0
warning: unused variable: `x`
 --> crates/clipra-model/src/lib.rs:3:9
  |
3 |     let x = 1;
  |         ^ help: if this is intentional, prefix it with an underscore: `_x`

error[E0308]: mismatched types
 --> crates/clipra-model/src/lib.rs:9:5
  |
9 |     1u32
  |     ^^^^ expected `i64`, found `u32`

warning: `clipra-model` (lib) generated 1 warning
error: could not compile `clipra-model` (lib) due to 1 previous error; 1 warning emitted
";
        let got = found(out);
        assert_eq!(got[0], "error[E0308]: mismatched types");
        assert_eq!(got[4], "  |     ^^^^ expected `i64`, found `u32`");
        assert_eq!(got[5], "");
        assert!(got[6].starts_with("error: could not compile"));
        assert_eq!(got[8], "warning: unused variable: `x`");
        assert!(!got.iter().any(|l| l.contains("generated 1 warning")));
        assert!(!got.iter().any(|l| l.contains("Compiling")));
    }

    #[test]
    fn failed_tests_with_their_output() {
        let out = "\
running 2 tests
test maths::adds ... ok
test maths::rounds ... FAILED

failures:

---- maths::rounds stdout ----

thread 'maths::rounds' panicked at crates/clipra-model/src/maths.rs:40:9:
assertion `left == right` failed
  left: 3
 right: 4
note: run with `RUST_BACKTRACE=1` environment variable to display a backtrace


failures:
    maths::rounds

test result: FAILED. 1 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s

error: test failed, to rerun pass `-p clipra-model --lib`
";
        let got = found(out);
        assert_eq!(got[0], "test maths::rounds ... FAILED");
        assert_eq!(got[2], "---- maths::rounds stdout ----");
        assert!(got.iter().any(|l| l == " right: 4"));
        assert!(got.iter().any(|l| l.starts_with("test result: FAILED")));
        assert!(got.iter().any(|l| l.starts_with("error: test failed")));
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(
            test_totals(&lines),
            Some(Totals {
                passed: 1,
                failed: 1,
                runs: 1,
                ..Totals::default()
            })
        );
    }

    #[test]
    fn totals_add_up() {
        let lines = [
            "test result: ok. 12 passed; 0 failed; 2 ignored; 0 measured; 0 filtered out; finished in 0.10s",
            "test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 30 filtered out; finished in 0.00s",
            "running 0 tests",
        ];
        let totals = test_totals(&lines).unwrap();
        assert_eq!(
            totals,
            Totals {
                passed: 12,
                ignored: 2,
                filtered: 30,
                runs: 2,
                ..Totals::default()
            }
        );
        assert_eq!(
            totals.to_string(),
            "12 passed, 0 failed, 2 ignored, 30 filtered out (2 test runs)"
        );
        assert_eq!(test_totals(&["Compiling"]), None);
    }

    #[test]
    fn other_tools() {
        let out = "\
Diff in /src/crates/clipra/src/main.rs:12:
-    let x=1;
+    let x = 1;

-- Configuring incomplete
CMake Error at CMakeLists.txt:10 (find_package):
  Could not find a package configuration file provided by \"Vulkan\".

-- Build files have been written
ERROR: dav1d >= 1.0.0 not found using pkg-config
src/whisper.cpp:12:10: fatal error: ggml.h: No such file or directory
   12 | #include \"ggml.h\"
      |          ^~~~~~~~
compilation terminated.
make[2]: *** [Makefile:10: all] Error 1
Traceback (most recent call last):
  File \"convert.py\", line 3, in <module>
    import onnx
ModuleNotFoundError: No module named 'onnx'
$ cargo xtask models
";
        let got = found(out);
        assert!(got.contains(&"+    let x = 1;".to_string()));
        assert!(
            got.iter()
                .any(|l| l.starts_with("  Could not find a package"))
        );
        assert!(got.iter().any(|l| l.starts_with("ERROR: dav1d")));
        assert!(got.iter().any(|l| l.contains("fatal error: ggml.h")));
        assert!(got.iter().any(|l| l.starts_with("make[2]: ***")));
        assert!(got.iter().any(|l| l.starts_with("ModuleNotFoundError")));
        assert!(!got.iter().any(|l| l.contains("Build files")));
        assert!(!got.iter().any(|l| l.contains("compilation terminated")));
    }

    #[test]
    fn long_and_repeated_blocks() {
        let mut lines = vec!["error: big"];
        lines.extend(std::iter::repeat_n("  detail", 100));
        lines.push("");
        lines.extend(["warning: twice", "", "warning: twice", ""]);
        let found = highlights(&lines);
        assert_eq!(found.lines[60], "    [41 more lines]");
        assert_eq!(
            found
                .lines
                .iter()
                .filter(|l| l.as_str() == "warning: twice")
                .count(),
            1
        );
        let many: Vec<String> = (0..200).map(|i| format!("error: number {i}")).collect();
        let many: Vec<&str> = many.iter().map(String::as_str).collect();
        let found = highlights(&many);
        assert!(found.lines.len() <= HIGHLIGHT_LINES);
        assert!(found.omitted > 0);
    }

    #[test]
    fn durations_and_clipping() {
        assert_eq!(duration(Duration::from_secs(5)), "5s");
        assert_eq!(duration(Duration::from_secs(192)), "3m 12s");
        assert_eq!(duration(Duration::from_secs(3725)), "1h 2m");
        assert_eq!(clip("abcdef", 3), "abc [...]");
        assert_eq!(clip("żółw", 4), "żółw");
    }
}
