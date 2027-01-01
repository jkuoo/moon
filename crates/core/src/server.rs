//! Starting, stopping and inspecting the local `llama-server`.
//!
//! The server is launched detached so it keeps running after whatever started it
//! (the agent, Zeron, a plugin command) exits. Only one copy fits in GPU memory,
//! so `start` refuses to launch a second one, and starts and stops take turns
//! across every process on the PC.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};

use crate::config::{self, Config};
use crate::strata;
use crate::lock::{LockError, NamedLock};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
pub(crate) const PROCESS_NAME: &str = "llama-server.exe";
/// The port llama-server listens on when its command line names none.
const LLAMA_DEFAULT_PORT: u16 = 8080;
/// How long a server we started may run without answering before `status` stops
/// calling it "loading". llama-server opens its port within a few seconds, long
/// before the model has loaded, and answers "loading" (HTTP 503) from then on.
const QUIET_START_SECS: u64 = 60;
/// The largest answer `http_get` reads.
const MAX_RESPONSE_BYTES: usize = 16 * 1024 * 1024;
/// How long `status` gives the model server to answer, and nvidia-smi to report. The
/// two run side by side, so this is also about how long `status` takes at worst.
const STATUS_LIMIT: Duration = Duration::from_millis(1500);

#[derive(Debug, Clone, Serialize)]
pub struct Gpu {
    pub name: String,
    pub used_mb: u64,
    pub total_mb: u64,
}

/// Which of the situations `status` tells apart the server is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// No llama-server is running.
    Stopped,
    /// A server is running and still loading the model.
    Loading,
    /// The model answers at the configured address.
    Ready,
    /// The server this tool started is running, but nothing answers at the configured address.
    NotAnswering,
    /// A llama-server this tool did not start is running, and nothing answers at the
    /// configured address.
    Foreign,
    /// `provider.base_url` is on another computer; this tool does not watch it.
    Remote,
}

#[derive(Debug, Clone, Serialize)]
pub struct Status {
    pub engine: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub telemetry: Option<serde_json::Value>,
    pub running: bool,
    pub healthy: bool,
    pub loading: bool,
    pub pid: Option<u32>,
    pub model: Option<String>,
    pub base_url: String,
    /// The context size the running server reports once it is ready; until then, and
    /// when the server does not say, the configured one.
    pub context_window: u64,
    /// `provider.context_window` as configured; it takes effect at the next start.
    pub configured_context_window: u64,
    /// `provider.model` as configured: the name to show while no server says one.
    pub configured_model: String,
    pub gpu: Option<Gpu>,
    pub server_ram_mb: Option<u64>,
    pub uptime_secs: Option<u64>,
    pub message: String,
    pub state: State,
    /// True when the running server is the one this tool started.
    pub tracked: bool,
}

#[derive(Debug, Serialize, Deserialize)]
struct PidFile {
    pid: u32,
    started_unix: u64,
}

fn pid_file() -> PathBuf {
    crate::home_dir().join("server.json")
}

pub fn log_file() -> PathBuf {
    crate::logs_dir().join("llama-server.log")
}

/// The log of the server run before the current one, kept when a new server starts.
pub fn previous_log_file() -> PathBuf {
    crate::logs_dir().join("llama-server.prev.log")
}

fn now_unix() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn quiet(program: &str) -> Command {
    let mut cmd = Command::new(program);
    cmd.creation_flags(CREATE_NO_WINDOW).stdin(Stdio::null());
    cmd
}

/// Running `llama-server` processes as (pid, memory in KB).
pub fn processes() -> Vec<(u32, u64)> {
    let filter = format!("IMAGENAME eq {PROCESS_NAME}");
    let Ok(out) = quiet("tasklist").args(["/FI", &filter, "/FO", "CSV", "/NH"]).output() else {
        return Vec::new();
    };
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|line| {
            let cols: Vec<&str> = line.split("\",\"").map(|c| c.trim_matches('"')).collect();
            if cols.len() < 5 || !cols[0].eq_ignore_ascii_case(PROCESS_NAME) {
                return None;
            }
            let pid = cols[1].trim().parse().ok()?;
            let kb: String = cols[4].chars().filter(char::is_ascii_digit).collect();
            Some((pid, kb.parse().unwrap_or(0)))
        })
        .collect()
}

/// A running llama-server and the port its command line gives it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Proc {
    pid: u32,
    /// `None` when Windows would not show us the command line.
    port: Option<u16>,
}

fn with_ports(processes: &[(u32, u64)]) -> Vec<Proc> {
    processes
        .iter()
        .map(|(pid, _)| Proc { pid: *pid, port: command_line(*pid).as_deref().map(port_of_command_line) })
        .collect()
}

/// The command line a running process was started with, asked of Windows directly
/// (no helper program, so nothing flashes on screen and it takes microseconds).
pub(crate) fn command_line(pid: u32) -> Option<String> {
    // SAFETY: plain Win32 calls. The buffer is ours and u64-aligned; the string
    // Windows describes is only read after checking that it lies inside that buffer.
    unsafe {
        let process = win::OpenProcess(win::PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return None;
        }
        let read = || -> Option<String> {
            let mut needed = 0u32;
            win::NtQueryInformationProcess(
                process,
                win::PROCESS_COMMAND_LINE_INFORMATION,
                std::ptr::null_mut(),
                0,
                &mut needed,
            );
            let header = std::mem::size_of::<win::UnicodeString>();
            if (needed as usize) < header || needed > 1 << 20 {
                return None;
            }
            let mut buffer = vec![0u64; (needed as usize).div_ceil(8) + 1];
            let capacity = buffer.len() * 8;
            let status = win::NtQueryInformationProcess(
                process,
                win::PROCESS_COMMAND_LINE_INFORMATION,
                buffer.as_mut_ptr().cast(),
                capacity as u32,
                &mut needed,
            );
            if status < 0 {
                return None;
            }
            let base = buffer.as_ptr() as usize;
            let described = &*(buffer.as_ptr() as *const win::UnicodeString);
            let (start, bytes) = (described.buffer as usize, described.length as usize);
            if start < base + header || start % 2 != 0 || start + bytes > base + capacity {
                return None;
            }
            let units = std::slice::from_raw_parts(described.buffer, bytes / 2);
            Some(String::from_utf16_lossy(units))
        };
        let text = read();
        win::CloseHandle(process);
        text
    }
}

/// Splits a Windows command line into arguments the way the C runtime does
/// (the reverse of [`quote_arg`]).
fn split_command_line(line: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let (mut in_quotes, mut started, mut backslashes) = (false, false, 0usize);
    for c in line.chars() {
        if c == '\\' {
            backslashes += 1;
            started = true;
            continue;
        }
        if c == '"' {
            current.extend(std::iter::repeat_n('\\', backslashes / 2));
            if backslashes % 2 == 1 {
                current.push('"');
            } else {
                in_quotes = !in_quotes;
            }
            backslashes = 0;
            started = true;
            continue;
        }
        current.extend(std::iter::repeat_n('\\', backslashes));
        backslashes = 0;
        if (c == ' ' || c == '\t') && !in_quotes {
            if started {
                args.push(std::mem::take(&mut current));
                started = false;
            }
        } else {
            current.push(c);
            started = true;
        }
    }
    current.extend(std::iter::repeat_n('\\', backslashes));
    if started {
        args.push(current);
    }
    args
}

/// The port a llama-server started with this command line listens on.
fn port_of_command_line(line: &str) -> u16 {
    let args = split_command_line(line);
    let mut port = None;
    for (i, arg) in args.iter().enumerate().skip(1) {
        if arg == "--port" {
            port = args.get(i + 1).and_then(|p| p.parse().ok()).or(port);
        } else if let Some(value) = arg.strip_prefix("--port=") {
            port = value.parse().ok().or(port);
        }
    }
    port.unwrap_or(LLAMA_DEFAULT_PORT)
}

