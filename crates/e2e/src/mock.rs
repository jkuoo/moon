//! A tiny OpenAI-compatible model server for tests.
//!
//! It listens on `127.0.0.1:0`, records every `POST .../chat/completions`
//! body, and answers each one with the next scripted reply, streamed as real
//! chunked server-sent events. `GET .../models` returns a configurable list.

use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// One thing the mock does while streaming a reply.
#[derive(Clone, Debug)]
pub enum Step {
    /// Send one `data: <text>` event.
    Data(String),
    /// Send this text exactly as it is (for lines that are not `data:` events).
    Raw(String),
    /// Send the usage chunk. When the mock's automatic usage is on, the
    /// prompt token count is worked out from the size of the request instead.
    /// `timings`, when given, rides on the same chunk, which is where
    /// llama-server puts its own speed measurements.
    Usage { prompt: u64, completion: u64, timings: Option<Value> },
    /// Wait this many milliseconds.
    Pause(u64),
    /// Keep the response open and send nothing more (until the agent hangs up
    /// or the mock is dropped).
    Stall,
}

/// A scripted answer to one chat request.
#[derive(Clone, Debug)]
pub enum Reply {
    Sse(Vec<Step>),
    Status(u16, String),
}

/// Builder for a streamed reply.
pub struct Sse {
    steps: Vec<Step>,
    next_tool_index: usize,
}

fn chunk(delta: Value, finish: Option<&str>) -> String {
    json!({
        "id": "chatcmpl-mock",
        "object": "chat.completion.chunk",
        "created": 1_700_000_000,
        "model": "mock-model",
        "choices": [{"index": 0, "delta": delta, "finish_reason": finish}],
    })
    .to_string()
}

impl Default for Sse {
    fn default() -> Self {
        Self::new()
    }
}

impl Sse {
    pub fn new() -> Self {
        Sse {
            steps: vec![Step::Data(chunk(json!({"role": "assistant", "content": ""}), None))],
            next_tool_index: 0,
        }
    }

    fn delta(mut self, delta: Value) -> Self {
        self.steps.push(Step::Data(chunk(delta, None)));
        self
    }

    /// One visible-text delta.
    pub fn text(self, s: &str) -> Self {
        self.delta(json!({"content": s}))
    }

    /// One reasoning delta.
    pub fn reasoning(self, s: &str) -> Self {
        self.delta(json!({"reasoning_content": s}))
    }

    /// A tool call whose arguments arrive in one chunk.
    pub fn tool_call(self, id: &str, name: &str, args: &Value) -> Self {
        let args = args.to_string();
        self.tool_call_split(id, name, &[&args])
    }

    /// A tool call whose argument text is split across several chunks.
    pub fn tool_call_split(mut self, id: &str, name: &str, parts: &[&str]) -> Self {
        let index = self.next_tool_index;
        self.next_tool_index += 1;
        let first = parts.first().copied().unwrap_or("");
        self = self.delta(json!({"tool_calls": [{
            "index": index, "id": id, "type": "function",
            "function": {"name": name, "arguments": first},
        }]}));
        for part in parts.iter().skip(1) {
            self = self.delta(json!({"tool_calls": [{
                "index": index, "function": {"arguments": part},
            }]}));
        }
        self
    }

    pub fn pause(mut self, ms: u64) -> Self {
        self.steps.push(Step::Pause(ms));
        self
    }

    fn finish(mut self, finish_reason: &str, prompt: u64, completion: u64, timings: Option<Value>) -> Reply {
        self.steps.push(Step::Data(chunk(json!({}), Some(finish_reason))));
        self.steps.push(Step::Usage { prompt, completion, timings });
        self.steps.push(Step::Data("[DONE]".to_string()));
        Reply::Sse(self.steps)
    }

    /// End the reply: finish chunk, usage chunk, `[DONE]`.
    pub fn end_with_usage(self, finish_reason: &str, prompt: u64, completion: u64) -> Reply {
        self.finish(finish_reason, prompt, completion, None)
    }

