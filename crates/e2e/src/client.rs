//! Plays Zeron: spawns harness-agent.exe and talks ACP (JSON-RPC, one JSON
//! object per line) over its stdin/stdout.
//!
//! Every wait has a hard timeout. When a test fails, the full transcript
//! (both directions plus the agent's stderr) is printed as the `Agent` drops.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// Default wait for ordinary requests.
pub const RESPONSE_TIMEOUT: Duration = Duration::from_secs(20);
/// Default wait for a whole prompt turn.
pub const PROMPT_TIMEOUT: Duration = Duration::from_secs(60);

/// How `session/request_permission` is answered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Permission {
    /// Pick the option of kind `allow_once`.
    AllowOnce,
    /// Pick the option of kind `allow_always`.
    AllowAlways,
    /// Pick the option of kind `reject_once`.
    Reject,
    /// Answer `{"outcome":{"outcome":"cancelled"}}`.
    Cancel,
    /// Record the request but never answer it.
    Ignore,
}

/// `Ok(result)` or `Err(error object)` of a JSON-RPC response.
pub type RpcResult = Result<Value, Value>;

type Log = Arc<Mutex<Vec<String>>>;

enum Got {
    Line,
    Timeout,
    Closed,
}

pub struct Agent {
    child: Child,
    stdin: Option<ChildStdin>,
    rx: Receiver<String>,
    log: Log,
    started: Instant,
    next_id: u64,
    prompt_count: u64,
    sent: HashMap<u64, String>,
    responses: HashMap<u64, Value>,
    /// Every notification the agent sent (whole messages).
    pub notifications: Vec<Value>,
    /// `params` of every `session/request_permission` the agent sent.
    pub permission_requests: Vec<Value>,
    /// JSON-RPC ids of those requests, same order.
    permission_ids: Vec<Value>,
    /// Requests from the agent other than permission requests (whole messages).
    pub other_requests: Vec<Value>,
    /// Lines that were not JSON, and responses nobody was waiting for.
    pub strays: Vec<String>,
    /// How permission requests are answered. Default: `AllowOnce`.
    pub policy: Permission,
}

fn push_log(log: &Log, started: Instant, tag: &str, text: &str) {
    let shown: String = text.chars().take(3000).collect();
    let more = if text.chars().count() > 3000 { " ...(cut)" } else { "" };
    log.lock()
        .unwrap()
        .push(format!("[{:8.3}s] {tag} {shown}{more}", started.elapsed().as_secs_f64()));
}

fn pipe_lines<R: Read + Send + 'static>(reader: R, mut on_line: impl FnMut(String) + Send + 'static) {
    thread::spawn(move || {
        let mut reader = BufReader::new(reader);
        let mut buf = Vec::new();
        loop {
            buf.clear();
            match reader.read_until(b'\n', &mut buf) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    let line = String::from_utf8_lossy(&buf);
                    on_line(line.trim_end_matches(['\r', '\n']).to_string());
                }
            }
        }
    });
}

impl Agent {
    pub fn spawn(home: &Path) -> Agent {
        Self::spawn_with_env(home, &[])
    }

