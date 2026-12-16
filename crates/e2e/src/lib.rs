//! Support code for the end-to-end tests in the `tests` folder.
//!
//! The tests start the real `harness-agent.exe`, play Zeron on its
//! stdin/stdout ([`client::Agent`]) and play the model with a small HTTP
//! server ([`mock::MockLlm`]). They are written from the agent's contract,
//! not from its code. A few also run the real `llamactl.exe` ([`llamactl_stats`]).

pub mod client;
pub mod mock;

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;
use tempfile::TempDir;

pub use client::{Agent, PROMPT_TIMEOUT, Permission, RESPONSE_TIMEOUT, RpcResult};
pub use mock::{MockLlm, Reply, Sse, Step, call, is_summary_request, say};

/// A binary of this workspace: the file the environment variable `var` names, or
/// `<workspace>/target/debug/<name>.exe`, which `cargo build -p <name>` makes.
fn built_exe(var: &str, name: &str) -> PathBuf {
    if let Some(p) = std::env::var_os(var) {
        let p = PathBuf::from(p);
        assert!(p.is_file(), "{var} points at {}, which is not a file", p.display());
        return p;
    }
    let p = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("target")
        .join("debug")
        .join(format!("{name}.exe"));
    assert!(
        p.is_file(),
        "{name}.exe was not found at {}. Run `cargo build -p {name}` first \
         (or set {var} to the exe to test).",
        p.display()
    );
    p
}

/// Where the agent binary is: `HARNESS_AGENT_EXE`, or
/// `<workspace>/target/debug/harness-agent.exe`.
pub fn agent_exe() -> PathBuf {
    built_exe("HARNESS_AGENT_EXE", "harness-agent")
}

/// Where the `llamactl` binary is: `LLAMACTL_EXE`, or
/// `<workspace>/target/debug/llamactl.exe`.
pub fn llamactl_exe() -> PathBuf {
    built_exe("LLAMACTL_EXE", "llamactl")
}

/// Runs `llamactl stats --json` with `home` as the RustHarness home and returns
/// what it printed. The command only reads.
pub fn llamactl_stats(home: &Path) -> Value {
    let exe = llamactl_exe();
    let out = Command::new(&exe)
        .args(["stats", "--json"])
        .env("RUSTHARNESS_HOME", home)
        .stdin(Stdio::null())
        .output()
        .unwrap_or_else(|e| panic!("could not run {}: {e}", exe.display()));
    let printed = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "`llamactl stats --json` failed ({}); it printed: {printed}\nstderr: {}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_str(printed.trim())
        .unwrap_or_else(|e| panic!("`llamactl stats --json` did not print JSON ({e}): {printed}"))
}

/// Runs `llamactl` with these arguments, `home` as the RustHarness home and these
/// extra environment variables. Returns whether it exited with success and the
/// one line of JSON it printed.
pub fn llamactl_json(home: &Path, args: &[&str], env: &[(&str, &std::ffi::OsStr)]) -> (bool, Value) {
    let exe = llamactl_exe();
    let mut cmd = Command::new(&exe);
    cmd.args(args).env("RUSTHARNESS_HOME", home).stdin(Stdio::null());
    for (key, value) in env {
        cmd.env(key, value);
    }
    let out = cmd.output().unwrap_or_else(|e| panic!("could not run {}: {e}", exe.display()));
    let printed = String::from_utf8_lossy(&out.stdout);
    let json = serde_json::from_str(printed.trim())
        .unwrap_or_else(|e| panic!("`llamactl {}` did not print JSON ({e}): {printed}", args.join(" ")));
    (out.status.success(), json)
}

/// A value in a test GGUF file.
pub enum Gguf<'a> {
    Text(&'a str),
    Number(u32),
}