    /// Like `end_with_usage`, with a llama-server `timings` object on the
    /// usage chunk.
    pub fn end_with_timings(self, finish_reason: &str, prompt: u64, completion: u64, timings: Value) -> Reply {
        self.finish(finish_reason, prompt, completion, Some(timings))
    }

    /// Send this text exactly as it is, e.g. `"error: {...}\n\n"`.
    pub fn raw(mut self, text: &str) -> Self {
        self.steps.push(Step::Raw(text.to_string()));
        self
    }

    /// End the HTTP response here: no finish chunk, no usage, no `[DONE]`.
    pub fn close(self) -> Reply {
        Reply::Sse(self.steps)
    }

    pub fn end(self, finish_reason: &str) -> Reply {
        self.end_with_usage(finish_reason, 1200, 34)
    }

    pub fn end_stop(self) -> Reply {
        self.end("stop")
    }

    pub fn end_tool_calls(self) -> Reply {
        self.end("tool_calls")
    }

    /// Send what was built so far, then hang with the stream still open.
    pub fn stall(mut self) -> Reply {
        self.steps.push(Step::Stall);
        Reply::Sse(self.steps)
    }
}

/// A plain text answer, sent in two chunks.
pub fn say(text: &str) -> Reply {
    let mid = text
        .char_indices()
        .map(|(i, _)| i)
        .nth(text.chars().count() / 2)
        .unwrap_or(0);
    Sse::new().text(&text[..mid]).text(&text[mid..]).end_stop()
}

/// A reply that is exactly one tool call.
pub fn call(id: &str, name: &str, args: Value) -> Reply {
    Sse::new().tool_call(id, name, &args).end_tool_calls()
}

/// True for a request the agent sends to have the conversation summarised:
/// it offers the model no tools.
pub fn is_summary_request(request: &Value) -> bool {
    match request.get("tools") {
        None | Some(Value::Null) => true,
        Some(Value::Array(tools)) => tools.is_empty(),
        Some(_) => false,
    }
}

struct State {
    queue: Mutex<VecDeque<Reply>>,
    chat: Mutex<Vec<Value>>,
    hits: Mutex<Vec<String>>,
    problems: Mutex<Vec<String>>,
    models: Mutex<Result<Vec<String>, u16>>,
    health: Mutex<u16>,
    summary: Mutex<Reply>,
    auto_usage: AtomicBool,
    fail_chat: Mutex<Option<(u16, String)>>,
    stop: AtomicBool,
    stalls_closed_by_client: AtomicUsize,
}

pub struct MockLlm {
    addr: SocketAddr,
    state: Arc<State>,
}

impl MockLlm {
    pub fn start() -> MockLlm {
        let listener = TcpListener::bind("127.0.0.1:0").expect("mock model server: bind");
        let addr = listener.local_addr().expect("mock model server: local_addr");
        let state = Arc::new(State {
            queue: Mutex::new(VecDeque::new()),
            chat: Mutex::new(Vec::new()),
            hits: Mutex::new(Vec::new()),
            problems: Mutex::new(Vec::new()),
            models: Mutex::new(Ok(vec!["mock-model".to_string(), "other".to_string()])),
            health: Mutex::new(200),
            summary: Mutex::new(say("MOCK-SUMMARY of the conversation so far.")),
            auto_usage: AtomicBool::new(false),
            fail_chat: Mutex::new(None),
            stop: AtomicBool::new(false),
            stalls_closed_by_client: AtomicUsize::new(0),
        });
        let st = state.clone();
        thread::spawn(move || {
            for conn in listener.incoming() {
                if st.stop.load(Ordering::SeqCst) {
                    break;
                }
                if let Ok(stream) = conn {
                    let st = st.clone();
                    thread::spawn(move || {
                        let _ = handle(stream, &st);
                    });
                }
            }
        });
        MockLlm { addr, state }
    }

    /// The `base_url` to put in config.toml.
    pub fn base_url(&self) -> String {
        format!("http://127.0.0.1:{}/v1", self.addr.port())
    }

    /// Queue the reply for the next chat request.
    pub fn push(&self, reply: Reply) {
        self.state.queue.lock().unwrap().push_back(reply);
    }

