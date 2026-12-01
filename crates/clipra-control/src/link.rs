//! The channel between the agent's bridge (`clipra --mcp`) and the open window: tool calls go
//! to the window and run there, on its host, and their progress and results come back.
//!
//! One JSON object per line, over the platform's control socket (`clipra_platform::control`):
//!
//! ```text
//! window -> bridge, once:  {"hello": {"app": "Clipra", "version": "0.1.0", "protocol": 1}}
//! bridge -> window:        {"id": 7, "tool": "add_clip", "arguments": {...}}
//!                          {"id": 7, "cancel": true}
//! window -> bridge:        {"id": 7, "progress": 0.4, "message": "..."}   (any number)
//!                          {"id": 7, "result": {"content": [...], "isError": false}}
//! ```

use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use clipra_platform::{ControlListener, ControlStream, connect_control};
use serde_json::{Value, json};

use crate::host::Host;
use crate::jobs::Jobs;
use crate::tools::{self, ToolResult};

/// The protocol's version: a bridge refuses a window that speaks another.
pub const PROTOCOL: u64 = 1;

/// How long a cancelled call waits for the window's last word.
const CANCEL_GRACE: Duration = Duration::from_secs(5);

fn send(writer: &Mutex<ControlStream>, message: &Value) -> io::Result<()> {
    let mut line = serde_json::to_vec(message).map_err(io::Error::other)?;
    line.push(b'\n');
    let mut writer = writer.lock().unwrap_or_else(PoisonError::into_inner);
    writer.write_all(&line)?;
    writer.flush()
}

// The window's end.

/// Serves the bridges that connect to `listener`, each call on a thread of its own, on `host`.
/// Runs until the process ends.
pub fn serve(
    listener: ControlListener,
    host: Arc<dyn Host>,
    jobs: Arc<Jobs>,
) -> io::Result<JoinHandle<()>> {
    std::thread::Builder::new()
        .name("agent control".into())
        .spawn(move || {
            loop {
                match listener.accept() {
                    Ok(stream) => {
                        let (host, jobs) = (host.clone(), jobs.clone());
                        let spawned =
                            std::thread::Builder::new()
                                .name("agent".into())
                                .spawn(move || {
                                    if let Err(e) = connection(stream, host, jobs) {
                                        log::debug!("agent connection ended: {e}");
                                    }
                                });
                        if let Err(e) = spawned {
                            log::warn!("can't serve an agent: {e}");
                        }
                    }
                    Err(e) => {
                        log::warn!("agent control stopped: {e}");
                        return;
                    }
                }
            }
        })
}

fn connection(stream: ControlStream, host: Arc<dyn Host>, jobs: Arc<Jobs>) -> io::Result<()> {
    let writer = Arc::new(Mutex::new(stream.try_clone()?));
    send(
        &writer,
        &json!({"hello": {
            "app": "Clipra",
            "version": env!("CARGO_PKG_VERSION"),
            "protocol": PROTOCOL,
        }}),
    )?;
    log::info!("an AI agent connected");
    let calls: Arc<Mutex<HashMap<u64, Arc<AtomicBool>>>> = Arc::default();
    for line in BufReader::new(stream).lines() {
        let line = line?;
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            log::warn!("agent sent something that is not JSON");
            continue;
        };
        let Some(id) = message.get("id").and_then(Value::as_u64) else {
            continue;
        };
        if message.get("cancel").is_some() {
            if let Some(stop) = calls
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get(&id)
            {
                stop.store(true, Ordering::Relaxed);
            }
            continue;
        }
        let tool = message
            .get("tool")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let arguments = message.get("arguments").cloned();
        let stop = Arc::new(AtomicBool::new(false));
        calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id, stop.clone());
        let (call_writer, host, jobs, calls) =
            (writer.clone(), host.clone(), jobs.clone(), calls.clone());
        let spawned = std::thread::Builder::new()
            .name(format!("agent {tool}"))
            .spawn(move || {
                let writer = call_writer;
                let progress = |p: Option<f64>, note: &str| {
                    send(&writer, &json!({"id": id, "progress": p, "message": note})).ok();
                };
                let result = tools::call(&host, &jobs, &tool, arguments.as_ref(), &progress, &stop);
                calls
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .remove(&id);
                send(&writer, &json!({"id": id, "result": result.to_mcp()})).ok();
            });
        if let Err(e) = spawned {
            let result = ToolResult::error(format!("The window couldn't run the call: {e}"));
            send(&writer, &json!({"id": id, "result": result.to_mcp()}))?;
        }
    }
    // The bridge went away: calls still waiting stop waiting (their jobs go on).
    for stop in calls
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .values()
    {
        stop.store(true, Ordering::Relaxed);
    }
    log::info!("the AI agent disconnected");
    Ok(())
}