/// Runs a program without a window and returns what it printed, or `None` when it
/// fails or is still running after `limit`. One that is still running is killed and
/// then left behind: a program stuck inside a driver call does not end when it is
/// killed, and waiting for it would leave the caller stuck as well.
pub(crate) fn output_within(cmd: &mut Command, limit: Duration) -> Option<String> {
    let mut child = cmd
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + limit;
    let exit = loop {
        match child.try_wait() {
            Ok(Some(exit)) => break exit,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(5)),
            _ => {
                let _ = child.kill();
                // A killed program is normally gone at once. Give it a moment, so that
                // it is not left for Windows to tidy up, but no longer than that.
                for _ in 0..10 {
                    if !matches!(child.try_wait(), Ok(None)) {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                return None;
            }
        }
    };
    // The answer is a line or two, far less than the pipe holds, so the program never
    // waits on us to read it and has already written it all.
    let mut text = String::new();
    child.stdout.take()?.read_to_string(&mut text).ok()?;
    exit.success().then_some(text)
}

/// The card's name and memory, from nvidia-smi; `None` when there is no nvidia-smi,
/// it fails, or it does not answer within [`STATUS_LIMIT`].
pub fn gpu() -> Option<Gpu> {
    let mut cmd = Command::new("nvidia-smi");
    cmd.args(["--query-gpu=name,memory.used,memory.total", "--format=csv,noheader,nounits"]);
    let text = output_within(&mut cmd, STATUS_LIMIT)?;
    let cols: Vec<&str> = text.lines().next()?.split(',').map(str::trim).collect();
    Some(Gpu {
        name: (*cols.first()?).to_owned(),
        used_mb: cols.get(1)?.parse().ok()?,
        total_mb: cols.get(2)?.parse().ok()?,
    })
}

/// The time left until `deadline`, or `None` when it has passed.
fn time_left(deadline: Instant) -> Option<Duration> {
    let left = deadline.saturating_duration_since(Instant::now());
    (!left.is_zero()).then_some(left)
}

/// Connects to `host:port`, trying every address the host resolves to, IPv4 first.
fn connect(host: &str, port: u16, deadline: Instant) -> Option<TcpStream> {
    config::resolve(host, port).into_iter().find_map(|addr| {
        let left = time_left(deadline)?;
        // A listening server on this PC accepts in well under a millisecond, while
        // Windows keeps retrying a refused connection for about two seconds; cap the wait.
        let wait = if addr.ip().is_loopback() { left.min(Duration::from_millis(200)) } else { left };
        TcpStream::connect_timeout(&addr, wait).ok()
    })
}

/// A small blocking HTTP GET for `http://host:port` endpoints on this PC. `key`, when
/// given, is sent as the bearer token that a server started with `--api-key` asks for.
///
/// Returns the status code and the body, or `None` when there was no usable answer.
/// Connecting, sending and reading are all over by `deadline`, however the server
/// behaves: one that stops answering part-way, or sends a byte now and then, costs no
/// more time than one that is not there. What had arrived by then is what is returned.
pub fn http_get(root_url: &str, path: &str, key: Option<&str>, deadline: Instant) -> Option<(u16, String)> {
    let endpoint = config::parse_endpoint(root_url)?;
    if endpoint.https {
        return None;
    }
    let mut stream = connect(&endpoint.host, endpoint.port, deadline)?;
    let mut request = format!("GET {path} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n", endpoint.authority);
    if let Some(key) = key {
        request.push_str(&format!("Authorization: Bearer {key}\r\n"));
    }
    request.push_str("\r\n");
    // Sent with one call, so the request travels in one piece. Written a part at a
    // time it arrives as several, and a simple server answers the first and hangs up.
    stream.set_write_timeout(Some(time_left(deadline)?)).ok()?;
    stream.write_all(request.as_bytes()).ok()?;
    let mut raw = Vec::new();
    let mut piece = [0u8; 16 * 1024];
    while raw.len() < MAX_RESPONSE_BYTES {
        // The limit on each read is the time left for all of them.
        let Some(left) = time_left(deadline) else { break };
        if stream.set_read_timeout(Some(left)).is_err() {
            break;
        }
        let room = piece.len().min(MAX_RESPONSE_BYTES - raw.len());
        match stream.read(&mut piece[..room]) {
            Ok(0) => break,
            Ok(n) => raw.extend_from_slice(&piece[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
    parse_response(&raw)
}

/// Reads the status code and body out of a raw HTTP response. Works on bytes
/// throughout, so no input can make it panic (a character cut in two by a chunk
/// boundary is whole again once the chunks are joined).
fn parse_response(raw: &[u8]) -> Option<(u16, String)> {
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = String::from_utf8_lossy(&raw[..split]);
    let body = &raw[split + 4..];
    let mut lines = head.split("\r\n");
    let status: u16 = lines.next()?.split_whitespace().nth(1)?.parse().ok()?;
    let chunked = lines.any(|line| {
        line.split_once(':').is_some_and(|(name, value)| {
            name.trim().eq_ignore_ascii_case("transfer-encoding")
                && value.to_ascii_lowercase().contains("chunked")
        })
    });
    let body = if chunked { dechunk(body) } else { body.to_vec() };
    Some((status, String::from_utf8_lossy(&body).into_owned()))
}

fn dechunk(body: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut rest = body;
    while let Some(line_end) = rest.windows(2).position(|w| w == b"\r\n") {
        let size_text = rest[..line_end].split(|b| *b == b';').next().unwrap_or_default();
        let Some(size) = std::str::from_utf8(size_text)
            .ok()
            .and_then(|text| usize::from_str_radix(text.trim(), 16).ok())
        else {
            break;
        };
        let data = &rest[line_end + 2..];
        if size == 0 || data.len() < size {
            break;
        }
        out.extend_from_slice(&data[..size]);
        rest = &data[size..];
        rest = rest.strip_prefix(b"\r\n").unwrap_or(rest);
    }
    out
}

/// [`http_get`] at the configured address, with the configured key.
pub(crate) fn get(cfg: &Config, path: &str, deadline: Instant) -> Option<(u16, String)> {
    http_get(&cfg.provider.root_url(), path, cfg.provider.key_to_send(), deadline)
}

pub fn is_healthy(cfg: &Config) -> bool {
    answer_at(cfg, Instant::now() + STATUS_LIMIT) == Answer::Ready
}

fn served_model(cfg: &Config, deadline: Instant) -> Option<String> {
    let (status, body) = get(cfg, "/v1/models", deadline)?;
    if status != 200 {
        return None;
    }
    let json: serde_json::Value = serde_json::from_str(&body).ok()?;
    json["data"][0]["id"].as_str().map(str::to_owned)
}

/// The context size the running server really uses (llama-server's `/props`).
fn served_context(cfg: &Config, deadline: Instant) -> Option<u64> {
    let (status, body) = get(cfg, "/props", deadline)?;
    if status != 200 {
        return None;
    }
    context_in_props(&body)
}

fn context_in_props(body: &str) -> Option<u64> {
    let json: serde_json::Value = serde_json::from_str(body).ok()?;
    json["default_generation_settings"]["n_ctx"].as_u64().filter(|n| *n > 0)
}

fn read_pid_file() -> Option<PidFile> {
    serde_json::from_str(&std::fs::read_to_string(pid_file()).ok()?).ok()
}

/// The pid of the running llama-server that this tool started (through [`start`],
/// whether from the agent or `llamactl`), or `None` when no server is running or the
/// one that runs was started some other way.
pub fn tracked_pid() -> Option<u32> {
    if let Some((pid, _)) = strata::tracked() {
        return Some(pid);
    }
    let pid = read_pid_file()?.pid;
    processes().iter().any(|(p, _)| *p == pid).then_some(pid)
}

/// What answered at the configured address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Answer {
    Ready,
    /// llama-server's "the model is still loading".
    Loading,
    Nothing,
}

/// What `/health` answers at the configured address.
fn answer_at(cfg: &Config, deadline: Instant) -> Answer {
    if cfg.server.engine == "strata" {
        return match get(cfg, "/health", deadline) {
            Some((200, body)) => match serde_json::from_str::<serde_json::Value>(&body) {
                Ok(h) if h["service"] == "strata" && h["status"] == "ok" => {
                    if h["loaded"] == false { Answer::Loading } else { Answer::Ready }
                }
                _ => Answer::Nothing,
            },
            Some((503, _)) => Answer::Loading,
            _ => Answer::Nothing,
        };
    }
    match get(cfg, "/health", deadline).map(|(code, _)| code) {
        Some(200) => Answer::Ready,
        Some(503) => Answer::Loading,
        _ => Answer::Nothing,
    }
}

/// What the model server said about itself when asked at the configured address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Probe {
    answer: Answer,
    model: Option<String>,
    context_window: Option<u64>,
}

impl Probe {
    /// What an address gives where nothing answers.
    pub(crate) fn nothing() -> Self {
        Self { answer: Answer::Nothing, model: None, context_window: None }
    }
}

/// Asks the server at the configured address whether it is ready and, when it is,
/// which model it serves and with what context size. A server on another computer is
/// not asked.
///
/// Takes `limit` at most, all the questions together. A server that answers the first
/// and then goes quiet is still reported as ready, only without what it did not say.
pub fn probe(cfg: &Config, limit: Duration) -> Probe {
    if !cfg.provider.is_local() {
        return Probe::nothing();
    }
    let deadline = Instant::now() + limit;
    let answer = answer_at(cfg, deadline);
    if answer != Answer::Ready {
        return Probe { answer, ..Probe::nothing() };
    }
    // Asked side by side, so a slow answer to one does not use up the other's time.
    let (model, context_window) = std::thread::scope(|s| {
        let model = s.spawn(|| served_model(cfg, deadline));
        let context_window = served_context(cfg, deadline);
        (model.join().ok().flatten(), context_window)
    });
    Probe { answer, model, context_window }
}

fn plain_duration(secs: u64) -> String {
    match secs {
        0..120 => format!("{secs} seconds"),
        120..7200 => format!("{} minutes", secs / 60),
        _ => format!("{} hours", secs / 3600),
    }
}

fn list_processes(procs: &[Proc]) -> String {
    let parts: Vec<String> = procs
        .iter()
        .map(|p| match p.port {
            Some(port) => format!("pid {} on port {port}", p.pid),
            None => format!("pid {}", p.pid),
        })
        .collect();
    parts.join(", ")
}

/// Why the configured addresses cannot work together, if they cannot.
fn address_mismatch(cfg: &Config) -> Option<String> {
    if !cfg.provider.is_local() {
        return None;
    }
    let (_, port) = cfg.provider.host_port()?;
    (port != cfg.server.port).then(|| {
        format!(
            "provider.base_url ({}) uses port {port}, but server.port is {}, so the server would \
             listen where nothing looks for it. Set the two to the same port.",
            cfg.provider.base_url, cfg.server.port
        )
    })
}

/// The state and the sentence for the person, from what was observed.
/// `tracked` is the pid and uptime in seconds of the server this tool started.
fn describe(cfg: &Config, procs: &[Proc], tracked: Option<(u32, u64)>, answer: Answer) -> (State, String) {
    let root = cfg.provider.root_url();
    if !cfg.provider.is_local() {
        let mut message = format!(
            "The model is reached at {}, which is not on this PC, so this tool does not watch or control it.",
            cfg.provider.base_url
        );
        if !procs.is_empty() {
            message.push_str(&format!(" A llama-server is running here as well ({}).", list_processes(procs)));
        }
        return (State::Remote, message);
    }
    match answer {
        Answer::Ready if tracked.is_some() || procs.is_empty() => {
            (State::Ready, "The model is loaded and ready.".to_owned())
        }
        Answer::Ready => (
            State::Ready,
            "The model is loaded and ready. (This server was started outside this tool.)".to_owned(),
        ),
        Answer::Loading => {
            (State::Loading, "The server is starting; the model is still loading.".to_owned())
        }
        Answer::Nothing if procs.is_empty() => (State::Stopped, "The server is stopped.".to_owned()),
        Answer::Nothing => match tracked {
            Some((pid, uptime)) => {
                let wanted = cfg.provider.host_port().map(|(_, port)| port);
                let actual = procs.iter().find(|p| p.pid == pid).and_then(|p| p.port);
                if let (Some(wanted), Some(actual)) = (wanted, actual)
                    && wanted != actual
                {
                    (
                        State::NotAnswering,
                        format!(
                            "The server is running (pid {pid}) on port {actual}, but provider.base_url \
                             ({}) uses port {wanted}, so nothing answers there. Make provider.base_url \
                             and server.port the same, then restart the server.",
                            cfg.provider.base_url
                        ),
                    )
                } else if uptime < QUIET_START_SECS {
                    (State::Loading, "The server is starting; the model is still loading.".to_owned())
                } else {
                    (
                        State::NotAnswering,
                        format!(
                            "The server has been running for {} (pid {pid}), but nothing answers at \
                             {root}. Check that provider.base_url matches server.host and \
                             server.port, and look at the server log.",
                            plain_duration(uptime)
                        ),
                    )
                }
            }
            None => {
                let wanted = cfg.provider.host_port().map(|(_, port)| port);
                let on_our_port = procs.iter().any(|p| p.port.is_some() && p.port == wanted);
                let message = if on_our_port {
                    format!(
                        "A llama-server that this tool did not start is running ({}), but it does not \
                         answer at {root}. It may still be starting.",
                        list_processes(procs)
                    )
                } else {
                    format!(
                        "Another llama-server is running that this tool did not start ({}), and nothing \
                         answers at {root}. Only one fits in GPU memory: stop that one before starting \
                         this one.",
                        list_processes(procs)
                    )
                };
                (State::Foreign, message)
            }
        },
    }
}

pub fn status(cfg: &Config) -> Status {
    // The process list, the GPU query and the probe are independent; run them side by
    // side so the plugin's frequent polls stay fast.
    let (processes, gpu, probe) = std::thread::scope(|s| {
        let gpu = s.spawn(gpu);
        let probe = s.spawn(|| probe(cfg, STATUS_LIMIT));
        let processes = processes();
        (processes, gpu.join().ok().flatten(), probe.join().unwrap_or_else(|_| Probe::nothing()))
    });
    status_from(cfg, &processes, gpu, probe)
}

/// [`status`] from readings the caller has taken itself: the running llama-server
/// processes as (pid, memory in KB), the GPU, and the server's answers (see [`probe`]).
/// `llamactl stats` reads every process and more of the GPU anyway and passes those in,
/// so nothing is run or asked twice.
pub fn status_from(cfg: &Config, processes: &[(u32, u64)], gpu: Option<Gpu>, probe: Probe) -> Status {
    let Probe { answer, model, context_window: served_context } = probe;
    if cfg.server.engine == "strata" {
        return strata::status(cfg, gpu, answer == Answer::Ready, answer == Answer::Loading, model, served_context);
    }
    let procs = with_ports(processes);
    let running = !procs.is_empty();
    let tracked = read_pid_file().filter(|p| procs.iter().any(|proc| proc.pid == p.pid));
    let uptime_secs = tracked.as_ref().map(|p| now_unix().saturating_sub(p.started_unix));
    let tracked_pid = tracked.as_ref().map(|p| p.pid);
    let (state, mut message) = describe(cfg, &procs, tracked_pid.zip(uptime_secs), answer);
    if let Some(actual) = served_context.filter(|&n| n != cfg.provider.context_window) {
        message = format!(
            "llama.cpp reports {actual} context tokens per slot. Moon requested {}. Check memory and parallel slots before continuing.",
            cfg.provider.context_window
        );
    }
    let wanted_port = cfg.provider.host_port().map(|(_, port)| port);
    let pid = tracked_pid
        .or_else(|| procs.iter().find(|p| p.port.is_some() && p.port == wanted_port).map(|p| p.pid))
        .or_else(|| procs.first().map(|p| p.pid));
    let ram_kb: u64 = processes.iter().map(|(_, kb)| kb).sum();
    let healthy = answer == Answer::Ready;
    Status {
        engine: cfg.server.engine.clone(),
        telemetry: None,
        running,
        healthy,
        loading: state == State::Loading,
        pid,
        model,
        base_url: cfg.provider.base_url.clone(),
        context_window: served_context.unwrap_or(cfg.provider.context_window),
        configured_context_window: cfg.provider.context_window,
        configured_model: cfg.provider.model.clone(),
        gpu,
        server_ram_mb: running.then_some(ram_kb / 1024),
        uptime_secs,
        message,
        state,
        tracked: tracked_pid.is_some(),
    }
}

fn launch_args(cfg: &Config) -> Vec<String> {
    let s = &cfg.server;
    let mut args = vec!["-m".to_owned(), s.model_path.clone()];
    if !s.mmproj_path.trim().is_empty() {
        args.push("--mmproj".into());
        args.push(s.mmproj_path.clone());
    }
    args.extend(s.extra_args.iter().cloned());
    args.extend(["-c".to_owned(), cfg.provider.context_window.to_string()]);
    if !s.alias.trim().is_empty() {
        args.extend(["--alias".to_owned(), s.alias.clone()]);
    }
    args.extend([
        "--host".to_owned(),
        s.host.clone(),
        "--port".to_owned(),
        s.port.to_string(),
    ]);
    args
}

/// New llama.cpp builds let us pin the fit planner's lower bound. Probe
/// before passing the flag so old binaries still start. Read concurrently:
/// the help text is larger than the default Windows pipe buffer.
fn supports_fit_context(exe: &str) -> bool {
    let Ok(mut child) = quiet(exe).arg("--help").stdout(Stdio::piped()).stderr(Stdio::null()).spawn() else {
        return false;
    };
    let Some(pipe) = child.stdout.take() else { return false };
    let reader = std::thread::spawn(move || {
        let mut output = Vec::new();
        pipe.take(2 * 1024 * 1024).read_to_end(&mut output).is_ok()
            && String::from_utf8_lossy(&output).contains("--fit-ctx")
    });
    let deadline = Instant::now() + Duration::from_secs(4);
    loop {
        match child.try_wait() {
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
            Ok(Some(exit)) if exit.success() => return reader.join().unwrap_or(false),
            _ => {
                let _ = child.kill();
                return false;
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Started {
    New(u32),
    AlreadyRunning(u32),
}

/// Held while a server is started or stopped, so only one program does either at a time.
///
/// Two parts: a Windows named mutex, shared by every process (the agent runs once per
/// chat and the plugin runs `llamactl` besides), and a plain mutex for the threads of
/// this process. The second also keeps two [`StdHandlesNotInherited`] guards from
/// overlapping, which would let a server inherit our output pipe; `spawn_detached`
/// takes this lock as an argument so it cannot be called without it.
struct ControlLock {
    _across_processes: NamedLock,
    _within_process: MutexGuard<'static, ()>,
}

const CONTROL_LOCK_NAME: &str = "RustHarness.llama-server.control";
/// Well under the 45 seconds the plugin gives `llamactl start`.
const CONTROL_LOCK_WAIT: Duration = Duration::from_secs(20);

impl ControlLock {
    fn acquire() -> Result<Self> {
        Self::acquire_as(CONTROL_LOCK_NAME, CONTROL_LOCK_WAIT)
    }

    fn acquire_as(name: &str, wait: Duration) -> Result<Self> {
        static WITHIN_PROCESS: Mutex<()> = Mutex::new(());
        let within = WITHIN_PROCESS.lock().unwrap_or_else(PoisonError::into_inner);
        match NamedLock::acquire(name, wait) {
            Ok(across) => Ok(Self { _across_processes: across, _within_process: within }),
            Err(LockError::Busy) => bail!(
                "another program has been starting or stopping the server for {} seconds; \
                 try again in a moment",
                wait.as_secs()
            ),
            Err(LockError::Os(e)) => {
                bail!("could not take the lock that keeps two servers from starting at once: {e}")
            }
        }
    }
}

/// What `start` should do, given what is running.
#[derive(Debug, PartialEq, Eq)]
enum StartPlan {
    Launch,
    AlreadyRunning(u32),
    Refuse(String),
}

/// `tracked` is the pid this tool started, if it is still running. `answers` says
/// whether a llama-server (ready or loading) answers at the configured address.
fn plan_start(cfg: &Config, procs: &[Proc], tracked: Option<u32>, answers: impl FnOnce() -> bool) -> StartPlan {
    let wanted = cfg.server.port;
    if let Some(pid) = tracked {
        return match procs.iter().find(|p| p.pid == pid).and_then(|p| p.port) {
            Some(actual) if actual != wanted => StartPlan::Refuse(format!(
                "The server is already running (pid {pid}) on port {actual}, but server.port is now \
                 {wanted}. Restart the server to use the new port, or set server.port and \
                 provider.base_url back to port {actual}."
            )),
            _ => StartPlan::AlreadyRunning(pid),
        };
    }
    if procs.is_empty() {
        return StartPlan::Launch;
    }
    // A llama-server this tool did not start. It counts as ours to use when it sits on
    // the configured port, or when something answers at the configured address.
    if let Some(ours) = procs.iter().find(|p| p.port == Some(wanted)) {
        return StartPlan::AlreadyRunning(ours.pid);
    }
    if answers() {
        return StartPlan::AlreadyRunning(procs[0].pid);
    }
    StartPlan::Refuse(format!(
        "Another llama-server is already running that this tool did not start ({}), and nothing \
         answers at {}. Only one fits in GPU memory, so a second one was not started. Stop that \
         one first, or set server.port and provider.base_url to its port.",
        list_processes(procs),
        cfg.provider.root_url()
    ))
}

/// Launches the server detached and returns at once; the model then takes a while to load.
///
/// Fails at once, without launching, when the settings cannot work (a local
/// `provider.base_url` on a different port than `server.port`) or when a llama-server
/// that is not ours to use is already running.
pub fn start(cfg: &Config) -> Result<Started> {
    if let Some(problem) = address_mismatch(cfg) {
        bail!(problem);
    }
    let lock = ControlLock::acquire()?;
    if cfg.provider.is_local() {
        crate::image::release()?;
    }
    if cfg.server.engine == "strata" {
        if !processes().is_empty() {
            bail!("Stop the running llama.cpp server before starting Strata.");
        }
        return strata::start(cfg);
    }
    if cfg.server.engine != "llama.cpp" {
        bail!("Unrecognized local inference engine: {}", cfg.server.engine);
    }
    if strata::tracked().is_some() {
        bail!("Stop the running Strata instance before starting llama.cpp.");
    }
    // Looked at only now, with the lock held: a start that ran just before this one
    // has finished and its server is in the list.
    let processes = processes();
    let procs = with_ports(&processes);
    let tracked = read_pid_file().map(|p| p.pid).filter(|pid| procs.iter().any(|p| p.pid == *pid));
    let answers =
        || cfg.provider.is_local() && answer_at(cfg, Instant::now() + STATUS_LIMIT) != Answer::Nothing;
    match plan_start(cfg, &procs, tracked, answers) {
        StartPlan::AlreadyRunning(pid) => return Ok(Started::AlreadyRunning(pid)),
        StartPlan::Refuse(why) => bail!(why),
        StartPlan::Launch => {}
    }
    let s = &cfg.server;
    if cfg.provider.is_local() && connect(&s.host, s.port, Instant::now() + Duration::from_millis(350)).is_some() {
        bail!("Port {} is already occupied. Stop the other listener or choose a free port.", s.port);
    }
    if !Path::new(&s.exe).is_file() {
        bail!("llama-server was not found at {}. Choose the server program on the Local model page.", s.exe);
    }
    if !Path::new(&s.model_path).is_file() {
        bail!("the model file was not found at {}. Choose a model on the Local model page.", s.model_path);
    }
    for bad in ["-ngl", "--n-gpu-layers", "-ot", "--override-tensor"] {
        if s.extra_args.iter().any(|a| a == bad) {
            bail!("server.extra_args contains {bad}, which breaks --fit and crashes the GPU load");
        }
    }
    std::fs::create_dir_all(crate::logs_dir())?;
    // The launch starts an empty log; keep the last run's, which says why it ended.
    keep_previous_log(&log_file(), &previous_log_file());
    let mut args = launch_args(cfg);
    if args.windows(2).any(|p| (p[0] == "--fit" || p[0] == "-fit") && p[1] == "on")
        && !args.iter().any(|p| p == "--fit-ctx" || p == "-fitc")
        && supports_fit_context(&s.exe)
    {
        args.extend(["--fit-ctx".to_owned(), cfg.provider.context_window.to_string()]);
    }
    // RUSTHARNESS_FORCE_WMI=1 skips the direct launch, to exercise the fallback by hand.
    let force_wmi = std::env::var_os("RUSTHARNESS_FORCE_WMI").is_some_and(|v| v == "1");
    let direct = if force_wmi {
        Err(anyhow!("direct launch skipped (RUSTHARNESS_FORCE_WMI=1)"))
    } else {
        spawn_detached(&lock, &s.exe, &args)
    };
    let (pid, via_wmi) = match direct {
        Ok(pid) => (pid, false),
        Err(first) => {
            let pid = spawn_via_wmi(&s.exe, &args)
                .map_err(|second| anyhow!("could not start the server: {first}; then: {second}"))?;
            (pid, true)
        }
    };
    // Recorded straight away, so a status check never finds the new server untracked.
    let record = PidFile { pid, started_unix: now_unix() };
    crate::write_atomic(&pid_file(), serde_json::to_string(&record)?.as_bytes())?;
    if via_wmi {
        // Windows only told us a process was created; make sure it did not exit at
        // once (bad argument, missing DLL).
        std::thread::sleep(Duration::from_millis(500));
        if !self::processes().iter().any(|(p, _)| *p == pid) {
            let _ = std::fs::remove_file(pid_file());
            bail!("the server exited right after starting; see {}", log_file().display());
        }
    }
    Ok(Started::New(pid))
}

/// Moves the current log aside as the previous one (replacing an older one), so the
/// reason a server crashed is still there after the next start. An empty or missing
/// log is left alone, and so is the previous one.
fn keep_previous_log(log: &Path, previous: &Path) {
    if !std::fs::metadata(log).is_ok_and(|m| m.is_file() && m.len() > 0) {
        return;
    }
    // If something still holds the log open the rename is refused; copy it instead.
    if std::fs::rename(log, previous).is_err() {
        let _ = std::fs::copy(log, previous);
    }
}

/// The folder to run the server in: the one its program is in. A bare file name
/// such as `llama-server.exe` has none, so the caller's folder is kept.
fn exe_dir(exe: &str) -> Option<PathBuf> {
    Path::new(exe).parent().filter(|p| !p.as_os_str().is_empty()).map(PathBuf::from)
}

fn spawn_detached(_lock: &ControlLock, exe: &str, args: &[String]) -> Result<u32> {
    let launch = || -> std::io::Result<u32> {
        let log = std::fs::File::create(log_file())?;
        let mut cmd = Command::new(exe);
        cmd.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::from(log.try_clone()?))
            .stderr(Stdio::from(log))
            // Breaking away from the caller's job keeps the server alive when the caller
            // exits. A job that forbids it answers "access denied"; the caller then falls back.
            .creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP | CREATE_BREAKAWAY_FROM_JOB);
        if let Some(dir) = exe_dir(exe) {
            cmd.current_dir(dir);
        }
        let _guard = StdHandlesNotInherited::new();
        cmd.spawn().map(|child| child.id())
    };
    launch().context("launching llama-server")
}

/// Win32 calls: keeping our own stdin/stdout/stderr out of the server, and reading
/// another process's command line.
mod win {
    use std::ffi::c_void;
    pub type Handle = *mut c_void;
    pub const STD_HANDLES: [u32; 3] = [-10i32 as u32, -11i32 as u32, -12i32 as u32];
    pub const HANDLE_FLAG_INHERIT: u32 = 1;
    pub const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    /// `ProcessCommandLineInformation`: a `UNICODE_STRING` followed by its text.
    pub const PROCESS_COMMAND_LINE_INFORMATION: u32 = 60;

    #[repr(C)]
    pub struct UnicodeString {
        /// Length of the text in bytes.
        pub length: u16,
        pub maximum_length: u16,
        pub buffer: *const u16,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        pub fn GetStdHandle(which: u32) -> Handle;
        pub fn GetHandleInformation(handle: Handle, flags: *mut u32) -> i32;
        pub fn SetHandleInformation(handle: Handle, mask: u32, flags: u32) -> i32;
        pub fn OpenProcess(access: u32, inherit: i32, pid: u32) -> Handle;
        pub fn CloseHandle(handle: Handle) -> i32;
    }

    #[link(name = "ntdll")]
    unsafe extern "system" {
        pub fn NtQueryInformationProcess(
            process: Handle,
            class: u32,
            info: *mut c_void,
            length: u32,
            returned: *mut u32,
        ) -> i32;
    }
}

/// While alive, our standard handles are not inheritable.
///
/// `CreateProcess` hands every inheritable handle to the child. Without this the
/// server would keep the pipe the caller reads our output from open for as long as
/// it runs, so a caller that reads to end-of-file would hang after `start`.
///
/// Two of these must never be alive at once in one process: the second would find the
/// flag already cleared and restore nothing, and the first would switch inheritance
/// back on while the second's server was being created. It is only made inside
/// `spawn_detached`, which runs under the [`ControlLock`].
struct StdHandlesNotInherited(Vec<win::Handle>);

impl StdHandlesNotInherited {
    fn new() -> Self {
        let mut cleared = Vec::new();
        for which in win::STD_HANDLES {
            // SAFETY: plain Win32 calls on handles owned by this process; failures are ignored.
            unsafe {
                let h = win::GetStdHandle(which);
                if h.is_null() || h as isize == -1 || cleared.contains(&h) {
                    continue;
                }
                let mut flags = 0u32;
                if win::GetHandleInformation(h, &mut flags) != 0
                    && flags & win::HANDLE_FLAG_INHERIT != 0
                    && win::SetHandleInformation(h, win::HANDLE_FLAG_INHERIT, 0) != 0
                {
                    cleared.push(h);
                }
            }
        }
        Self(cleared)
    }
}

impl Drop for StdHandlesNotInherited {
    fn drop(&mut self) {
        for &h in &self.0 {
            // SAFETY: restores the flag cleared in `new` on the same handle.
            unsafe {
                win::SetHandleInformation(h, win::HANDLE_FLAG_INHERIT, win::HANDLE_FLAG_INHERIT);
            }
        }
    }
}

/// Quotes one argument the way the C runtime splits a Windows command line.
fn quote_arg(arg: &str) -> String {
    if !arg.is_empty() && !arg.contains([' ', '\t', '"']) {
        return arg.to_owned();
    }
    let mut out = String::from('"');
    let mut backslashes = 0;
    for c in arg.chars() {
        match c {
            '\\' => backslashes += 1,
            '"' => {
                out.extend(std::iter::repeat_n('\\', backslashes * 2 + 1));
                out.push('"');
                backslashes = 0;
                continue;
            }
            _ => {}
        }
        if c != '\\' {
            out.extend(std::iter::repeat_n('\\', backslashes));
            backslashes = 0;
            out.push(c);
        }
    }
    out.extend(std::iter::repeat_n('\\', backslashes * 2));
    out.push('"');
    out
}

/// The PowerShell that asks WMI to create a process. It is a constant: the command
/// line and the folder reach it through environment variables and are only ever used
/// as values, never as script text. (Pasting them into the script is not safe even
/// with `'` doubled: PowerShell also ends a `'...'` string at the curly quotes
/// U+2018, U+2019, U+201A and U+201B, which a path such as `C:\Users\Dan’s PC` holds.)
const WMI_SCRIPT: &str = "$ErrorActionPreference = 'Stop'; \
     $si = New-CimInstance -ClassName Win32_ProcessStartup -ClientOnly -Property @{ ShowWindow = [uint16]0 }; \
     $a = @{ CommandLine = $env:RH_WMI_COMMAND_LINE; ProcessStartupInformation = $si }; \
     if ($env:RH_WMI_DIRECTORY) { $a.CurrentDirectory = $env:RH_WMI_DIRECTORY }; \
     $r = Invoke-CimMethod -ClassName Win32_Process -MethodName Create -Arguments $a; \
     if ($r.ReturnValue -ne 0) { [Console]::Out.Write('error ' + $r.ReturnValue); exit 1 }; \
     [Console]::Out.Write($r.ProcessId)";
const WMI_COMMAND_LINE_VAR: &str = "RH_WMI_COMMAND_LINE";
const WMI_DIRECTORY_VAR: &str = "RH_WMI_DIRECTORY";

/// What to ask WMI to create.
#[derive(Debug, PartialEq, Eq)]
struct WmiLaunch {
    command_line: String,
    /// `None` keeps the folder WMI's host process uses.
    directory: Option<String>,
}

fn wmi_launch(exe: &str, args: &[String], log: &Path) -> WmiLaunch {
    let mut all = vec![exe.to_owned()];
    all.extend(args.iter().cloned());
    all.extend(["--log-file".to_owned(), log.display().to_string()]);
    all.extend(["--log-colors".to_owned(), "off".to_owned()]);
    let quoted: Vec<String> = all.iter().map(|a| quote_arg(a)).collect();
    WmiLaunch {
        command_line: quoted.join(" "),
        directory: exe_dir(exe).map(|dir| dir.display().to_string()),
    }
}

/// The PowerShell run that performs a [`WmiLaunch`].
fn wmi_command(launch: &WmiLaunch) -> Command {
    let mut cmd = quiet("powershell");
    cmd.args(["-NoProfile", "-NonInteractive", "-Command", WMI_SCRIPT])
        .env(WMI_COMMAND_LINE_VAR, &launch.command_line);
    match &launch.directory {
        Some(dir) => cmd.env(WMI_DIRECTORY_VAR, dir),
        None => cmd.env_remove(WMI_DIRECTORY_VAR),
    };
    cmd
}

fn wmi_create(launch: &WmiLaunch) -> Result<u32> {
    let out = wmi_command(launch).output().context("running PowerShell for the fallback launch")?;
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        bail!(
            "Windows refused to create the process ({})",
            if stdout.is_empty() { stderr.trim().lines().next().unwrap_or("no details") } else { &stdout }
        );
    }
    stdout.parse().map_err(|_| anyhow!("unexpected answer from the fallback launch: {stdout}"))
}

/// Fallback for when the caller sits in a job that forbids breakaway: ask Windows'
/// management service (WMI) to create the process. WMI's host process creates it, so it
/// is outside the caller's job and inherits none of the caller's handles.
///
/// For the same reason the server gets the environment of WMI's host process, not the
/// caller's: variables set only for the caller (`CUDA_VISIBLE_DEVICES`, `LLAMA_ARG_*`,
/// a changed `PATH`) do not reach a server started this way.
///
/// The server is launched directly (no cmd.exe in between, so the pid is the server's)
/// with a hidden window, and writes its own log through `--log-file`.
fn spawn_via_wmi(exe: &str, args: &[String]) -> Result<u32> {
    let log = log_file();
    // Start from an empty log, as the direct launch does.
    std::fs::File::create(&log).context("creating the server log")?;
    wmi_create(&wmi_launch(exe, args, &log))
}

/// What `stop` should do, given what is running.
#[derive(Debug, PartialEq, Eq)]
enum StopPlan {
    Nothing,
    Stop(u32),
    LeaveAlone(String),
}

/// `tracked` is the pid this tool started, if it is still running; `port` is `server.port`.
fn plan_stop(procs: &[Proc], tracked: Option<u32>, port: u16) -> StopPlan {
    if let Some(pid) = tracked {
        return StopPlan::Stop(pid);
    }
    if procs.is_empty() {
        return StopPlan::Nothing;
    }
    let on_our_port: Vec<&Proc> = procs.iter().filter(|p| p.port == Some(port)).collect();
    if let [only] = on_our_port.as_slice() {
        return StopPlan::Stop(only.pid);
    }
    StopPlan::LeaveAlone(format!(
        "A llama-server is running that this tool did not start ({}), and it is not the one on \
         server.port {port}, so it was left running. Close it yourself, for example in Task Manager.",
        list_processes(procs)
    ))
}

/// Stops the server and returns how many processes were stopped (0 or 1).
///
/// Only one server is ever stopped: the one this tool started or, when there is none,
/// the single llama-server whose command line puts it on the configured `server.port`.
/// Any other llama-server is left running; if that is all there is, this fails and
/// says what is running.
pub fn stop() -> Result<usize> {
    stop_for(&Config::load().unwrap_or_default())
}

pub fn is_running(cfg: &Config, pid: u32) -> bool {
    if cfg.server.engine == "strata" {
        strata::tracked().is_some_and(|(p, _)| p == pid)
    } else {
        processes().iter().any(|(p, _)| *p == pid)
    }
}

pub fn stop_for(cfg: &Config) -> Result<usize> {
    let port = cfg.server.port;
    let _lock = ControlLock::acquire()?;
    if cfg.server.engine == "strata" {
        return strata::stop(cfg);
    }
    let procs = with_ports(&processes());
    let tracked = read_pid_file().map(|p| p.pid).filter(|pid| procs.iter().any(|p| p.pid == *pid));
    let pid = match plan_stop(&procs, tracked, port) {
        StopPlan::Nothing => {
            let _ = std::fs::remove_file(pid_file());
            return Ok(0);
        }
        StopPlan::LeaveAlone(why) => bail!(why),
        StopPlan::Stop(pid) => pid,
    };
    let killed = quiet("taskkill").args(["/PID", &pid.to_string(), "/T", "/F"]).output();
    let gone = || !processes().iter().any(|(p, _)| *p == pid);
    let mut stopped = gone();
    for _ in 0..20 {
        if stopped {
            break;
        }
        std::thread::sleep(Duration::from_millis(250));
        stopped = gone();
    }
    if !stopped {
        let why = killed
            .ok()
            .map(|out| String::from_utf8_lossy(&out.stderr).trim().lines().next().unwrap_or("").to_owned())
            .filter(|line| !line.is_empty())
            .unwrap_or_else(|| "Windows gave no reason".to_owned());
        bail!("the server (pid {pid}) is still running: {why}");
    }
    let _ = std::fs::remove_file(pid_file());
    Ok(1)
}

fn tail_of(path: &Path, lines: usize) -> String {
    let Ok(bytes) = std::fs::read(path) else {
        return String::new();
    };
    let text = String::from_utf8_lossy(&bytes);
    let all: Vec<&str> = text.lines().collect();
    all[all.len().saturating_sub(lines)..].join("\n")
}

/// The last `lines` lines of the server log.
pub fn log_tail(lines: usize) -> String {
    if Config::load().is_ok_and(|cfg| cfg.server.engine == "strata") {
        return strata::logs(lines, false);
    }
    tail_of(&log_file(), lines)
}

/// The last `lines` lines of the log of the run before the current one.
pub fn previous_log_tail(lines: usize) -> String {
    if Config::load().is_ok_and(|cfg| cfg.server.engine == "strata") {
        return strata::logs(lines, true);
    }
    tail_of(&previous_log_file(), lines)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake_server::{self, FakeServer, Reply};
    use std::net::TcpListener;

    fn local_config(port: u16) -> Config {
        let mut cfg = Config::default();
        cfg.provider.base_url = format!("http://127.0.0.1:{port}/v1");
        cfg.server.port = port;
        cfg
    }

    #[test]
    fn launch_args_follow_config() {
        let mut cfg = Config::default();
        let args = launch_args(&cfg);
        assert_eq!(args[0], "-m");
        assert!(!args.iter().any(|a| a == "--mmproj" || a == "--alias"));
        assert!(args.windows(2).any(|w| w[0] == "-c" && w[1] == "65536"));
        assert!(!args.iter().any(|a| a == "-ngl" || a == "-ot"));

        cfg.server.mmproj_path = "vision.gguf".into();
        cfg.server.alias = "my-model".into();
        let args = launch_args(&cfg);
        assert!(args.windows(2).any(|w| w[0] == "--mmproj" && w[1] == "vision.gguf"));
        assert!(args.windows(2).any(|w| w[0] == "--alias" && w[1] == "my-model"));
    }

    #[test]
    fn quote_arg_follows_crt_rules() {
        assert_eq!(quote_arg("-c"), "-c");
        assert_eq!(quote_arg(r"C:\llama\llama-server.exe"), r"C:\llama\llama-server.exe");
        assert_eq!(quote_arg(r"C:\My Models\a.gguf"), r#""C:\My Models\a.gguf""#);
        assert_eq!(quote_arg(r"C:\dir with space\"), r#""C:\dir with space\\""#);
        assert_eq!(quote_arg(r#"say "hi""#), r#""say \"hi\"""#);
        assert_eq!(quote_arg(""), r#""""#);
    }

    #[test]
    fn split_command_line_undoes_quote_arg() {
        let args = [
            r"C:\llama\llama-server.exe",
            "-m",
            r"C:\My Models\a.gguf",
            r"C:\dir with space\",
            r#"say "hi""#,
            "",
            r"trailing\\",
            r#"back\"slash"#,
            "--port",
            "8080",
        ];
        let line: Vec<String> = args.iter().map(|a| quote_arg(a)).collect();
        assert_eq!(split_command_line(&line.join(" ")), args);
        assert_eq!(split_command_line("  a   b\t c  "), ["a", "b", "c"]);
        assert!(split_command_line("").is_empty());
        assert_eq!(split_command_line(r#""C:\Program Files\x.exe" --flag"#), [r"C:\Program Files\x.exe", "--flag"]);
    }

    #[test]
    fn port_is_read_from_a_command_line() {
        assert_eq!(port_of_command_line(r"C:\llama\llama-server.exe -m a.gguf --port 9090 --host 0.0.0.0"), 9090);
        assert_eq!(port_of_command_line(r#""C:\my llama\llama-server.exe" --port=1234"#), 1234);
        assert_eq!(port_of_command_line("llama-server.exe -m a.gguf"), LLAMA_DEFAULT_PORT);
        assert_eq!(port_of_command_line("llama-server.exe --port nonsense"), LLAMA_DEFAULT_PORT);
        assert_eq!(port_of_command_line("llama-server.exe --port 1 --port 2"), 2);
        // The program's own path is not an option.
        assert_eq!(port_of_command_line("--port 7 -m a.gguf"), LLAMA_DEFAULT_PORT);
    }

    #[test]
    fn command_line_of_a_running_process_can_be_read() {
        let own = command_line(std::process::id()).expect("our own command line");
        let exe = std::env::current_exe().unwrap();
        let name = exe.file_stem().unwrap().to_string_lossy().into_owned();
        assert!(own.contains(&name), "{own:?} does not name {name:?}");
        assert_eq!(split_command_line(&own).len(), std::env::args().count());
        // A pid that is not a process.
        assert_eq!(command_line(u32::MAX - 3), None);
    }

    #[test]
    fn dechunk_joins_chunks() {
        assert_eq!(dechunk(b"4\r\nWiki\r\n5\r\npedia\r\n0\r\n\r\n"), b"Wikipedia");
        assert_eq!(dechunk(b"4;name=value\r\nWiki\r\n0\r\n\r\n"), b"Wiki");
        // Cut off in the middle of a chunk: what was complete is kept.
        assert_eq!(dechunk(b"4\r\nWiki\r\n5\r\npe"), b"Wiki");
        assert_eq!(dechunk(b""), b"");
        assert_eq!(dechunk(b"ffffffffffffffffffff\r\nx"), b"");
        assert_eq!(dechunk(b"ffffffffffffffff\r\nx"), b"");
    }

    #[test]
    fn a_character_split_across_chunks_is_put_back_together() {
        // "né" with the two bytes of "é" in different chunks, then a four-byte emoji in three.
        let raw = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n\
                    2\r\nn\xC3\r\n1\r\n\xA9\r\n1\r\n\xF0\r\n2\r\n\x9F\x98\r\n1\r\n\x80\r\n0\r\n\r\n";
        assert_eq!(parse_response(raw), Some((200, "né😀".to_owned())));
    }

    #[test]
    fn responses_are_parsed_whatever_the_header_looks_like() {
        assert_eq!(parse_response(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok"), Some((200, "ok".into())));
        assert_eq!(
            parse_response(b"HTTP/1.1 503 Service Unavailable\r\nTRANSFER-ENCODING:  Chunked\r\n\r\n2\r\nhi\r\n0\r\n\r\n"),
            Some((503, "hi".into()))
        );
        // "chunked" somewhere else in the head does not make the body chunked.
        assert_eq!(
            parse_response(b"HTTP/1.1 200 OK\r\nX-Note: transfer-encoding: chunked\r\n\r\n2\r\nhi"),
            Some((200, "2\r\nhi".into()))
        );
        assert_eq!(parse_response(b"HTTP/1.1 204 No Content\r\n\r\n"), Some((204, String::new())));
        // Bytes that are not UTF-8 do not stop the body from being returned.
        assert_eq!(parse_response(b"HTTP/1.1 200 OK\r\n\r\n\xFF\xFEok").map(|r| r.0), Some(200));
        for bad in [
            &b""[..],
            b"\r\n\r\n",
            b"HTTP/1.1\r\n\r\n",
            b"HTTP/1.1 abc OK\r\n\r\n",
            b"HTTP/1.1 99999 OK\r\n\r\n",
            b"HTTP/1.1 200 OK\r\nno end of head",
            b"\xFF\xFE\xFD\r\n\r\n\xFF",
        ] {
            assert_eq!(parse_response(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn no_input_makes_the_parser_panic() {
        // Every cut of a real response, then a few thousand heaps of arbitrary bytes.
        let real = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n\
                    6\r\nn\u{e9}\u{20ac}\r\n5\r\n\u{1f600}!\r\n0\r\n\r\n"
            .as_bytes();
        for cut in 0..=real.len() {
            let _ = parse_response(&real[..cut]);
            let _ = parse_response(&real[cut..]);
            let _ = dechunk(&real[cut..]);
        }
        let alphabet: &[u8] = b"\r\n\r\n0123456789abcdefF;: HTP/.\xC3\xA9\xF0\x9F\x98\x80\xFF\x00chunkedtransfer-encoding";
        let mut seed = 0x2545_F491_4F6C_DD1Du64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for _ in 0..4000 {
            let length = (next() % 120) as usize;
            let mut bytes: Vec<u8> =
                (0..length).map(|_| alphabet[(next() % alphabet.len() as u64) as usize]).collect();
            let _ = dechunk(&bytes);
            let _ = parse_response(&bytes);
            let mut framed = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n".to_vec();
            framed.append(&mut bytes);
            let _ = parse_response(&framed);
        }
    }

    fn within(limit: Duration) -> Instant {
        Instant::now() + limit
    }

    #[test]
    fn http_get_reaches_an_ipv4_server_through_the_name_localhost() {
        let response = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\n{\"\xC3\r\n3\r\n\xA9\"}\r\n0\r\n\r\n";
        let server = FakeServer::start(move |_, _| Reply::Bytes(response.to_vec()));
        let url = format!("http://localhost:{}", server.port());
        // "localhost" is also the IPv6 address ::1, where this server does not listen;
        // trying that one first would cost every request the 200 ms a connection on
        // this PC is waited for. A busy computer can cost one request as much, but not
        // each of several, so the quickest of them tells the two apart.
        let mut quickest = Duration::MAX;
        for _ in 0..5 {
            let began = Instant::now();
            let answer = http_get(&url, "/health", None, within(Duration::from_millis(1500)));
            quickest = quickest.min(began.elapsed());
            assert_eq!(answer, Some((200, "{\"é\"}".to_owned())));
        }
        assert!(quickest < Duration::from_millis(150), "the quickest request took {quickest:?}");
        eprintln!("http_get via localhost took {quickest:?}");
    }

    #[test]
    fn http_get_survives_a_server_that_talks_nonsense() {
        let server = FakeServer::start(|path, _| {
            Reply::Bytes(if path == "/nothing" { Vec::new() } else { b"\xFF\xFE garbage \r\n\r\n\xC3".to_vec() })
        });
        let url = format!("http://127.0.0.1:{}", server.port());
        assert_eq!(http_get(&url, "/health", None, within(Duration::from_millis(1500))), None);
        assert_eq!(http_get(&url, "/nothing", None, within(Duration::from_millis(1500))), None);
        assert_eq!(server.requests().len(), 2);
    }

    #[test]
    fn http_get_gives_up_quickly_when_nothing_listens() {
        // Bind, note the port, and close again: nothing listens there now.
        let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let began = Instant::now();
        assert_eq!(http_get(&format!("http://localhost:{port}"), "/health", None, within(Duration::from_millis(1500))), None);
        assert!(began.elapsed() < Duration::from_millis(1500), "took {:?}", began.elapsed());
        assert_eq!(http_get("https://localhost:1", "/", None, within(Duration::from_millis(100))), None);
        assert_eq!(http_get("nonsense://", "/", None, within(Duration::from_millis(100))), None);
        assert_eq!(http_get("", "/", None, within(Duration::from_millis(100))), None);
        // No time left at all: not even a connection is tried.
        assert_eq!(http_get(&format!("http://127.0.0.1:{port}"), "/", None, Instant::now()), None);
    }

    #[test]
    fn the_request_leaves_in_one_piece() {
        // A server as simple as they come: it reads once and answers what it got.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0u8; 2048];
            let n = stream.read(&mut request).unwrap();
            stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok").unwrap();
            String::from_utf8_lossy(&request[..n]).into_owned()
        });
        let url = format!("http://127.0.0.1:{port}");
        let answer = http_get(&url, "/slots", Some("k-1"), within(Duration::from_millis(1500)));
        assert_eq!(
            server.join().unwrap(),
            format!(
                "GET /slots HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nAuthorization: Bearer k-1\r\n\r\n"
            )
        );
        assert_eq!(answer, Some((200, "ok".to_owned())));
    }

    #[test]
    fn http_get_is_over_by_its_deadline_whatever_the_server_does() {
        let server = FakeServer::start(|path, _| match path {
            "/stall" => Reply::Stall,
            "/drip" => fake_server::dripped(200, "0123456789", Duration::from_millis(60)),
            _ => fake_server::dripped(200, "ok", Duration::from_millis(1)),
        });
        let url = format!("http://127.0.0.1:{}", server.port());
        for path in ["/stall", "/drip"] {
            let began = Instant::now();
            let answer = http_get(&url, path, None, within(Duration::from_millis(400)));
            let took = began.elapsed();
            assert_eq!(answer, None, "{path}");
            // It waits as long as it was given, and no longer.
            assert!(took >= Duration::from_millis(350) && took < Duration::from_millis(900), "{path} took {took:?}");
        }
        // An answer that comes slowly but in time is read to its end.
        assert_eq!(http_get(&url, "/slow", None, within(Duration::from_secs(10))), Some((200, "ok".to_owned())));
    }

    const MODELS: &str = r#"{"object":"list","data":[{"id":"qwen4","object":"model"}]}"#;
    const PROPS: &str = r#"{"default_generation_settings":{"n_ctx":32768},"total_slots":1}"#;

    /// A server that answers the three status pages as llama-server does.
    fn ready_server() -> FakeServer {
        FakeServer::start(|path, _| match path {
            "/health" => fake_server::response(200, r#"{"status":"ok"}"#),
            "/v1/models" => fake_server::response(200, MODELS),
            "/props" => fake_server::response(200, PROPS),
            _ => fake_server::response(404, "{}"),
        })
    }

    #[test]
    fn a_ready_server_says_which_model_it_serves_and_how_much_context() {
        let server = ready_server();
        let cfg = server.config();
        let found = probe(&cfg, STATUS_LIMIT);
        assert_eq!(found, Probe { answer: Answer::Ready, model: Some("qwen4".into()), context_window: Some(32768) });
        let mut paths: Vec<String> =
            server.requests().iter().map(|head| head.split_whitespace().nth(1).unwrap().to_owned()).collect();
        paths.sort();
        assert_eq!(paths, ["/health", "/props", "/v1/models"]);
        // No key is configured, so none is sent.
        assert!(server.requests().iter().all(|head| !head.to_lowercase().contains("authorization")));

        let status = status_from(&cfg, &[], None, found);
        assert!(status.healthy && !status.loading);
        assert_eq!(status.model.as_deref(), Some("qwen4"));
        assert_eq!((status.context_window, status.configured_context_window), (32768, 65536));
        assert_eq!(status.state, State::Ready);
    }

    #[test]
    fn status_is_made_from_the_processes_it_is_given() {
        let server = ready_server();
        let cfg = server.config();
        // This test stands in for a llama-server: a process that exists, so its
        // command line can be read, with 3 MB and a bit in memory.
        let own = std::process::id();
        let gpu = Gpu { name: "Card".into(), used_mb: 10, total_mb: 20 };
        let status = status_from(&cfg, &[(own, 3 * 1024 + 700), (own, 1024)], Some(gpu), probe(&cfg, STATUS_LIMIT));
        assert!(status.running && status.healthy);
        assert_eq!(status.pid, Some(own));
        assert_eq!(status.server_ram_mb, Some(4));
        assert_eq!(status.gpu.map(|gpu| (gpu.name, gpu.used_mb, gpu.total_mb)), Some(("Card".into(), 10, 20)));
        assert_eq!(status.state, State::Ready);

        let stopped = status_from(&cfg, &[], None, Probe::nothing());
        assert!(!stopped.running && !stopped.healthy);
        assert_eq!((stopped.pid, stopped.server_ram_mb, stopped.uptime_secs), (None, None, None));
        assert_eq!(stopped.state, State::Stopped);
    }

    #[test]
    fn a_loading_server_is_asked_nothing_more() {
        let server = FakeServer::start(|_, _| fake_server::response(503, r#"{"error":{"message":"Loading model"}}"#));
        let found = probe(&server.config(), STATUS_LIMIT);
        assert_eq!(found, Probe { answer: Answer::Loading, model: None, context_window: None });
        assert_eq!(server.requests().len(), 1);
        // A server on another computer is not asked at all.
        let mut remote = server.config();
        remote.provider.base_url = "https://api.example.com/v1".into();
        assert_eq!(probe(&remote, STATUS_LIMIT), Probe::nothing());
    }

    #[test]
    fn the_configured_key_goes_with_every_status_question() {
        let server = ready_server();
        let mut cfg = server.config();
        cfg.provider.api_key = " sk-local-123 ".into();
        assert_eq!(probe(&cfg, STATUS_LIMIT).answer, Answer::Ready);
        let requests = server.requests();
        assert_eq!(requests.len(), 3);
        for head in &requests {
            assert!(head.contains("\r\nAuthorization: Bearer sk-local-123\r\n"), "{head:?}");
        }
    }

    #[test]
    fn a_server_that_goes_quiet_after_health_is_ready_without_the_rest() {
        let server = FakeServer::start(|path, _| match path {
            "/health" => fake_server::response(200, r#"{"status":"ok"}"#),
            _ => Reply::Stall,
        });
        let cfg = server.config();
        let began = Instant::now();
        let found = probe(&cfg, Duration::from_millis(500));
        let took = began.elapsed();
        assert_eq!(found, Probe { answer: Answer::Ready, model: None, context_window: None });
        // The two questions left unanswered were waited for together, not in turn.
        assert!(took >= Duration::from_millis(450) && took < Duration::from_millis(950), "took {took:?}");
        let status = status_from(&cfg, &[], None, found);
        assert!(status.healthy);
        assert_eq!((status.model, status.context_window), (None, cfg.provider.context_window));
    }

    #[test]
    fn status_questions_take_two_seconds_at_the_very_most() {
        let quiet_after_health = FakeServer::start(|path, _| match path {
            "/health" => fake_server::response(200, r#"{"status":"ok"}"#),
            _ => Reply::Stall,
        });
        let dripping = FakeServer::start(|_, _| fake_server::dripped(200, "{}", Duration::from_millis(300)));
        for (server, answer) in [(&quiet_after_health, Answer::Ready), (&dripping, Answer::Nothing)] {
            let began = Instant::now();
            let found = probe(&server.config(), STATUS_LIMIT);
            let took = began.elapsed();
            assert_eq!(found, Probe { answer, model: None, context_window: None });
            assert!(took < Duration::from_secs(2), "took {took:?}");
        }
    }

    #[test]
    fn a_program_that_does_not_finish_in_time_is_stopped() {
        let started = Instant::now();
        let mut cmd = Command::new("ping");
        cmd.args(["-n", "5", "127.0.0.1"]);
        assert_eq!(output_within(&mut cmd, Duration::from_millis(200)), None);
        assert!(started.elapsed() < Duration::from_secs(1), "took {:?}", started.elapsed());
        assert_eq!(output_within(&mut Command::new("no-such-program-rh"), Duration::from_secs(1)), None);
        // One that finishes in time is heard out.
        let mut cmd = Command::new("cmd");
        cmd.args(["/c", "echo", "done"]);
        assert_eq!(output_within(&mut cmd, Duration::from_secs(10)).as_deref().map(str::trim), Some("done"));
    }

    #[test]
    fn context_size_is_read_from_props() {
        let body = r#"{"default_generation_settings":{"n_ctx":65536,"params":{}},"total_slots":1,"model_alias":"qwen4"}"#;
        assert_eq!(context_in_props(body), Some(65536));
        assert_eq!(context_in_props(r#"{"default_generation_settings":{"n_ctx":0}}"#), None);
        assert_eq!(context_in_props(r#"{"error":"not here"}"#), None);
        assert_eq!(context_in_props("not json"), None);
    }

    #[test]
    fn a_bare_program_name_has_no_folder() {
        assert_eq!(exe_dir("llama-server.exe"), None);
        assert_eq!(exe_dir(""), None);
        assert_eq!(exe_dir(r"C:\llama\llama-server.exe"), Some(PathBuf::from(r"C:\llama")));
        assert_eq!(exe_dir(r"bin\llama-server.exe"), Some(PathBuf::from("bin")));
        let launch = wmi_launch("llama-server.exe", &[], Path::new(r"C:\logs\s.log"));
        assert_eq!(launch.directory, None);
    }

    #[test]
    fn wmi_launch_passes_values_outside_the_script() {
        // Curly quotes end a PowerShell '...' string just as ' does.
        let exe = "C:\\Users\\Dan\u{2019}s PC\\llama-server.exe";
        let model = "C:\\m\u{2018}; Remove-Item C:\\x; \u{201A}\u{201B}'$(evil)`\"q\".gguf";
        let launch = wmi_launch(exe, &["-m".to_owned(), model.to_owned()], Path::new(r"C:\logs\s.log"));
        assert_eq!(
            split_command_line(&launch.command_line),
            [exe, "-m", model, "--log-file", r"C:\logs\s.log", "--log-colors", "off"]
        );
        assert_eq!(launch.directory.as_deref(), Some("C:\\Users\\Dan\u{2019}s PC"));

        let cmd = wmi_command(&launch);
        let args: Vec<_> = cmd.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        // The script is the constant, whatever the values are.
        assert_eq!(args, ["-NoProfile", "-NonInteractive", "-Command", WMI_SCRIPT]);
        let envs: Vec<(String, Option<String>)> = cmd
            .get_envs()
            .map(|(k, v)| (k.to_string_lossy().into_owned(), v.map(|v| v.to_string_lossy().into_owned())))
            .collect();
        assert!(envs.contains(&(WMI_COMMAND_LINE_VAR.to_owned(), Some(launch.command_line.clone()))));
        assert!(envs.contains(&(WMI_DIRECTORY_VAR.to_owned(), launch.directory.clone())));
        // The script reads the values and nothing else; no quote of any kind can end early.
        assert!(WMI_SCRIPT.contains("$env:RH_WMI_COMMAND_LINE") && WMI_SCRIPT.contains("$env:RH_WMI_DIRECTORY"));
        assert!(!WMI_SCRIPT.contains('"'));
        assert!(!WMI_SCRIPT.chars().any(|c| matches!(c, '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{201B}')));

        // Without a folder the variable is removed, so one left in our own environment is not used.
        let bare = wmi_command(&WmiLaunch { command_line: "x".into(), directory: None });
        assert!(bare.get_envs().any(|(k, v)| k == WMI_DIRECTORY_VAR && v.is_none()));
    }

    /// Runs the real fallback script, creating a harmless `cmd.exe /c rem ...` instead
    /// of a server. With the values pasted into the script, as before, the curly quote
    /// would end the string early: the script would break, or run the rest as PowerShell
    /// and create the marker.
    #[test]
    fn wmi_script_runs_and_treats_values_as_text() {
        let dir = crate::test_dir("wmi \u{2019}quoted\u{2019}");
        let marker = dir.join("marker.txt");
        let launch = WmiLaunch {
            command_line: format!(
                "cmd.exe /c rem \u{2019}; Set-Content -LiteralPath '{}' -Value x; '",
                marker.display()
            ),
            directory: Some(dir.display().to_string()),
        };
        let pid = wmi_create(&launch).expect("the fallback launch");
        assert!(pid > 0);
        std::thread::sleep(Duration::from_millis(300));
        assert!(!marker.exists(), "part of the command line ran as PowerShell");
        let bad = WmiLaunch { command_line: "x".into(), directory: Some(dir.join("missing").display().to_string()) };
        let err = wmi_create(&bad).unwrap_err().to_string();
        assert!(err.contains("Windows refused to create the process (error "), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn start_refuses_mismatched_ports_at_once() {
        let mut cfg = Config::default();
        cfg.provider.base_url = "http://localhost:8080/v1".into();
        cfg.server.port = 8081;
        let began = Instant::now();
        let err = start(&cfg).expect_err("mismatched ports were accepted").to_string();
        assert!(began.elapsed() < Duration::from_millis(500));
        assert_eq!(
            err,
            "provider.base_url (http://localhost:8080/v1) uses port 8080, but server.port is 8081, so the \
             server would listen where nothing looks for it. Set the two to the same port."
        );
        // No port in the address means port 80.
        cfg.provider.base_url = "http://127.0.0.1/v1".into();
        assert!(address_mismatch(&cfg).unwrap().contains("uses port 80, but server.port is 8081"));
        cfg.server.port = 80;
        assert_eq!(address_mismatch(&cfg), None);
        // Another computer's port is its own business.
        cfg.provider.base_url = "https://api.example.com/v1".into();
        assert_eq!(address_mismatch(&cfg), None);
        assert_eq!(address_mismatch(&Config::default()), None);
    }

    #[test]
    fn start_plan_never_launches_beside_a_running_server() {
        let cfg = local_config(8080);
        let never = || -> bool { panic!("the address was probed without need") };
        let ours = Proc { pid: 10, port: Some(8080) };
        let embeddings = Proc { pid: 20, port: Some(9090) };
        let hidden = Proc { pid: 30, port: None };

        assert_eq!(plan_start(&cfg, &[], None, never), StartPlan::Launch);
        // The second of two racing starts: the first one's server is there by now.
        assert_eq!(plan_start(&cfg, &[ours], Some(10), never), StartPlan::AlreadyRunning(10));
        assert_eq!(plan_start(&cfg, &[embeddings, ours], Some(10), never), StartPlan::AlreadyRunning(10));
        // Started by hand on our port: use it.
        assert_eq!(plan_start(&cfg, &[embeddings, ours], None, never), StartPlan::AlreadyRunning(10));
        // Command line unreadable, but it answers where we look.
        assert_eq!(plan_start(&cfg, &[hidden], None, || true), StartPlan::AlreadyRunning(30));
        assert_eq!(plan_start(&cfg, &[hidden], Some(30), never), StartPlan::AlreadyRunning(30));

        // An unrelated server on another port: refuse, and say so.
        let StartPlan::Refuse(why) = plan_start(&cfg, &[embeddings], None, || false) else {
            panic!("launched beside another llama-server");
        };
        assert!(why.contains("pid 20 on port 9090") && why.contains("http://127.0.0.1:8080"), "{why}");
        assert!(why.contains("did not start") && why.contains("Only one fits in GPU memory"), "{why}");
        assert!(matches!(plan_start(&cfg, &[hidden], None, || false), StartPlan::Refuse(_)));

        // Ours, but the port setting changed since it started.
        let moved = local_config(8081);
        let StartPlan::Refuse(why) = plan_start(&moved, &[ours], Some(10), never) else {
            panic!("a server on the old port was taken for the new one");
        };
        assert!(why.contains("port 8080") && why.contains("server.port is now 8081"), "{why}");
    }

    #[test]
    fn stop_plan_only_touches_our_server() {
        let ours = Proc { pid: 10, port: Some(8080) };
        let embeddings = Proc { pid: 20, port: Some(9090) };
        let hidden = Proc { pid: 30, port: None };
        assert_eq!(plan_stop(&[], None, 8080), StopPlan::Nothing);
        assert_eq!(plan_stop(&[embeddings, ours], Some(10), 8080), StopPlan::Stop(10));
        // Tracked wins even if its port is not the configured one any more.
        assert_eq!(plan_stop(&[embeddings, ours], Some(20), 8080), StopPlan::Stop(20));
        // Not tracked, but exactly one sits on the configured port.
        assert_eq!(plan_stop(&[embeddings, ours, hidden], None, 8080), StopPlan::Stop(10));
        for others in [&[embeddings][..], &[hidden], &[embeddings, hidden], &[ours, Proc { pid: 11, port: Some(8080) }]] {
            let StopPlan::LeaveAlone(why) = plan_stop(others, None, 8080) else {
                panic!("would have stopped one of {others:?}");
            };
            assert!(why.contains(&format!("pid {}", others[0].pid)) && why.contains("left running"), "{why}");
        }
    }

    #[test]
    fn every_state_has_its_own_plain_message() {
        let cfg = local_config(8080);
        let ours = Proc { pid: 10, port: Some(8080) };
        let embeddings = Proc { pid: 20, port: Some(9090) };
        let mut remote = Config::default();
        remote.provider.base_url = "https://api.example.com/v1".into();
        let mut moved = local_config(8080);
        moved.provider.base_url = "http://127.0.0.1:8081/v1".into();

        let cases = [
            (describe(&cfg, &[], None, Answer::Nothing), State::Stopped),
            (describe(&cfg, &[ours], Some((10, 5)), Answer::Loading), State::Loading),
            (describe(&cfg, &[ours], Some((10, 400)), Answer::Ready), State::Ready),
            (describe(&cfg, &[ours], None, Answer::Ready), State::Ready),
            (describe(&cfg, &[ours], Some((10, 400)), Answer::Nothing), State::NotAnswering),
            (describe(&moved, &[ours], Some((10, 3)), Answer::Nothing), State::NotAnswering),
            (describe(&cfg, &[embeddings], None, Answer::Nothing), State::Foreign),
            (describe(&cfg, &[ours], None, Answer::Nothing), State::Foreign),
            (describe(&remote, &[], None, Answer::Nothing), State::Remote),
        ];
        let mut seen = std::collections::HashSet::new();
        for ((state, message), expected) in &cases {
            assert_eq!(state, expected, "{message}");
            assert!(seen.insert(message.clone()), "two states share the message {message:?}");
            assert!(!message.contains('\n') && message.ends_with(['.', ')']), "{message}");
        }
        let message = |i: usize| cases[i].0.1.as_str();
        assert_eq!(message(0), "The server is stopped.");
        assert_eq!(message(1), "The server is starting; the model is still loading.");
        assert_eq!(message(2), "The model is loaded and ready.");
        assert!(message(3).starts_with("The model is loaded and ready. ("));
        assert!(message(4).contains("running for 6 minutes (pid 10), but nothing answers at http://127.0.0.1:8080"));
        assert!(message(5).contains("on port 8080") && message(5).contains("uses port 8081"));
        assert!(message(6).contains("pid 20 on port 9090") && message(6).contains("did not start"));
        assert!(message(7).contains("It may still be starting."));
        assert!(message(8).contains("not on this PC"));

        // Ours and quiet: "loading" for the first minute, then no longer.
        let early = describe(&cfg, &[ours], Some((10, QUIET_START_SECS - 1)), Answer::Nothing);
        let late = describe(&cfg, &[ours], Some((10, QUIET_START_SECS)), Answer::Nothing);
        assert_eq!((early.0, late.0), (State::Loading, State::NotAnswering));
        // A loading answer counts however long it has been, and whoever started it.
        assert_eq!(describe(&cfg, &[ours], Some((10, 9000)), Answer::Loading).0, State::Loading);
        assert_eq!(describe(&cfg, &[ours], None, Answer::Loading).0, State::Loading);
        // Something answers although no llama-server.exe is in the process list.
        assert_eq!(describe(&cfg, &[], None, Answer::Ready).1, "The model is loaded and ready.");
    }

    #[test]
    fn status_keeps_the_field_names_the_plugin_reads() {
        let status = Status {
            engine: "llama.cpp".into(),
            telemetry: None,
            running: true,
            healthy: false,
            loading: false,
            pid: Some(1),
            model: None,
            base_url: "http://127.0.0.1:8080/v1".into(),
            context_window: 65536,
            configured_context_window: 32768,
            configured_model: "tiny".into(),
            gpu: None,
            server_ram_mb: Some(1),
            uptime_secs: None,
            message: "m".into(),
            state: State::NotAnswering,
            tracked: true,
        };
        let json = serde_json::to_value(&status).unwrap();
        for name in [
            "running", "healthy", "loading", "pid", "model", "base_url", "context_window", "gpu",
            "server_ram_mb", "uptime_secs", "message",
        ] {
            assert!(json.get(name).is_some(), "{name} is gone");
        }
        assert_eq!(json["state"], "not_answering");
        assert_eq!(json["tracked"], true);
        assert_eq!(json["configured_context_window"], 32768);
        assert_eq!(json["configured_model"], "tiny");
        let names = [State::Stopped, State::Loading, State::Ready, State::NotAnswering, State::Foreign, State::Remote]
            .map(|s| serde_json::to_value(s).unwrap());
        assert_eq!(names, ["stopped", "loading", "ready", "not_answering", "foreign", "remote"]);
    }

    #[test]
    fn control_lock_lets_one_thread_in_at_a_time() {
        let name = format!("rh-core-test.{}.control", std::process::id());
        let released = std::sync::atomic::AtomicBool::new(false);
        let first = ControlLock::acquire_as(&name, Duration::from_secs(10)).unwrap();
        std::thread::scope(|s| {
            let second = s.spawn(|| {
                let _lock = ControlLock::acquire_as(&name, Duration::from_secs(10)).unwrap();
                released.load(std::sync::atomic::Ordering::SeqCst)
            });
            std::thread::sleep(Duration::from_millis(200));
            released.store(true, std::sync::atomic::Ordering::SeqCst);
            drop(first);
            assert!(second.join().unwrap(), "the second thread got in while the first held the lock");
        });
    }

    #[test]
    fn the_last_log_is_kept_when_a_new_one_starts() {
        let dir = crate::test_dir("log-rotation");
        let (log, previous) = (dir.join("llama-server.log"), dir.join("llama-server.prev.log"));
        // Nothing to keep yet.
        keep_previous_log(&log, &previous);
        assert!(!previous.exists());
        std::fs::write(&log, "first run\ncrashed: out of memory\n").unwrap();
        keep_previous_log(&log, &previous);
        assert!(!log.exists());
        assert_eq!(tail_of(&previous, 1), "crashed: out of memory");
        // An older kept log is replaced.
        std::fs::write(&log, "second run\n").unwrap();
        keep_previous_log(&log, &previous);
        assert_eq!(tail_of(&previous, 10), "second run");
        // An empty log (a launch that never wrote) does not wipe the kept one.
        std::fs::write(&log, "").unwrap();
        keep_previous_log(&log, &previous);
        assert_eq!(tail_of(&previous, 10), "second run");
        // The log is still open elsewhere without sharing: it is copied instead.
        std::fs::write(&log, "third run\n").unwrap();
        {
            use std::os::windows::fs::OpenOptionsExt;
            let _held = std::fs::OpenOptions::new().read(true).share_mode(1).open(&log).unwrap();
            keep_previous_log(&log, &previous);
        }
        assert_eq!(tail_of(&previous, 10), "third run");
        assert_eq!(tail_of(&dir.join("missing.log"), 10), "");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