    /// Replies that were queued but never asked for.
    pub fn unused_replies(&self) -> usize {
        self.state.queue.lock().unwrap().len()
    }

    /// While set, every chat request gets this HTTP status and body and the
    /// queue is left alone (so agent-side retries cannot eat scripted replies).
    pub fn fail_chat(&self, failure: Option<(u16, &str)>) {
        *self.state.fail_chat.lock().unwrap() = failure.map(|(s, b)| (s, b.to_string()));
    }

    /// What `GET /models` lists.
    pub fn set_models(&self, ids: &[&str]) {
        *self.state.models.lock().unwrap() = Ok(ids.iter().map(|s| s.to_string()).collect());
    }

    /// Make `GET /models` answer with this HTTP status instead.
    pub fn break_models(&self, status: u16) {
        *self.state.models.lock().unwrap() = Err(status);
    }

    /// The answer to every summariser request (a chat request without
    /// `tools`). These never take from the scripted queue.
    pub fn set_summary_reply(&self, reply: Reply) {
        *self.state.summary.lock().unwrap() = reply;
    }

    /// When on, the usage chunk reports a prompt token count worked out from
    /// the size of each request (about 4 characters per token), as a real
    /// server would, instead of the scripted number.
    pub fn set_auto_usage(&self, on: bool) {
        self.state.auto_usage.store(on, Ordering::SeqCst);
    }

    /// HTTP status of `GET /health` (default 200; llama.cpp answers 503 while
    /// it is still loading a model).
    pub fn set_health(&self, status: u16) {
        *self.state.health.lock().unwrap() = status;
    }

    /// Bodies of all chat requests so far, in arrival order.
    pub fn requests(&self) -> Vec<Value> {
        self.state.chat.lock().unwrap().clone()
    }

    /// Body of chat request number `index` (0-based); panics if it never came.
    pub fn request(&self, index: usize) -> Value {
        let all = self.requests();
        match all.get(index) {
            Some(v) => v.clone(),
            None => panic!(
                "the agent sent {} request(s) to the model, expected at least {}",
                all.len(),
                index + 1
            ),
        }
    }

    pub fn last_request(&self) -> Value {
        let n = self.requests().len();
        assert!(n > 0, "the agent sent no request to the model");
        self.request(n - 1)
    }

    /// Every request line seen, e.g. `"GET /v1/models"`.
    pub fn hits(&self) -> Vec<String> {
        self.state.hits.lock().unwrap().clone()
    }

    /// Things that should not have happened (e.g. a request with nothing queued).
    pub fn problems(&self) -> Vec<String> {
        self.state.problems.lock().unwrap().clone()
    }

    /// How many stalled streams the agent hung up on.
    pub fn stalls_closed_by_client(&self) -> usize {
        self.state.stalls_closed_by_client.load(Ordering::SeqCst)
    }
}

