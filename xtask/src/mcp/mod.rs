//! `cargo xtask mcp`: the developer tasks as a Model Context Protocol server, so that an AI agent
//! can build, test, check, package and benchmark Clipra Desktop (docs/agents/mcp.md).
//!
//! It speaks JSON-RPC 2.0 over standard input and output, one message per line (the MCP stdio
//! transport), and offers tools only. Every task runs as a job (`jobs.rs`); stdout carries
//! nothing but protocol messages, and the server's own notes go to stderr. A tool call runs on a
//! thread of its own, so that `job_wait`, `job_log` and cancellations are answered while a
//! build runs. When the client closes standard input, the running jobs are stopped.

mod environment;
mod jobs;
mod params;
mod report;
mod tools;

use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result};
use serde_json::{Value, json};

use crate::util::{self, Args};
use jobs::{Jobs, Watch};
use tools::{Ctx, Tool};

/// How long a call waits for its job by default, in seconds: under the one-minute tool timeout
/// some clients have. `--wait` sets another.
const DEFAULT_WAIT: u64 = 50;

/// The protocol versions this server speaks, newest first.
const PROTOCOL_VERSIONS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

pub fn task(mut args: Args) -> Result<()> {
    let wait = match args.value("--wait")? {
        Some(seconds) => seconds
            .parse()
            .context("--wait takes a number of seconds")?,
        None => DEFAULT_WAIT,
    };
    args.finish()?;
    let server = Arc::new(Server {
        jobs: Jobs::new(&util::root()),
        tools: tools::catalog(),
        default_wait: wait,
        out: Mutex::new(std::io::stdout()),
        calls: Mutex::new(HashMap::new()),
    });
    eprintln!(
        "clipra mcp: {} tools for {} on stdio",
        server.tools.len(),
        server.jobs.root().display()
    );
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else {
            break;
        };
        if !line.trim().is_empty() {
            server.receive(&line);
        }
    }
    server.jobs.stop_all(Duration::from_secs(6));
    Ok(())
}

struct Server {
    jobs: Jobs,
    tools: Vec<Tool>,
    default_wait: u64,
    out: Mutex<std::io::Stdout>,
    /// The tool calls in progress, by request id, with their cancellation flags.
    calls: Mutex<HashMap<String, Arc<AtomicBool>>>,
}

impl Server {
    fn send(&self, message: &Value) {
        let mut out = self.out.lock().unwrap_or_else(PoisonError::into_inner);
        let _ = serde_json::to_writer(&mut *out, message);
        let _ = out.write_all(b"\n");
        let _ = out.flush();
    }

    fn reply(&self, id: Value, result: Value) {
        self.send(&json!({"jsonrpc": "2.0", "id": id, "result": result}));
    }

