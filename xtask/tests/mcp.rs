//! `cargo xtask mcp` over its standard input and output, as an MCP client talks to it: the
//! handshake, the tool list, a job that passes and one that fails, the job tools, a misspelt
//! argument, an unknown tool and a cancelled call.

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

struct Client {
    server: Child,
    stdin: Option<ChildStdin>,
    messages: Receiver<Value>,
    next_id: u64,
}

impl Client {
    fn start() -> Self {
        Self::start_with(Command::new(env!("CARGO_BIN_EXE_xtask")))
    }

    fn start_with(mut command: Command) -> Self {
        let mut server = command
            .args(["mcp", "--wait", "120"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("start the server");
        let stdout = server.stdout.take().unwrap();
        let (sender, messages) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                let message: Value = serde_json::from_str(&line)
                    .unwrap_or_else(|e| panic!("stdout carries JSON-RPC only: {e}: {line}"));
                if sender.send(message).is_err() {
                    break;
                }
            }
        });
        let stdin = server.stdin.take();
        Self {
            server,
            stdin,
            messages,
            next_id: 0,
        }
    }

    fn send(&mut self, message: &Value) {
        let stdin = self.stdin.as_mut().unwrap();
        writeln!(stdin, "{message}").unwrap();
        stdin.flush().unwrap();
    }

    fn post(&mut self, method: &str, params: Value) -> u64 {
        self.next_id += 1;
        let id = self.next_id;
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        id
    }

    /// The answer to request `id`, skipping notifications.
    fn answer(&mut self, id: u64) -> Value {
        loop {
            let message = self
                .messages
                .recv_timeout(Duration::from_secs(120))
                .expect("an answer within two minutes");
            if message["id"] == id {
                return message;
            }
        }
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.post(method, params);
        self.answer(id)
    }

    /// A tool's text and whether it is an error.
    fn call(&mut self, tool: &str, arguments: Value) -> (String, bool) {
        let answer = self.request("tools/call", json!({"name": tool, "arguments": arguments}));
        let result = &answer["result"];
        let text = result["content"][0]["text"]
            .as_str()
            .unwrap_or_else(|| panic!("a text result: {answer}"))
            .to_string();
        (text, result["isError"].as_bool().unwrap())
    }
}

#[test]
fn serves_the_tasks() {
    let mut client = Client::start();

    let init = client.request(
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": {"name": "test", "version": "1"},
        }),
    );
    let result = &init["result"];
    assert_eq!(result["protocolVersion"], "2025-06-18");
    assert!(result["capabilities"]["tools"].is_object());
    assert!(
        result["instructions"]
            .as_str()
            .unwrap()
            .contains("job_wait")
    );
    client.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));

    let list = client.request("tools/list", json!({}));
    let tools = list["result"]["tools"].as_array().unwrap();
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    for name in [
        "environment",
        "build",
        "run",
        "test",
        "fmt",
        "lint",
        "deny",
        "check",
        "clean",
        "theme",
        "ffmpeg",
        "package",
        "desktop",
        "flatpak_sources",
        "licenses",
        "budgets",
        "onnxruntime",
        "models",
        "validate_packaging",
        "flatpak_build",
        "flatpak_lint",
        "cargo",
        "xtask",
        "job_list",
        "job_wait",
        "job_log",
        "job_cancel",
    ] {
        assert!(names.contains(&name), "{name} is listed");
    }
    for tool in tools {
        assert_eq!(tool["inputSchema"]["type"], "object", "{tool}");
        assert!(tool["description"].as_str().is_some_and(|d| !d.is_empty()));
    }

    let (text, is_error) = client.call("environment", json!({}));
    assert!(!is_error, "{text}");
    assert!(text.contains("Programs found"), "{text}");

    let (text, is_error) = client.call("cargo", json!({"args": ["--version"]}));
    assert!(!is_error, "{text}");
    assert!(text.starts_with("cargo: passed after "), "{text}");
    assert!(text.contains("passed   cargo --version"), "{text}");
    let job = job_id(&text);

    let (text, is_error) = client.call("cargo", json!({"args": ["no-such-command-xyz"]}));
    assert!(is_error, "{text}");
    assert!(
        text.contains("FAILED   cargo no-such-command-xyz"),
        "{text}"
    );
    assert!(text.contains("error: no such command"), "{text}");

    let (text, _) = client.call("job_log", json!({"id": job}));
    assert!(text.contains("$ cargo --version"), "{text}");
    assert!(text.contains("cargo 1."), "{text}");
    let (text, _) = client.call("job_log", json!({"id": job, "grep": "CARGO 1"}));
    assert_eq!(text.lines().filter(|l| l.contains("cargo 1.")).count(), 1);

    let (text, _) = client.call("job_list", json!({}));
    assert!(text.contains(&format!("job {job} cargo: passed")), "{text}");
    let (text, is_error) = client.call("job_wait", json!({"id": job}));
    assert!(!is_error && text.starts_with("cargo: passed"), "{text}");

    let (text, is_error) = client.call("build", json!({"relase": true}));
    assert!(is_error);
    assert!(text.contains("unknown argument `relase`"), "{text}");
    let (text, is_error) = client.call("job_wait", json!({"id": 999}));
    assert!(is_error);
    assert!(text.contains("no job 999"), "{text}");

    let unknown = client.request("tools/call", json!({"name": "nope", "arguments": {}}));
    assert_eq!(unknown["error"]["code"], -32602);
    let missing = client.request("resources/list", json!({}));
    assert_eq!(missing["error"]["code"], -32601);
    assert!(client.request("ping", json!({}))["result"].is_object());

    drop(client.stdin.take());
    assert!(client.server.wait().unwrap().success());
}