impl Drop for MockLlm {
    fn drop(&mut self) {
        self.state.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect_timeout(&self.addr, Duration::from_millis(500));
        if thread::panicking() {
            eprintln!("--- requests the mock model server received ---");
            for hit in self.hits() {
                eprintln!("  {hit}");
            }
            for (i, req) in self.requests().iter().enumerate() {
                let mut brief = req.clone();
                if let Some(obj) = brief.as_object_mut() {
                    obj.remove("tools");
                    if let Some(msgs) = obj.get_mut("messages").and_then(Value::as_array_mut) {
                        if msgs.first().is_some_and(|m| m["role"] == "system") {
                            msgs[0] = json!({"role": "system", "content": "<omitted>"});
                        }
                    }
                }
                let text: String = brief.to_string().chars().take(4000).collect();
                eprintln!("  chat request #{i}: {text}");
            }
            for p in self.problems() {
                eprintln!("  problem: {p}");
            }
        }
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn read_more(s: &mut TcpStream, buf: &mut Vec<u8>) -> io::Result<()> {
    let mut tmp = [0u8; 8192];
    let n = s.read(&mut tmp)?;
    if n == 0 {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    buf.extend_from_slice(&tmp[..n]);
    Ok(())
}

fn dechunk(s: &mut TcpStream, mut rest: Vec<u8>) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let line_end = loop {
            if let Some(p) = find(&rest, b"\r\n") {
                break p;
            }
            read_more(s, &mut rest)?;
        };
        let line = String::from_utf8_lossy(&rest[..line_end]).to_string();
        let size = usize::from_str_radix(line.split(';').next().unwrap_or("").trim(), 16)
            .map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
        rest.drain(..line_end + 2);
        if size == 0 {
            break;
        }
        while rest.len() < size + 2 {
            read_more(s, &mut rest)?;
        }
        out.extend_from_slice(&rest[..size]);
        rest.drain(..size + 2);
    }
    Ok(out)
}

/// Returns (method, path, body).
fn read_request(s: &mut TcpStream) -> io::Result<(String, String, Vec<u8>)> {
    let mut buf = Vec::new();
    let header_end = loop {
        if let Some(p) = find(&buf, b"\r\n\r\n") {
            break p;
        }
        read_more(s, &mut buf)?;
    };
    let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let mut rest = buf[header_end + 4..].to_vec();
    let mut lines = head.split("\r\n");
    let mut first = lines.next().unwrap_or("").split_whitespace();
    let method = first.next().unwrap_or("").to_string();
    let path = first.next().unwrap_or("").to_string();
    let mut content_length = 0usize;
    let mut chunked = false;
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            let name = name.trim().to_ascii_lowercase();
            let value = value.trim();
            if name == "content-length" {
                content_length = value.parse().unwrap_or(0);
            } else if name == "transfer-encoding" && value.to_ascii_lowercase().contains("chunked") {
                chunked = true;
            }
        }
    }
    let body = if chunked {
        dechunk(s, rest)?
    } else {
        while rest.len() < content_length {
            read_more(s, &mut rest)?;
        }
        rest.truncate(content_length);
        rest
    };
    Ok((method, path, body))
}

fn respond(s: &mut TcpStream, status: u16, content_type: &str, body: &str) -> io::Result<()> {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        _ => "Status",
    };
    write!(
        s,
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )?;
    s.flush()
}

/// Let the peer read everything before the socket goes away.
fn finish(s: &mut TcpStream) {
    let _ = s.shutdown(Shutdown::Write);
    let _ = s.set_read_timeout(Some(Duration::from_millis(300)));
    let mut b = [0u8; 256];
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(600) {
        match s.read(&mut b) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
    }
}

fn hold_open(s: &mut TcpStream, st: &State) {
    let _ = s.set_read_timeout(Some(Duration::from_millis(100)));
    let start = Instant::now();
    let mut b = [0u8; 64];
    while !st.stop.load(Ordering::SeqCst) && start.elapsed() < Duration::from_secs(120) {
        match s.read(&mut b) {
            Ok(0) => {
                st.stalls_closed_by_client.fetch_add(1, Ordering::SeqCst);
                return;
            }
            Ok(_) => {}
            Err(e) if matches!(e.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock) => {}
            Err(_) => {
                st.stalls_closed_by_client.fetch_add(1, Ordering::SeqCst);
                return;
            }
        }
    }
}

fn write_chunk(s: &mut TcpStream, payload: &str) -> io::Result<()> {
    write!(s, "{:x}\r\n", payload.len())?;
    s.write_all(payload.as_bytes())?;
    s.write_all(b"\r\n")?;
    s.flush()?;
    thread::sleep(Duration::from_millis(3));
    Ok(())
}

