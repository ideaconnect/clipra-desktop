//! `clipra --mcp`: the Model Context Protocol server on standard input and output (JSON-RPC 2.0,
//! one message per line), offering the tools of [`crate::tools`] through the [`Router`].
//!
//! Standard output carries nothing but protocol messages; the app's logs go to standard error.
//! Each tool call runs on a thread of its own, so pings, cancellations and other calls are
//! answered meanwhile. When the client closes standard input, headless jobs stop and the
//! project open headless is saved.

use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use clipra_platform::AppDirs;
use serde_json::{Value, json};

use crate::router::Router;
use crate::tools;

/// The protocol versions this server speaks, newest first.
const PROTOCOL_VERSIONS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

/// What the agent is told about the server when it connects.
const INSTRUCTIONS: &str = "\
Clipra is a video editor that runs on this machine; these tools edit with it as a person would, \
through the same commands as its buttons. Nothing is uploaded: media, transcripts and edits stay \
on the machine (the AI features run locally).

Where the tools act: in the open Clipra window when there is one (the user sees every edit and \
can undo it there, and may be editing too), otherwise headless on the same project library. \
status says which; open_window opens the window with the open project.

How to work:
- status first, then list_projects and open_project, or create_project (with files to import).
- get_project shows the layers bottom up (L1 first; higher layers cover lower ones) and every \
clip with its id. Times are microseconds on the timeline (1 s = 1000000). Any content goes on any \
layer; layers only hide, mute and lock, everything else is set per clip.
- Edit with the timeline tools (add_clip, move_clip, trim_clip, split_clip, delete_clips, \
set_speed, cut_ranges, ...), the look tools (update_clip for transform, opacity, blend, effects, \
mask, color, audio, text, animation; set_filter, set_transition, add_text) and the caption tools \
(auto_captions, translate_captions, edit_by_text with get_transcript). list_catalog gives the ids \
they take.
- Each edit is one undo step; an edit the editor refuses (a locked layer, an overlap) changes \
nothing and says why. undo takes back the last edit.
- render_frame shows the result as a picture: look before and after a change.
- export writes an MP4 from the original media. Long work (export, auto_captions, \
translate_captions, download_model) runs as a job: a call waits wait_seconds, then job_wait \
waits again and job_cancel stops it.
- AI models are downloaded only when you ask (list_models, download_model).";

pub struct Server {
    router: Router,
    out: Mutex<Box<dyn Write + Send>>,
    /// The calls in progress, by request id, with their stop flags.
    calls: Mutex<HashMap<String, Arc<AtomicBool>>>,
}

/// Serves MCP on standard input and output until the client closes it. `window_allowed`
/// `false` (`--headless`) never uses or opens the window.
pub fn run_stdio(dirs: AppDirs, window_allowed: bool) {
    log::info!(
        "clipra --mcp: {} tools on stdio{}",
        tools::catalog().len(),
        if window_allowed { "" } else { ", headless" }
    );
    serve(
        std::io::stdin().lock(),
        Box::new(std::io::stdout()),
        Router::new(dirs, window_allowed),
    );
}

/// Serves MCP messages read from `input`, answering on `output`, until `input` ends.
pub fn serve(input: impl BufRead, output: Box<dyn Write + Send>, router: Router) {
    let server = Arc::new(Server {
        router,
        out: Mutex::new(output),
        calls: Mutex::new(HashMap::new()),
    });
    for line in input.lines() {
        let Ok(line) = line else { break };
        if !line.trim().is_empty() {
            server.receive(&line);
        }
    }
    server.router.shutdown();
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
            "initialize" => self.reply(id, initialize(&params)),
            "ping" => self.reply(id, json!({})),
            "tools/list" => self.reply(id, tools::list()),
            "tools/call" => self.call(id, params),
            _ => self.fail(id, -32601, &format!("method not found: {method}")),
        }
    }

    fn notification(&self, method: &str, params: &Value) {
        if method == "notifications/cancelled"
            && let Some(id) = params.get("requestId")
        {
            let calls = self.calls.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(stop) = calls.get(&id.to_string()) {
                stop.store(true, Ordering::Relaxed);
            }
        }
    }

    fn call(self: &Arc<Self>, id: Value, params: Value) {
        let key = id.to_string();
        let stop = Arc::new(AtomicBool::new(false));
        self.calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(key.clone(), stop.clone());
        let server = Arc::clone(self);
        let spawned = std::thread::Builder::new()
            .name("mcp call".into())
            .spawn(move || {
                let name = params
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let token = params.get("_meta").and_then(|m| m.get("progressToken"));
                let progress = |p: Option<f64>, note: &str| {
                    if let Some(token) = token {
                        let mut notification = json!({
                            "jsonrpc": "2.0",
                            "method": "notifications/progress",
                            "params": {"progressToken": token, "progress": p.unwrap_or(0.0)},
                        });
                        if p.is_some() {
                            notification["params"]["total"] = json!(1.0);
                        }
                        if !note.is_empty() {
                            notification["params"]["message"] = json!(note);
                        }
                        server.send(&notification);
                    }
                };
                let result = server
                    .router
                    .call(name, params.get("arguments"), &progress, &stop);
                server
                    .calls
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .remove(&key);
                // A cancelled request gets no answer.
                if !stop.load(Ordering::Relaxed) {
                    server.reply(id, result.to_mcp());
                }
            });
        if let Err(e) = spawned {
            log::error!("can't run a tool call: {e}");
        }
    }
}