// The bridge's end.

enum Incoming {
    Progress(Option<f64>, String),
    Result(ToolResult),
}

/// The window closed (or the link broke) before the call was answered.
#[derive(Debug)]
pub struct LinkClosed;

/// A connection to the open window.
pub struct WindowLink {
    writer: Mutex<ControlStream>,
    pending: Arc<Mutex<HashMap<u64, Sender<Incoming>>>>,
    next: AtomicU64,
    alive: Arc<AtomicBool>,
    /// The window's Clipra version.
    pub version: String,
}

impl WindowLink {
    /// Connects to the open window; fails at once when there is none.
    pub fn connect() -> io::Result<Arc<Self>> {
        let stream = connect_control()?;
        let mut reader = BufReader::new(stream.try_clone()?);
        let mut hello = String::new();
        reader.read_line(&mut hello)?;
        let hello: Value = serde_json::from_str(&hello).map_err(io::Error::other)?;
        let protocol = hello["hello"]["protocol"].as_u64();
        if protocol != Some(PROTOCOL) {
            return Err(io::Error::other(format!(
                "the Clipra window speaks control protocol {protocol:?}, this bridge {PROTOCOL}: \
                 update both to the same Clipra"
            )));
        }
        let link = Arc::new(Self {
            writer: Mutex::new(stream),
            pending: Arc::default(),
            next: AtomicU64::new(1),
            alive: Arc::new(AtomicBool::new(true)),
            version: hello["hello"]["version"]
                .as_str()
                .unwrap_or_default()
                .to_string(),
        });
        let (pending, alive) = (link.pending.clone(), link.alive.clone());
        std::thread::Builder::new()
            .name("window link".into())
            .spawn(move || {
                for line in reader.lines() {
                    let Ok(line) = line else { break };
                    let Ok(message) = serde_json::from_str::<Value>(&line) else {
                        continue;
                    };
                    let Some(id) = message.get("id").and_then(Value::as_u64) else {
                        continue;
                    };
                    let mut pending = pending.lock().unwrap_or_else(PoisonError::into_inner);
                    if let Some(result) = message.get("result") {
                        if let Some(tx) = pending.remove(&id) {
                            tx.send(Incoming::Result(ToolResult::from_mcp(result))).ok();
                        }
                    } else if let Some(tx) = pending.get(&id) {
                        let p = message.get("progress").and_then(Value::as_f64);
                        let note = message["message"].as_str().unwrap_or_default().to_string();
                        tx.send(Incoming::Progress(p, note)).ok();
                    }
                }
                alive.store(false, Ordering::Relaxed);
                // Waiting calls learn the window is gone.
                pending
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .clear();
            })?;
        Ok(link)
    }

    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Relaxed)
    }

    /// Runs `tool` in the window: progress goes to `progress`; setting `stop` asks the window
    /// to stop waiting.
    pub fn call(
        &self,
        tool: &str,
        arguments: Option<&Value>,
        progress: &dyn Fn(Option<f64>, &str),
        stop: &AtomicBool,
    ) -> Result<ToolResult, LinkClosed> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (tx, rx): (Sender<Incoming>, Receiver<Incoming>) = channel();
        self.pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id, tx);
        let request = json!({"id": id, "tool": tool, "arguments": arguments});
        if send(&self.writer, &request).is_err() || !self.is_alive() {
            self.alive.store(false, Ordering::Relaxed);
            return Err(LinkClosed);
        }
        let mut cancelled_at: Option<Instant> = None;
        loop {
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(Incoming::Progress(p, note)) => progress(p, &note),
                Ok(Incoming::Result(result)) => return Ok(result),
                Err(RecvTimeoutError::Disconnected) => return Err(LinkClosed),
                Err(RecvTimeoutError::Timeout) => {
                    if stop.load(Ordering::Relaxed) {
                        match cancelled_at {
                            None => {
                                cancelled_at = Some(Instant::now());
                                send(&self.writer, &json!({"id": id, "cancel": true})).ok();
                            }
                            Some(at) if at.elapsed() > CANCEL_GRACE => {
                                self.pending
                                    .lock()
                                    .unwrap_or_else(PoisonError::into_inner)
                                    .remove(&id);
                                return Ok(ToolResult::error("Cancelled."));
                            }
                            Some(_) => {}
                        }
                    }
                }
            }
        }
    }
}