/// Writes a GGUF file (version 3) holding these settings, a token list (as real
/// models have, to be read past) and no tensors.
pub fn write_gguf(path: &Path, values: &[(&str, Gguf<'_>)]) {
    fn text(out: &mut Vec<u8>, s: &str) {
        out.extend((s.len() as u64).to_le_bytes());
        out.extend(s.as_bytes());
    }
    let mut out = b"GGUF".to_vec();
    out.extend(3u32.to_le_bytes());
    out.extend(0u64.to_le_bytes());
    out.extend((values.len() as u64 + 1).to_le_bytes());
    text(&mut out, "tokenizer.ggml.tokens");
    out.extend(9u32.to_le_bytes());
    out.extend(8u32.to_le_bytes());
    out.extend(300u64.to_le_bytes());
    for i in 0..300 {
        text(&mut out, &format!("t{i}"));
    }
    for (key, value) in values {
        text(&mut out, key);
        match value {
            Gguf::Text(s) => {
                out.extend(8u32.to_le_bytes());
                text(&mut out, s);
            }
            Gguf::Number(n) => {
                out.extend(4u32.to_le_bytes());
                out.extend(n.to_le_bytes());
            }
        }
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).expect("create the model folder");
    }
    std::fs::write(path, out).expect("write a test model file");
}

/// A fresh temp folder with a recognisable name.
pub fn temp_dir(label: &str) -> TempDir {
    tempfile::Builder::new()
        .prefix(&format!("rh-e2e-{label}-"))
        .tempdir()
        .expect("create temp dir")
}

/// The agent's `config.toml`.
pub struct ConfigToml {
    pub base_url: String,
    pub model: String,
    pub max_tool_rounds: u32,
    /// `[provider] reasoning_levels`; left out of the file when `None`.
    pub reasoning_levels: Option<Vec<String>>,
    pub context_window: u32,
    pub max_output_tokens: u32,
    pub compact_at_percent: u32,
    /// `[server] mmproj_path`; left out of the file when `None`.
    pub mmproj_path: Option<String>,
}

impl ConfigToml {
    pub fn new(base_url: &str) -> ConfigToml {
        ConfigToml {
            base_url: base_url.to_string(),
            model: "mock-model".to_string(),
            max_tool_rounds: 60,
            reasoning_levels: None,
            context_window: 65536,
            max_output_tokens: 16384,
            compact_at_percent: 75,
            mmproj_path: None,
        }
    }

    /// Write `<home>/config.toml`.
    pub fn write(&self, home: &Path) {
        let levels = match &self.reasoning_levels {
            Some(levels) => format!(
                "reasoning_levels = [{}]\n",
                levels.iter().map(|l| format!("\"{l}\"")).collect::<Vec<_>>().join(", ")
            ),
            None => String::new(),
        };
        // A TOML literal string, so Windows paths need no escaping.
        let mmproj = match &self.mmproj_path {
            Some(path) => format!("mmproj_path = '{path}'\n"),
            None => String::new(),
        };
        let text = format!(
            r#"[provider]
name = "test"
base_url = "{}"
api_key = "none"
model = "{}"
context_window = {}
max_output_tokens = {}
{levels}
[server]
autostart = false
{mmproj}
[agent]
command_timeout_secs = 120
max_tool_rounds = {}
compact_at_percent = {}
"#,
            self.base_url,
            self.model,
            self.context_window,
            self.max_output_tokens,
            self.max_tool_rounds,
            self.compact_at_percent
        );
        std::fs::write(home.join("config.toml"), text).expect("write config.toml");
    }
}

/// A `base_url` on a local port nothing listens on.
pub fn unreachable_base_url() -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("local_addr").port();
    drop(listener);
    format!("http://127.0.0.1:{port}/v1")
}

/// Everything most tests need: a mock model server, a home folder with a
/// config pointing at it, a session folder, a running agent, and a session.
///
/// Field order matters: the agent is killed first, the folders removed last.
pub struct Fixture {
    pub agent: Agent,
    pub mock: MockLlm,
    pub sid: String,
    /// `configOptions` from the `session/new` result.
    pub config_options: Value,
    pub cwd: TempDir,
    pub home: TempDir,
}

impl Fixture {
    pub fn start() -> Fixture {
        Self::start_with(|_| {}, &[])
    }

    /// Like `start`, with a chance to change the config and the agent's
    /// environment.
    pub fn start_with(configure: impl FnOnce(&mut ConfigToml), env: &[(&str, &str)]) -> Fixture {
        let home = temp_dir("home");
        let cwd = temp_dir("cwd");
        let mock = MockLlm::start();
        let mut config = ConfigToml::new(&mock.base_url());
        configure(&mut config);
        config.write(home.path());
        let mut agent = Agent::spawn_with_env(home.path(), env);
        agent.initialize();
        let (sid, result) = agent.new_session(cwd.path());
        let config_options = result["configOptions"].clone();
        Fixture { agent, mock, sid, config_options, cwd, home }
    }

    /// Absolute path of a file in the session folder.
    pub fn path(&self, rel: &str) -> PathBuf {
        self.cwd.path().join(rel)
    }

    pub fn write(&self, rel: &str, text: &str) {
        std::fs::write(self.path(rel), text).expect("write test file");
    }

    pub fn read(&self, rel: &str) -> String {
        std::fs::read_to_string(self.path(rel)).expect("read test file")
    }