/// A cancelled call gets no answer, and the job it started stops with everything it started.
/// The job is `cargo mcpsleep`: Cargo runs `cargo-mcpsleep` from `PATH`, a script that sleeps.
#[cfg(unix)]
#[test]
fn a_cancelled_call_stops_its_job() {
    use std::os::unix::fs::PermissionsExt;

    let bin = std::env::temp_dir().join(format!("clipra-mcp-bin-{}", std::process::id()));
    std::fs::create_dir_all(&bin).unwrap();
    let script = bin.join("cargo-mcpsleep");
    std::fs::write(&script, "#!/bin/sh\necho sleeping\nsleep 120\n").unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = std::env::join_paths(std::iter::once(bin.clone()).chain(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    )))
    .unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_xtask"));
    command.env("PATH", path);
    let mut client = Client::start_with(command);
    client.request("initialize", json!({"protocolVersion": "2025-06-18"}));

    let id = client.post(
        "tools/call",
        json!({"name": "cargo", "arguments": {"args": ["mcpsleep"]}, "_meta": {"progressToken": 7}}),
    );
    let begun = Instant::now();
    loop {
        let (text, _) = client.call("job_log", json!({"id": 1}));
        if text.contains("sleeping") {
            break;
        }
        assert!(begun.elapsed() < Duration::from_secs(60), "{text}");
        thread::sleep(Duration::from_millis(100));
    }
    client.send(&json!({
        "jsonrpc": "2.0",
        "method": "notifications/cancelled",
        "params": {"requestId": id, "reason": "test"},
    }));
    let begun = Instant::now();
    loop {
        let (text, _) = client.call("job_list", json!({}));
        if text.contains("job 1 cargo: cancelled") {
            break;
        }
        assert!(begun.elapsed() < Duration::from_secs(20), "{text}");
        thread::sleep(Duration::from_millis(100));
    }
    drop(client.stdin.take());
    assert!(client.server.wait().unwrap().success());
    while let Ok(message) = client.messages.try_recv() {
        assert_ne!(message["id"], id, "a cancelled call is not answered");
    }
    let _ = std::fs::remove_dir_all(bin);
}

/// The job id in the first line of a report: `tool: passed after 1s (job 3)`.
fn job_id(report: &str) -> u64 {
    let first = report.lines().next().unwrap();
    let start = first.rfind("(job ").unwrap() + 5;
    first[start..first.len() - 1].parse().unwrap()
}