    /// Start the agent with `RUSTHARNESS_HOME` set to `home`, plus extra
    /// environment variables.
    pub fn spawn_with_env(home: &Path, extra_env: &[(&str, &str)]) -> Agent {
        let exe = crate::agent_exe();
        let mut cmd = Command::new(&exe);
        cmd.env("RUSTHARNESS_HOME", home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (k, v) in extra_env {
            cmd.env(k, v);
        }
        let mut child = cmd
            .spawn()
            .unwrap_or_else(|e| panic!("could not start {}: {e}", exe.display()));
        let started = Instant::now();
        let log: Log = Arc::new(Mutex::new(Vec::new()));
        let (tx, rx) = mpsc::channel();

        let stdout = child.stdout.take().expect("agent stdout");
        let out_log = log.clone();
        pipe_lines(stdout, move |line| {
            push_log(&out_log, started, "agent ->", &line);
            let _ = tx.send(line);
        });
        let stderr = child.stderr.take().expect("agent stderr");
        let err_log = log.clone();
        pipe_lines(stderr, move |line| push_log(&err_log, started, "stderr  ", &line));

        Agent {
            stdin: child.stdin.take(),
            child,
            rx,
            log,
            started,
            next_id: 0,
            prompt_count: 0,
            sent: HashMap::new(),
            responses: HashMap::new(),
            notifications: Vec::new(),
            permission_requests: Vec::new(),
            permission_ids: Vec::new(),
            other_requests: Vec::new(),
            strays: Vec::new(),
            policy: Permission::AllowOnce,
        }
    }

    // ---- sending -------------------------------------------------------

    /// Write one raw line to the agent's stdin.
    pub fn send_raw(&mut self, line: &str) {
        push_log(&self.log, self.started, "zeron ->", line);
        let stdin = self.stdin.as_mut().expect("stdin was already closed by the test");
        let ok = stdin
            .write_all(line.as_bytes())
            .and_then(|_| stdin.write_all(b"\n"))
            .and_then(|_| stdin.flush());
        if let Err(e) = ok {
            panic!("could not write to the agent's stdin (did it exit?): {e}");
        }
    }

    /// Send a request and return its id without waiting.
    pub fn send_request(&mut self, method: &str, params: Value) -> u64 {
        self.next_id += 1;
        let id = self.next_id;
        self.sent.insert(id, method.to_string());
        self.send_raw(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string());
        id
    }

    pub fn notify(&mut self, method: &str, params: Value) {
        self.send_raw(&json!({"jsonrpc": "2.0", "method": method, "params": params}).to_string());
    }

    // ---- receiving -----------------------------------------------------

    fn step(&mut self, deadline: Instant) -> Got {
        let wait = deadline.saturating_duration_since(Instant::now());
        match self.rx.recv_timeout(wait) {
            Ok(line) => {
                self.dispatch(&line);
                Got::Line
            }
            Err(RecvTimeoutError::Timeout) => Got::Timeout,
            Err(RecvTimeoutError::Disconnected) => Got::Closed,
        }
    }

    fn dispatch(&mut self, line: &str) {
        if line.trim().is_empty() {
            return;
        }
        let msg: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(_) => {
                self.strays.push(line.to_string());
                return;
            }
        };
        let has_id = msg.get("id").is_some_and(|id| !id.is_null());
        match msg.get("method").and_then(Value::as_str) {
            Some("session/request_permission") if has_id => {
                let params = msg.get("params").cloned().unwrap_or(Value::Null);
                self.permission_requests.push(params.clone());
                self.permission_ids.push(msg["id"].clone());
                let policy = self.policy;
                self.answer_permission(&msg["id"], &params, policy);
            }
            Some(_) if has_id => {
                // We told the agent we have no fs/terminal capabilities.
                self.other_requests.push(msg.clone());
                let reply = json!({
                    "jsonrpc": "2.0", "id": msg["id"],
                    "error": {"code": -32601, "message": "Method not found"},
                });
                self.send_raw(&reply.to_string());
            }
            Some(_) => self.notifications.push(msg),
            None => match msg.get("id").and_then(Value::as_u64) {
                Some(id) if self.sent.contains_key(&id) => {
                    self.responses.insert(id, msg);
                }
                _ => self.strays.push(line.to_string()),
            },
        }
    }

    /// Answer permission request number `index` (0-based, in arrival order)
    /// by hand. For requests that were left open with `Permission::Ignore`.
    pub fn answer_open_permission(&mut self, index: usize, answer: Permission) {
        let id = self.permission_ids[index].clone();
        let params = self.permission_requests[index].clone();
        self.answer_permission(&id, &params, answer);
    }

    fn answer_permission(&mut self, id: &Value, params: &Value, policy: Permission) {
        let wanted = match policy {
            Permission::Ignore => return,
            Permission::Cancel => None,
            Permission::AllowOnce => Some("allow_once"),
            Permission::AllowAlways => Some("allow_always"),
            Permission::Reject => Some("reject_once"),
        };
        let outcome = match wanted {
            None => json!({"outcome": "cancelled"}),
            Some(kind) => {
                let option_id = params["options"]
                    .as_array()
                    .and_then(|opts| opts.iter().find(|o| o["kind"] == kind))
                    .map(|o| o["optionId"].clone());
                match option_id {
                    Some(option_id) => json!({"outcome": "selected", "optionId": option_id}),
                    None => panic!("permission request offers no option of kind `{kind}`: {params}"),
                }
            }
        };
        let reply = json!({"jsonrpc": "2.0", "id": id, "result": {"outcome": outcome}});
        self.send_raw(&reply.to_string());
    }