    /// Run a prompt turn in the fixture's session.
    pub fn prompt(&mut self, text: &str) -> Value {
        self.agent.prompt(&self.sid, text)
    }

    /// Queue these model replies, then run one prompt turn.
    pub fn turn(&mut self, replies: Vec<Reply>) -> Value {
        for reply in replies {
            self.mock.push(reply);
        }
        self.prompt("go")
    }

    pub fn set_option(&mut self, config_id: &str, value: &str) -> RpcResult {
        self.agent.set_option(&self.sid, config_id, value)
    }

    /// Switch the session to `full-access` mode.
    pub fn full_access(&mut self) {
        self.set_option("mode", "full-access")
            .unwrap_or_else(|e| panic!("could not switch to full-access mode: {e}"));
    }

    /// The session's token tally once `done` is true for it (see [`wait_for_tally`]).
    pub fn tally_when(&self, what: &str, done: impl Fn(&Value) -> bool) -> Value {
        wait_for_tally(self.home.path(), &self.sid, what, done)
    }

    /// The text of the `tool` message for `call_id` in chat request number
    /// `request_index`; panics if it is not there.
    pub fn tool_result(&self, request_index: usize, call_id: &str) -> String {
        let req = self.mock.request(request_index);
        tool_result(&req, call_id).unwrap_or_else(|| {
            panic!("chat request #{request_index} has no `tool` message for tool_call_id {call_id:?}")
        })
    }
}

// ---- looking into ACP results ---------------------------------------------

/// The config option with this category; panics if absent.
pub fn option_by_category<'a>(config_options: &'a Value, category: &str) -> &'a Value {
    config_options
        .as_array()
        .unwrap_or_else(|| panic!("configOptions is not an array: {config_options}"))
        .iter()
        .find(|o| o["category"] == category)
        .unwrap_or_else(|| panic!("no config option with category {category:?} in {config_options}"))
}

/// `options[].value` of a config option.
pub fn option_values(option: &Value) -> Vec<String> {
    option["options"]
        .as_array()
        .unwrap_or_else(|| panic!("config option has no `options` array: {option}"))
        .iter()
        .filter_map(|o| o["value"].as_str().map(str::to_string))
        .collect()
}