fn stream_sse(s: &mut TcpStream, steps: &[Step], st: &State, request_chars: usize) -> io::Result<()> {
    s.write_all(
        b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\nTransfer-Encoding: chunked\r\n\r\n",
    )?;
    s.flush()?;
    for step in steps {
        match step {
            Step::Data(data) => write_chunk(s, &format!("data: {data}\n\n"))?,
            Step::Raw(text) => write_chunk(s, text)?,
            Step::Usage { prompt, completion, timings } => {
                let prompt = if st.auto_usage.load(Ordering::SeqCst) {
                    (request_chars / 4) as u64
                } else {
                    *prompt
                };
                let mut usage = json!({
                    "id": "chatcmpl-mock",
                    "object": "chat.completion.chunk",
                    "created": 1_700_000_000,
                    "model": "mock-model",
                    "choices": [],
                    "usage": {
                        "prompt_tokens": prompt,
                        "completion_tokens": completion,
                        "total_tokens": prompt + completion,
                    },
                });
                if let Some(timings) = timings {
                    usage["timings"] = timings.clone();
                }
                write_chunk(s, &format!("data: {usage}\n\n"))?;
            }
            Step::Pause(ms) => thread::sleep(Duration::from_millis(*ms)),
            Step::Stall => {
                hold_open(s, st);
                return Ok(());
            }
        }
    }
    s.write_all(b"0\r\n\r\n")?;
    s.flush()
}

fn handle(mut s: TcpStream, st: &State) -> io::Result<()> {
    s.set_nodelay(true)?;
    s.set_read_timeout(Some(Duration::from_secs(15)))?;
    let (method, path, body) = read_request(&mut s)?;
    if st.stop.load(Ordering::SeqCst) {
        return Ok(());
    }
    st.hits.lock().unwrap().push(format!("{method} {path}"));
    let route = path.split('?').next().unwrap_or("").trim_end_matches('/').to_string();

    if method == "GET" && route.ends_with("/health") {
        let status = *st.health.lock().unwrap();
        match status {
            200 => respond(&mut s, 200, "application/json", r#"{"status":"ok"}"#)?,
            503 => respond(
                &mut s,
                503,
                "application/json",
                r#"{"error":{"message":"Loading model","type":"unavailable_error","code":503}}"#,
            )?,
            other => respond(&mut s, other, "application/json", r#"{"error":{"message":"mock: not found"}}"#)?,
        }
    } else if method == "GET" && route.ends_with("/models") {
        let models = st.models.lock().unwrap().clone();
        match models {
            Ok(ids) => {
                let data: Vec<Value> = ids
                    .iter()
                    .map(|id| json!({"id": id, "object": "model", "owned_by": "mock"}))
                    .collect();
                let body = json!({"object": "list", "data": data}).to_string();
                respond(&mut s, 200, "application/json", &body)?;
            }
            Err(status) => {
                respond(&mut s, status, "application/json", r#"{"error":{"message":"mock: models endpoint is down"}}"#)?;
            }
        }
    } else if method == "POST" && route.ends_with("/chat/completions") {
        let request_chars = body.len();
        let mut is_summary = false;
        match serde_json::from_slice::<Value>(&body) {
            Ok(v) => {
                is_summary = is_summary_request(&v);
                st.chat.lock().unwrap().push(v);
            }
            Err(e) => {
                st.problems.lock().unwrap().push(format!("chat request body is not JSON: {e}"));
                st.chat.lock().unwrap().push(Value::Null);
            }
        }
        let failure = st.fail_chat.lock().unwrap().clone();
        if let Some((status, body)) = failure {
            respond(&mut s, status, "application/json", &body)?;
        } else {
            let next = if is_summary {
                Some(st.summary.lock().unwrap().clone())
            } else {
                st.queue.lock().unwrap().pop_front()
            };
            match next {
                Some(Reply::Sse(steps)) => stream_sse(&mut s, &steps, st, request_chars)?,
                Some(Reply::Status(status, body)) => respond(&mut s, status, "application/json", &body)?,
                None => {
                    st.problems
                        .lock()
                        .unwrap()
                        .push("chat request arrived but no reply was scripted".to_string());
                    respond(
                        &mut s,
                        500,
                        "application/json",
                        r#"{"error":{"message":"mock: no reply was scripted for this request"}}"#,
                    )?;
                }
            }
        }
    } else {
        respond(&mut s, 404, "application/json", r#"{"error":{"message":"mock: not found"}}"#)?;
    }
    finish(&mut s);
    Ok(())
}