    /// Read until the response to request `id` arrives. Notifications are
    /// collected and permission requests answered along the way.
    pub fn wait_response(&mut self, id: u64, timeout: Duration) -> RpcResult {
        let deadline = Instant::now() + timeout;
        let method = self.sent.get(&id).cloned().unwrap_or_default();
        loop {
            if let Some(msg) = self.responses.remove(&id) {
                return match msg.get("error") {
                    Some(e) if !e.is_null() => Err(e.clone()),
                    _ => Ok(msg.get("result").cloned().unwrap_or(Value::Null)),
                };
            }
            match self.step(deadline) {
                Got::Line => {}
                Got::Timeout => panic!("no response to `{method}` (id {id}) within {timeout:?}"),
                Got::Closed => panic!("the agent closed its stdout before answering `{method}` (id {id})"),
            }
        }
    }

    /// Send a request and wait for its response.
    pub fn request(&mut self, method: &str, params: Value) -> RpcResult {
        let id = self.send_request(method, params);
        self.wait_response(id, RESPONSE_TIMEOUT)
    }

    /// Keep reading until `done` is true; panics after `timeout`.
    pub fn pump_until(&mut self, timeout: Duration, what: &str, mut done: impl FnMut(&Agent) -> bool) {
        let deadline = Instant::now() + timeout;
        loop {
            if done(self) {
                return;
            }
            let now = Instant::now();
            if now >= deadline {
                panic!("gave up after {timeout:?} waiting for {what}");
            }
            let slice = deadline.min(now + Duration::from_millis(50));
            if let Got::Closed = self.step(slice) {
                if done(self) {
                    return;
                }
                panic!("the agent closed its stdout while the test waited for {what}");
            }
        }
    }

    /// Read whatever else arrives during `dur`.
    pub fn settle(&mut self, dur: Duration) {
        let deadline = Instant::now() + dur;
        while let Got::Line = self.step(deadline) {}
    }

    // ---- ACP requests as Zeron sends them ---------------------------------

    pub fn initialize(&mut self) -> Value {
        self.request(
            "initialize",
            json!({
                "protocolVersion": 1,
                "clientInfo": {"name": "zeron", "title": "Zeron", "version": "0.3.32"},
                "clientCapabilities": {
                    "fs": {"readTextFile": false, "writeTextFile": false},
                    "terminal": false,
                },
            }),
        )
        .unwrap_or_else(|e| panic!("initialize was answered with an error: {e}"))
    }

    pub fn try_new_session(&mut self, cwd: &Path) -> RpcResult {
        self.request("session/new", json!({"cwd": cwd.to_string_lossy(), "mcpServers": []}))
    }

    /// `session/new`; returns the session id and the whole result.
    pub fn new_session(&mut self, cwd: &Path) -> (String, Value) {
        let result = self
            .try_new_session(cwd)
            .unwrap_or_else(|e| panic!("session/new was answered with an error: {e}"));
        let sid = result["sessionId"]
            .as_str()
            .unwrap_or_else(|| panic!("session/new result has no string sessionId: {result}"))
            .to_string();
        assert!(!sid.is_empty(), "session/new returned an empty sessionId");
        (sid, result)
    }

    pub fn load_session(&mut self, sid: &str, cwd: &Path) -> RpcResult {
        self.request(
            "session/load",
            json!({"sessionId": sid, "cwd": cwd.to_string_lossy(), "mcpServers": []}),
        )
    }

    pub fn set_option(&mut self, sid: &str, config_id: &str, value: &str) -> RpcResult {
        self.request(
            "session/set_config_option",
            json!({"sessionId": sid, "configId": config_id, "value": value}),
        )
    }

    /// Send `session/prompt` with these content blocks; returns the request id.
    pub fn start_prompt_blocks(&mut self, sid: &str, blocks: Value) -> u64 {
        self.prompt_count += 1;
        let n = self.prompt_count;
        self.send_request(
            "session/prompt",
            json!({
                "sessionId": sid,
                "prompt": blocks,
                "_meta": {"promptId": format!("p{n}"), "requestId": format!("r{n}")},
            }),
        )
    }

    pub fn start_prompt(&mut self, sid: &str, text: &str) -> u64 {
        self.start_prompt_blocks(sid, json!([{"type": "text", "text": text}]))
    }

    /// Write `session/prompt` and `session/cancel` in a single write, so the
    /// cancel is already waiting when the agent reads the prompt. Returns
    /// the prompt's request id.
    pub fn start_prompt_and_cancel_at_once(&mut self, sid: &str, text: &str) -> u64 {
        self.prompt_count += 1;
        let n = self.prompt_count;
        self.next_id += 1;
        let id = self.next_id;
        self.sent.insert(id, "session/prompt".to_string());
        let prompt = json!({
            "jsonrpc": "2.0", "id": id, "method": "session/prompt",
            "params": {
                "sessionId": sid,
                "prompt": [{"type": "text", "text": text}],
                "_meta": {"promptId": format!("p{n}"), "requestId": format!("r{n}")},
            },
        });
        let cancel = json!({"jsonrpc": "2.0", "method": "session/cancel", "params": {"sessionId": sid}});
        self.send_raw(&format!("{prompt}\n{cancel}"));
        id
    }