/// All text in a tool call update's `content`
/// (`[{"type":"content","content":{"type":"text","text":...}}]`).
pub fn tool_content_text(update: &Value) -> String {
    update["content"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter(|i| i["type"] == "content")
                .filter_map(|i| i["content"]["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
}

/// The `{"type":"diff",...}` entry of a tool call update, if any.
pub fn diff_entry(update: &Value) -> Option<&Value> {
    update["content"].as_array()?.iter().find(|i| i["type"] == "diff")
}

// ---- looking into requests the agent sent the model -----------------------------

/// `messages` of a chat request.
pub fn messages(request: &Value) -> Vec<Value> {
    request["messages"]
        .as_array()
        .unwrap_or_else(|| panic!("chat request has no `messages` array: {request}"))
        .clone()
}

/// Text of an OpenAI message whose `content` is a string or a list of parts.
pub fn text_of(message: &Value) -> String {
    match &message["content"] {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|p| p["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// Text of the `tool` message answering `call_id`, if the request has one.
pub fn tool_result(request: &Value, call_id: &str) -> Option<String> {
    messages(request)
        .iter()
        .find(|m| m["role"] == "tool" && m["tool_call_id"] == call_id)
        .map(text_of)
}

/// Position of the first message at or after `from` with this role whose
/// text contains `needle`.
pub fn find_message(request: &Value, from: usize, role: &str, needle: &str) -> Option<usize> {
    messages(request)
        .iter()
        .enumerate()
        .skip(from)
        .find(|(_, m)| m["role"] == role && text_of(m).contains(needle))
        .map(|(i, _)| i)
}

/// True when any message of the request has an `image_url` content part.
pub fn has_image_part(request: &Value) -> bool {
    messages(request).iter().any(|m| {
        m["content"]
            .as_array()
            .is_some_and(|parts| parts.iter().any(|p| p["type"] == "image_url"))
    })
}

/// Everything in the conversation part of a request as one string: the text
/// of every message after the system message, plus tool call arguments.
pub fn conversation_text(request: &Value) -> String {
    let mut out = String::new();
    for m in messages(request).iter().filter(|m| m["role"] != "system") {
        out.push_str(&text_of(m));
        out.push('\n');
        if let Some(calls) = m["tool_calls"].as_array() {
            for c in calls {
                out.push_str(c["function"]["arguments"].as_str().unwrap_or(""));
                out.push('\n');
            }
        }
    }
    out
}

/// What is wrong with the message list of a request, if anything: a `tool`
/// message whose `tool_call_id` no earlier assistant `tool_calls` entry in
/// the same request has, or a conversation that starts with a `tool` message.
pub fn conversation_problems(request: &Value) -> Vec<String> {
    let mut problems = Vec::new();
    let mut known: Vec<String> = Vec::new();
    let msgs = messages(request);
    if let Some(first) = msgs.iter().find(|m| m["role"] != "system") {
        if first["role"] == "tool" {
            problems.push("the conversation starts with a `tool` message".to_string());
        }
    }
    for m in &msgs {
        if let Some(calls) = m["tool_calls"].as_array() {
            if m["role"] == "assistant" {
                known.extend(calls.iter().filter_map(|c| c["id"].as_str().map(str::to_string)));
            }
        }
        if m["role"] == "tool" {
            let id = m["tool_call_id"].as_str().unwrap_or("");
            if !known.iter().any(|k| k == id) {
                problems.push(format!("`tool` message for {id:?} has no assistant tool_calls entry before it"));
            }
        }
    }
    problems
}

// ---- the token tally the agent keeps for each chat ------------------------------

/// Where the tally of chat `sid` is kept: `<home>/usage/<sid>.json`.
pub fn tally_path(home: &Path, sid: &str) -> PathBuf {
    home.join("usage").join(format!("{sid}.json"))
}

/// The tally of chat `sid`, or `None` while there is no file to read.
pub fn read_tally(home: &Path, sid: &str) -> Option<Value> {
    serde_json::from_slice(&std::fs::read(tally_path(home, sid)).ok()?).ok()
}

/// Reads the tally of chat `sid` until `done` is true for it and returns it;
/// panics after 10 s. While a turn runs the agent writes the file in the
/// background, so it may lag a moment behind what the agent has already told
/// Zeron. Once `session/prompt` is answered the file is final: read it with
/// [`read_tally`] then, which does not wait.
pub fn wait_for_tally(home: &Path, sid: &str, what: &str, done: impl Fn(&Value) -> bool) -> Value {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let tally = read_tally(home, sid);
        if let Some(tally) = tally.as_ref().filter(|t| done(t)) {
            return tally.clone();
        }
        if Instant::now() >= deadline {
            let found = tally.map_or("no readable file".to_string(), |t| t.to_string());
            panic!("the tally file never showed {what} (waited 10 s); it holds: {found}");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Today's date on this computer's clock, as `YYYY-MM-DD`.
pub fn local_date() -> String {
    let out = Command::new("powershell")
        .args([
            "-NoProfile",
            "-Command",
            "(Get-Date).ToString('yyyy-MM-dd', [Globalization.CultureInfo]::InvariantCulture)",
        ])
        .stdin(Stdio::null())
        .output()
        .expect("run powershell");
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

// ---- paths and processes -----------------------------------------------------

fn normalise(p: &Path) -> String {
    let resolved = std::fs::canonicalize(p).ok().or_else(|| {
        let parent = std::fs::canonicalize(p.parent()?).ok()?;
        Some(parent.join(p.file_name()?))
    });
    let p = resolved.unwrap_or_else(|| p.to_path_buf());
    let s = p.to_string_lossy().replace('/', "\\").to_lowercase();
    s.trim_start_matches(r"\\?\").trim_end_matches('\\').to_string()
}

/// True when a path the agent reported is the same file as `expected`
/// (ignores case, slash direction and a `\\?\` prefix).
pub fn same_path(reported: &Value, expected: &Path) -> bool {
    match reported.as_str() {
        Some(s) => normalise(Path::new(s)) == normalise(expected),
        None => false,
    }
}

/// True when the JSON value is a string holding an absolute path.
pub fn is_absolute(reported: &Value) -> bool {
    reported.as_str().is_some_and(|s| Path::new(s).is_absolute())
}

/// True while a process with this id exists.
pub fn pid_alive(pid: u32) -> bool {
    let out = Command::new("tasklist")
        .args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
        .stdin(Stdio::null())
        .output()
        .expect("run tasklist");
    String::from_utf8_lossy(&out.stdout).contains(&format!("\"{pid}\""))
}

/// Force-kill a process the test caused to start.
pub fn kill_pid(pid: u32) {
    let _ = Command::new("taskkill")
        .args(["/PID", &pid.to_string(), "/T", "/F"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}