fn initialize(params: &Value) -> Value {
    let asked = params.get("protocolVersion").and_then(Value::as_str);
    let version = asked
        .filter(|v| PROTOCOL_VERSIONS.contains(v))
        .unwrap_or(PROTOCOL_VERSIONS[0]);
    json!({
        "protocolVersion": version,
        "capabilities": {"tools": {"listChanged": false}},
        "serverInfo": {
            "name": "clipra",
            "title": "Clipra",
            "version": env!("CARGO_PKG_VERSION"),
        },
        "instructions": INSTRUCTIONS,
    })
}

#[cfg(test)]
mod tests {
    use std::io::{BufReader, Read};
    use std::time::{Duration, Instant};

    use super::*;

    /// What the server wrote, shared with the test.
    #[derive(Clone, Default)]
    struct Output(Arc<Mutex<Vec<u8>>>);

    impl Write for Output {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl Output {
        /// The answers so far, by request id.
        fn answers(&self) -> HashMap<u64, Value> {
            let text = String::from_utf8(self.0.lock().unwrap().clone()).unwrap();
            text.lines()
                .filter_map(|l| serde_json::from_str::<Value>(l).ok())
                .filter_map(|m| Some((m.get("id")?.as_u64()?, m)))
                .collect()
        }

        fn wait_for(&self, id: u64) -> Value {
            let started = Instant::now();
            loop {
                if let Some(answer) = self.answers().remove(&id) {
                    return answer;
                }
                assert!(
                    started.elapsed() < Duration::from_secs(30),
                    "no answer to {id}"
                );
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }

    #[test]
    fn an_agent_lists_the_tools_and_makes_a_project() {
        let root = std::env::temp_dir().join(format!("clipra-mcp-{}", std::process::id()));
        let dirs = AppDirs::under(&root);
        dirs.create().unwrap();
        let (reader, mut writer) = std::io::pipe().unwrap();
        let output = Output::default();
        let out = output.clone();
        let server = std::thread::spawn(move || {
            serve(
                BufReader::new(reader),
                Box::new(out),
                Router::new(dirs, false),
            );
        });
        let mut ask = |message: Value| {
            writeln!(writer, "{message}").unwrap();
        };
        ask(json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": {"protocolVersion": "2025-06-18", "capabilities": {},
                "clientInfo": {"name": "test", "version": "1"}}}));
        let init = output.wait_for(1);
        assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
        assert_eq!(init["result"]["serverInfo"]["name"], "clipra");
        ask(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
        ask(json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}));
        let tools = output.wait_for(2);
        let names: Vec<&str> = tools["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert!(names.contains(&"create_project") && names.contains(&"render_frame"));
        ask(json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call",
            "params": {"name": "create_project", "arguments": {"name": "From an agent",
                "aspect_ratio": "16:9"}}}));
        let created = output.wait_for(3);
        assert_eq!(created["result"]["isError"], false, "{created}");
        ask(json!({"jsonrpc": "2.0", "id": 4, "method": "tools/call",
            "params": {"name": "status", "arguments": {}}}));
        let status = output.wait_for(4);
        let text = status["result"]["content"][0]["text"].as_str().unwrap();
        let status: Value = serde_json::from_str(text).unwrap();
        assert_eq!(status["mode"], "headless");
        assert_eq!(status["project"]["name"], "From an agent");
        assert_eq!(status["project"]["format"]["output"]["width"], 1920);
        ask(json!({"jsonrpc": "2.0", "id": 5, "method": "nothing/here"}));
        assert_eq!(output.wait_for(5)["error"]["code"], -32601);
        drop(ask);
        drop(writer);
        server.join().unwrap();
        // The project open when the agent left was saved.
        let mut saved = String::new();
        std::fs::File::open(
            std::fs::read_dir(AppDirs::under(&root).projects())
                .unwrap()
                .next()
                .unwrap()
                .unwrap()
                .path()
                .join("project.json"),
        )
        .unwrap()
        .read_to_string(&mut saved)
        .unwrap();
        assert!(saved.contains("From an agent"));
        std::fs::remove_dir_all(root).ok();
    }
}