    pub fn try_prompt(&mut self, sid: &str, text: &str) -> RpcResult {
        let id = self.start_prompt(sid, text);
        self.wait_response(id, PROMPT_TIMEOUT)
    }

    /// Run a whole prompt turn; panics if it is answered with an error.
    pub fn prompt(&mut self, sid: &str, text: &str) -> Value {
        self.try_prompt(sid, text)
            .unwrap_or_else(|e| panic!("session/prompt was answered with an error: {e}"))
    }

    /// The `session/cancel` notification.
    pub fn cancel(&mut self, sid: &str) {
        self.notify("session/cancel", json!({"sessionId": sid}));
    }

    // ---- what the agent sent ----------------------------------------------

    /// Forget collected notifications and permission requests.
    pub fn clear_events(&mut self) {
        self.notifications.clear();
        self.permission_requests.clear();
        self.permission_ids.clear();
    }

    /// The `update` object of every `session/update` notification, in order.
    pub fn updates(&self) -> Vec<&Value> {
        self.notifications
            .iter()
            .filter(|n| n["method"] == "session/update")
            .map(|n| &n["params"]["update"])
            .collect()
    }

    /// Updates whose `sessionUpdate` equals `kind`.
    pub fn updates_of(&self, kind: &str) -> Vec<&Value> {
        self.updates().into_iter().filter(|u| u["sessionUpdate"] == kind).collect()
    }

    fn chunk_text(&self, kind: &str) -> String {
        self.updates_of(kind)
            .iter()
            .map(|u| u["content"]["text"].as_str().unwrap_or(""))
            .collect()
    }

    /// All `agent_message_chunk` texts joined.
    pub fn message_text(&self) -> String {
        self.chunk_text("agent_message_chunk")
    }

    /// All `agent_thought_chunk` texts joined.
    pub fn thought_text(&self) -> String {
        self.chunk_text("agent_thought_chunk")
    }

    /// The `tool_call` update for this id; panics if there is none.
    pub fn tool_call(&self, tool_call_id: &str) -> &Value {
        self.updates_of("tool_call")
            .into_iter()
            .find(|u| u["toolCallId"] == tool_call_id)
            .unwrap_or_else(|| panic!("the agent sent no `tool_call` update with toolCallId {tool_call_id:?}"))
    }

    /// The single `tool_call` update of the turn; panics unless exactly one.
    pub fn only_tool_call(&self) -> &Value {
        let calls = self.updates_of("tool_call");
        assert_eq!(calls.len(), 1, "expected exactly one `tool_call` update, got {}", calls.len());
        calls[0]
    }

    /// The last `tool_call_update` for this id; panics if there is none.
    pub fn tool_final(&self, tool_call_id: &str) -> &Value {
        self.updates_of("tool_call_update")
            .into_iter()
            .filter(|u| u["toolCallId"] == tool_call_id)
            .next_back()
            .unwrap_or_else(|| panic!("the agent sent no `tool_call_update` for toolCallId {tool_call_id:?}"))
    }

    // ---- process ------------------------------------------------------------

    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    pub fn close_stdin(&mut self) {
        self.stdin.take();
    }

    /// Wait for the process to exit by itself.
    pub fn wait_exit(&mut self, timeout: Duration) -> Option<ExitStatus> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Ok(Some(status)) = self.child.try_wait() {
                return Some(status);
            }
            if Instant::now() >= deadline {
                return None;
            }
            thread::sleep(Duration::from_millis(20));
        }
    }

    pub fn is_running(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    pub fn transcript(&self) -> String {
        self.log.lock().unwrap().join("\n")
    }
}

impl Drop for Agent {
    fn drop(&mut self) {
        self.stdin.take();
        if let Ok(None) = self.child.try_wait() {
            // Kill the agent together with anything it started.
            let _ = Command::new("taskkill")
                .args(["/PID", &self.child.id().to_string(), "/T", "/F"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
            let _ = self.child.kill();
        }
        let _ = self.child.wait();
        if thread::panicking() {
            eprintln!("--- transcript (zeron <-> agent, plus agent stderr) ---");
            eprintln!("{}", self.transcript());
            eprintln!("--- end of transcript ---");
        }
    }
}