    fn fail(&self, id: Value, code: i64, message: &str) {
        self.send(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": {"code": code, "message": message},
        }));
    }

    fn receive(self: &Arc<Self>, line: &str) {
        match serde_json::from_str::<Value>(line) {
            Ok(Value::Array(batch)) => {
                for message in batch {
                    self.dispatch(message);
                }
            }
            Ok(message) => self.dispatch(message),
            Err(e) => self.fail(Value::Null, -32700, &format!("parse error: {e}")),
        }
    }

    fn dispatch(self: &Arc<Self>, message: Value) {
        let Some(method) = message.get("method").and_then(Value::as_str) else {
            // A response: this server sends no requests.
            return;
        };
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        let Some(id) = message.get("id").cloned() else {
            self.notification(method, &params);
            return;
        };
        match method {
            "initialize" => self.reply(id, self.initialize(&params)),
            "ping" => self.reply(id, json!({})),
            "tools/list" => self.reply(id, tools::list(&self.tools, self.default_wait)),
            "tools/call" => self.call(id, params),
            _ => self.fail(id, -32601, &format!("method not found: {method}")),
        }
    }

    fn notification(&self, method: &str, params: &Value) {
        if method == "notifications/cancelled"
            && let Some(id) = params.get("requestId")
        {
            let calls = self.calls.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(cancelled) = calls.get(&id.to_string()) {
                cancelled.store(true, Ordering::Relaxed);
            }
        }
    }

    fn initialize(&self, params: &Value) -> Value {
        let asked = params.get("protocolVersion").and_then(Value::as_str);
        let version = asked
            .filter(|v| PROTOCOL_VERSIONS.contains(v))
            .unwrap_or(PROTOCOL_VERSIONS[0]);
        json!({
            "protocolVersion": version,
            "capabilities": {"tools": {"listChanged": false}},
            "serverInfo": {
                "name": "clipra-xtask",
                "title": "Clipra Desktop developer tasks",
                "version": env!("CARGO_PKG_VERSION"),
            },
            "instructions": instructions(self.default_wait),
        })
    }

    fn call(self: &Arc<Self>, id: Value, params: Value) {
        let key = id.to_string();
        let cancelled = Arc::new(AtomicBool::new(false));
        self.calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(key.clone(), Arc::clone(&cancelled));
        let server = Arc::clone(self);
        thread::spawn(move || {
            let name = params
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let watch = CallWatch {
                server: &server,
                cancelled: &cancelled,
                token: params.get("_meta").and_then(|m| m.get("progressToken")),
            };
            let ctx = Ctx {
                jobs: &server.jobs,
                default_wait: server.default_wait,
                watch: &watch,
            };
            let reply = catch_unwind(AssertUnwindSafe(|| {
                tools::call(&server.tools, name, params.get("arguments"), &ctx)
            }));
            server
                .calls
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&key);
            if cancelled.load(Ordering::Relaxed) {
                // A cancelled request gets no answer.
                return;
            }
            match reply {
                Ok(Some(reply)) => server.reply(
                    id,
                    json!({
                        "content": [{"type": "text", "text": reply.text}],
                        "isError": reply.is_error,
                    }),
                ),
                Ok(None) => server.fail(id, -32602, &format!("unknown tool: {name}")),
                Err(_) => server.fail(id, -32603, &format!("the {name} tool failed unexpectedly")),
            }
        });
    }
}

/// A tool call as its job sees it: cancelled by the client, and reporting progress when the
/// client asked for it.
struct CallWatch<'a> {
    server: &'a Server,
    cancelled: &'a AtomicBool,
    token: Option<&'a Value>,
}

impl Watch for CallWatch<'_> {
    fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    fn progress(&self, seconds: u64, message: &str) {
        if let Some(token) = self.token {
            self.server.send(&json!({
                "jsonrpc": "2.0",
                "method": "notifications/progress",
                "params": {"progressToken": token, "progress": seconds, "message": message},
            }));
        }
    }
}

/// What the client tells its model about this server.
fn instructions(wait: u64) -> String {
    format!(
        "Clipra Desktop's developer tasks (the Makefile and cargo xtask), run in the repository \
root.

Every task runs as a job. A call waits up to wait_seconds (default {wait}) and answers with the \
outcome: each command and its exit status, the errors and warnings in the output (rustc, clippy, \
rustfmt, the tests, cargo deny, CMake, make), the test totals and the last lines. A job still \
running then keeps running: job_wait waits again, job_log reads its output (tail, a range or \
grep), job_cancel stops it with everything it started. Cancelling a call stops the job it \
started. The full output of each job is in its log file under target/mcp/logs.

- environment first: what is installed and built, and which tools need what is missing.
- Everyday: build, run (the app, until it is closed), test (narrow it with packages, test, \
filter), fmt, lint.
- Before a pull request: check runs what CI runs (format, clippy, the licenses list, the tests, \
cargo deny); then repeat only what failed.
- Without a usable GPU: test or check with software_gpu.
- Long tasks: ffmpeg (minutes), onnxruntime (about half an hour), package, budgets, models, \
flatpak_build. Start them with a long wait_seconds, or with 0 and job_wait later.
- A release (docs/release/publishing.md): bump the version and add the metainfo release entry, \
flatpak_sources when Cargo.lock changed, check with release, package, flatpak_build, \
flatpak_lint. Signing and pushing the tag and publishing the release stay with a person.
- Anything else: cargo and xtask take raw arguments."
    )
}
