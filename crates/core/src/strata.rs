//! Native Strata Terminal adapter. The official Windows runtime host owns the
//! engine tree in a kill-on-close job. Stop uses its authenticated owner RPC,
//! never a kill by process name or by an untrusted PID from a file.
use crate::config::Config;
use crate::server::{self, Gpu, Started, State, Status};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    env, fs,
    hash::{DefaultHasher, Hash, Hasher},
    io::{Read, Seek, SeekFrom},
    net::TcpListener,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

fn state() -> PathBuf {
    crate::home_dir().join("strata")
}
fn name() -> String {
    let mut hash = DefaultHasher::new();
    state().hash(&mut hash);
    format!("moon-{:016x}", hash.finish())
}
fn script(root: &Path) -> PathBuf {
    if root.ends_with("strata.py") {
        root.to_path_buf()
    } else if root.ends_with("strata.cmd") {
        root.parent()
            .and_then(Path::parent)
            .unwrap_or(root)
            .join("strata.py")
    } else {
        root.join("strata.py")
    }
}
fn root(path: &Path) -> Result<PathBuf> {
    let entry = script(path);
    let p = entry.parent().context("Choose Strata Terminal's strata.py.")?;
    if !entry.is_absolute()
        || !entry.is_file()
        || !p.join("python/python.exe").is_file()
        || !p.join("strata_control/runtime.py").is_file()
    {
        bail!(
            "Strata Terminal is incomplete. Install the Windows terminal bundle with its private Python and runtime."
        );
    }
    Ok(p.to_owned())
}

pub fn detect() -> Option<PathBuf> {
    let mut roots = Vec::new();
    if let Some(dir) = env::var_os("STRATA_HOME") {
        roots.push(PathBuf::from(dir));
    }
    if let Ok(v) = fs::read_to_string(state().join("current.txt")) {
        let v = v.trim();
        if v.split('.').count() >= 3 && v.split('.').all(|p| p.parse::<u32>().is_ok()) {
            roots.push(state().join(v));
        }
    }
    if let Some(d) = env::var_os("LOCALAPPDATA") {
        let d = PathBuf::from(d);
        roots.extend([d.join("Programs/StrataTerminal"), d.join("StrataTerminal")]);
    }
    if let Some(p) = env::var_os("PATH") {
        roots.extend(
            env::split_paths(&p)
                .map(|d| d.join("strata.cmd"))
                .filter(|p| p.is_file()),
        );
    }
    roots.into_iter().find_map(|p| root(&p).ok())
}

fn json_file(path: &Path) -> Result<Value> {
    let raw =
        fs::File::open(path).with_context(|| format!("Strata profile unavailable at {}", path.display()))?;
    if raw.metadata()?.len() > 4 * 1024 * 1024 {
        bail!("Strata profile exceeds 4 MiB.")
    }
    Ok(serde_json::from_reader(raw)?)
}
fn components(base: &Path) -> Option<PathBuf> {
    [base.join("components"), base.join("Store/Strata/components")]
        .into_iter()
        .find(|p| p.is_dir())
        .or_else(|| env::var_os("STRATA_COMPONENTS_DIR").map(PathBuf::from))
}
fn command(base: &Path) -> Command {
    let mut cmd = Command::new(base.join("python/python.exe"));
    cmd.current_dir(base)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONUTF8", "1")
        .env("STRATA_RUNTIME_DIR", state().join("runtime"))
        .env("STRATA_PROFILE_DIR", state().join("profiles"))
        .env_remove("STRATA_API_KEY")
        .env_remove("STRATA_MANAGEMENT_KEY")
        .creation_flags(0x08000000)
        .stdin(Stdio::null());
    if let Some(path) = components(base) {
        cmd.env("STRATA_COMPONENTS_DIR", path);
    }
    cmd
}
fn message(data: &Value) -> &str {
    data["error"]["message"]
        .as_str()
        .or_else(|| data["error"].as_str())
        .unwrap_or("Strata could not complete this operation. Check its installation and engine log.")
}
fn clean(text: &str) -> String {
    text.lines()
        .filter(|l| {
            let s = l.to_lowercase();
            ![
                "bearer ",
                "token=",
                "api-key",
                "api_key",
                "api key",
                "secret",
                "authorization",
                "password",
            ]
            .iter()
            .any(|k| s.contains(k))
        })
        .collect::<Vec<_>>()
        .join("\n")
}
fn cli(base: &Path, args: &[&str]) -> Result<Value> {
    let mut cmd = command(base);
    cmd.arg(base.join("strata.py"))
        .args(args)
        .args(["--output", "json"]);
    // The runtime must outlive a short-lived IDE command. Jobs that disallow
    // breakaway still permit launching directly from a normal user shell.
    let launch = args.starts_with(&["runtime", "start"]);
    if launch {
        cmd.creation_flags(0x08000000 | 0x01000000);
    }
    let out = match cmd.output() {
        Err(e) if launch && e.raw_os_error() == Some(5) => cmd.creation_flags(0x08000000).output()?,
        other => other.context("Cannot launch Strata's bundled Python")?,
    };
    let doc: Value = serde_json::from_slice(&out.stdout)
        .context("Strata Terminal did not return JSON. Verify the Terminal and its dependencies.")?;
    if !out.status.success() || doc["ok"] == false {
        let missing = doc["report"]["components"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|c| c["required"] == true && c["status"] != "ok")
            .filter_map(|c| c["name"].as_str())
            .take(6)
            .collect::<Vec<_>>();
        if !missing.is_empty() {
            bail!(
                "Strata is missing required components: {}. Repair this model or install the matching engine.",
                missing.join(", ")
            );
        }
        bail!("{}", clean(message(&doc)));
    }
    Ok(doc)
}

pub fn inspect(path: &Path) -> Result<Value> {
    let base = root(path)?;
    let version = fs::read_to_string(base.join("VERSION")).unwrap_or_default();
    let engine = components(&base)
        .and_then(|c| json_file(&c.join(".updates/state.json")).ok())
        .map(|state| state["engine"]["active"].clone());
    Ok(
        json!({"root":base,"exe":base.join("strata.py"),"version":version.trim(),"engine":engine,"profiles":discover(&base)}),
    )
}

fn arg<'a>(args: &'a [Value], key: &str) -> Option<&'a str> {
    args.windows(2).rev().find(|p| p[0] == key)?.get(1)?.as_str()
}
fn run_config(path: &Path) -> Result<Value> {
    let doc = json_file(path)?;
    let args = doc["args"]
        .as_array()
        .context("Choose a prepared Strata model run config.")?;
    let exe = doc["exe"].as_str().context("Missing Strata engine")?;
    let model = doc["model_name"].as_str().context("Missing Strata model name")?;
    if !args.iter().all(Value::is_string) || model.is_empty() || !doc["tokenizer"].is_string() {
        bail!("Incomplete Strata run config.")
    }
    // Moon stores its own runtime projection. Don't copy keys or silently
    // remove protection from a profile intended for a shared server.
    if ["api_key", "api_keys", "management_key", "telemetry_read_key"]
        .iter()
        .any(|key| {
            !doc[*key].is_null() && doc[*key] != "" && doc[*key] != json!({}) && doc[*key] != json!([])
        })
    {
        bail!("This Strata profile contains credentials. Prepare a separate local profile for Moon.");
    }
    if !exe.starts_with("component:") && !Path::new(exe).is_file() {
        bail!("The configured Strata engine file is missing.");
    }
    for flag in [
        "--pack",
        "--native",
        "--native-dense-gguf",
        "--ple-gguf",
        "--expert-profile",
        "--gguf",
        "--model-file",
        "--model",
        "--draft",
        "--mmproj",
    ] {
        if let Some(value) = arg(args, flag) {
            let file = Path::new(value);
            if file.is_absolute() && !file.exists() {
                bail!("Strata model component missing: {value}");
            }
        }
    }
    Ok(doc)
}

pub fn discover(path: &Path) -> Vec<PathBuf> {
    let Ok(base) = root(path) else { return vec![] };
    let mut dirs = vec![
        base.join("Store/Strata/install"),
        base.join("Store/Strata/launch"),
        state().join("install"),
        base.clone(),
    ];
    if let Some(p) = env::var_os("LOCALAPPDATA") {
        dirs.extend(["Strata/install", "Strata/launch"].map(|s| PathBuf::from(&p).join(s)));
    }
    if let Some(p) = env::var_os("STRATA_INSTALL_DIR") {
        dirs.push(PathBuf::from(p));
    }
    let mut profiles = vec![];
    for dir in dirs {
        for file in fs::read_dir(dir).into_iter().flatten().flatten().take(2048) {
            let path = file.path();
            if path.extension().is_some_and(|x| x == "json") && run_config(&path).is_ok() {
                profiles.push(path);
            }
        }
    }
    profiles.sort();
    profiles.dedup();
    profiles
}

/// Only the official launch planner determines family/size compatibility. It
/// checks shard contents, not just filenames. Setup prepares packs without
/// starting a second server or replacing an official profile.
pub fn import(path: &Path, model: &Path) -> Result<PathBuf> {
    let base = root(path)?;
    if model.extension().is_some_and(|x| x.eq_ignore_ascii_case("json")) {
        run_config(model)?;
        cli(
            &base,
            &["doctor", "--profile", &model.to_string_lossy(), "--components"],
        )?;
        return Ok(model.to_owned());
    }
    if !model.is_absolute() || !model.exists() {
        bail!("Choose an existing absolute model path.")
    }
    let mut hash = DefaultHasher::new();
    model.hash(&mut hash);
    let label = format!("moon-{:016x}", hash.finish());
    let dest = state().join("install");
    let found = || {
        fs::read_dir(&dest)
            .into_iter()
            .flatten()
            .flatten()
            .map(|f| f.path())
            .find(|p| {
                p.file_stem()
                    .is_some_and(|s| s.to_string_lossy().contains(&label))
                    && run_config(p).is_ok()
            })
    };
    if let Some(p) = found() {
        return Ok(p);
    }
    let plan = cli(
        &base,
        &[
            "launch",
            "--model-path",
            &model.to_string_lossy(),
            "--access",
            "local",
            "--tune",
            "skip",
            "--no-tui",
            "--plan",
        ],
    )?;
    let info = &plan["plan"]["model"];
    let family = info["family"]
        .as_str()
        .context("Strata could not identify the model family.")?;
    let size = info["model"]
        .as_str()
        .context("Strata could not identify a compatible build.")?;
    if info["own_files"] != true {
        bail!("Strata did not accept this model's local files.");
    }
    fs::create_dir_all(&dest)?;
    let log = state().join("setup.log");
    let out = fs::File::create(&log)?;
    let mut cmd = command(&base);
    cmd.env("STRATA_INSTALL_DIR", &dest)
        .env("STRATA_CONTROL_INSTALL", "1")
        .arg(base.join("setup.py"))
        .args([
            "--yes",
            "--no-start",
            "--family",
            family,
            "--model",
            size,
            "--gguf-dir",
        ])
        .arg(model)
        .args(["--custom-label", &label])
        .stdout(out.try_clone()?)
        .stderr(out);
    if !cmd.status()?.success() {
        bail!("Strata could not prepare this build. {}", tail(&log, 5));
    }
    found().context("Strata setup completed without creating a usable custom run config.")
}

pub fn profile(path: &Path, source: &Path) -> Result<Config> {
    let base = root(path)?;
    let run = run_config(source)?;
    let args = run["args"].as_array().unwrap();
    let mut cfg = Config::default();
    cfg.server.engine = "strata".into();
    cfg.server.exe = base.join("strata.py").to_string_lossy().into_owned();
    cfg.server.model_path = source.to_string_lossy().into_owned();
    cfg.server.port = run["port"]
        .as_u64()
        .and_then(|p| u16::try_from(p).ok())
        .filter(|&p| p != 0)
        .unwrap_or(8080);
    cfg.server.alias = run["model_name"].as_str().unwrap().into();
    cfg.server.extra_args.clear();
    cfg.provider.model = cfg.server.alias.clone();
    cfg.provider.api_key.clear();
    cfg.provider.base_url = format!("http://127.0.0.1:{}/v1", cfg.server.port);
    cfg.provider.context_window = run_context(args)
        .or_else(|| run["max_context"].as_u64())
        .filter(|&n| n > 0)
        .context("Strata profile does not specify a context size.")?;
    cfg.provider.max_output_tokens = run["max_tokens"]
        .as_u64()
        .filter(|n| *n > 0)
        .unwrap_or(16384)
        .min(cfg.provider.context_window / 2);
    if run["arch"] == "muse-glimmer" {
        cfg.provider.reasoning_levels = ["low", "medium", "high", "xhigh"].map(str::to_owned).to_vec();
        cfg.provider.minimal_effort = "low".into();
    } else if !run["thinking"].is_string() && !run["effort"].is_string() {
        cfg.provider.reasoning_levels.clear();
    }
    if let Some(path) = run["vision"]["mmproj"]
        .as_str()
        .or_else(|| arg(args, "--mmproj"))
        .or_else(|| run["glimmer_mmproj"].as_str())
        .filter(|p| Path::new(p).is_file())
    {
        cfg.server.mmproj_path = path.into();
    }
    Ok(cfg)
}

// Only knobs already present on this prepared model are editable. Do not
// invent capabilities from its display name or forward arbitrary CLI flags.
const NUMERIC: &[(&str, &str, u64, u64)] = &[
    ("--vram-reserve-mib", "Reserve VRAM (MiB)", 0, 131072),
    ("--prefill", "Prompt batch", 1, 65536),
    ("--threads", "CPU threads", 1, 1024),
    ("--batch", "Parallel sequences", 1, 256),
    ("--parallel", "Parallel sequences", 1, 64),
    ("--spec", "Speculative tokens", 1, 64),
    ("--cpu-coexec", "CPU expert workers", 1, 256),
];
fn overridden<'a>(cfg: &'a Config, key: &str) -> Option<&'a str> {
    cfg.server
        .extra_args
        .chunks_exact(2)
        .find(|p| p[0] == key)
        .map(|p| p[1].as_str())
}
pub fn controls(cfg: &Config) -> Vec<Value> {
    let Ok(doc) = run_config(Path::new(&cfg.server.model_path)) else {
        return vec![];
    };
    let args = doc["args"].as_array().unwrap();
    let mut items = vec![];
    for &(flag, label, min, max) in NUMERIC {
        if let Some(value) =
            arg(args, flag).and_then(|v| overridden(cfg, flag).unwrap_or(v).parse::<u64>().ok())
        {
            items.push(
                json!({"key":&flag[2..],"label":label,"kind":"number","value":value,"min":min,"max":max}),
            );
        }
    }
    if let Some(v) = arg(args, "--kv") {
        if let Some(options) = match doc["arch"].as_str().unwrap_or("") {
            a if a.starts_with("qwen4") => Some(vec!["q4_0", "q8_0"]),
            "muse-glimmer" => Some(vec!["auto", "fp16", "q8_0", "q5_0", "q4_1", "q4_0"]),
            _ => None,
        }
        .filter(|opts| opts.contains(&v))
        {
            items.push(json!({"key":"kv","label":"KV cache","kind":"select","options":options,"value":overridden(cfg,"--kv").unwrap_or(v)}));
        }
    }
    if doc["arch"] == "muse-glimmer" {
        let mut choices = vec![
            (
                "--cpu-ffn",
                "CPU feed-forward layers",
                vec!["auto", "0", "8", "16", "24", "32", "40", "48", "52"],
            ),
            ("--host-selector", "Host selector", vec!["auto", "0", "1"]),
            ("--suffix", "Suffix lookahead", vec!["auto", "0", "1"]),
        ];
        if arg(args, "--draft").is_some() {
            choices.push(("--draft-k", "DFlash candidate tokens", vec!["4", "7", "8", "15"]));
        }
        if arg(args, "--mmproj").is_some() {
            choices.push(("--vision-mode", "Vision device", vec!["auto", "cpu", "gpu"]));
        }
        for (flag, label, options) in choices {
            let value = overridden(cfg, flag)
                .or_else(|| arg(args, flag))
                .unwrap_or(options[0]);
            items.push(
                json!({"key":&flag[2..],"label":label,"kind":"select","options":options,"value":value}),
            );
        }
    }
    items
}
pub fn apply(cfg: &mut Config, values: &Value) -> Result<()> {
    let mut new = cfg.server.extra_args.clone();
    for ctrl in controls(cfg) {
        let key = ctrl["key"].as_str().unwrap();
        let Some(value) = values.get(key) else { continue };
        let val = match ctrl["kind"].as_str() {
            Some("number") => {
                let n = value
                    .as_u64()
                    .or_else(|| value.as_str()?.parse().ok())
                    .context("A whole number is required.")?;
                if n < ctrl["min"].as_u64().unwrap() || n > ctrl["max"].as_u64().unwrap() {
                    bail!("Invalid Strata setting: {key}");
                }
                n.to_string()
            }
            _ => {
                if !ctrl["options"].as_array().is_some_and(|a| a.contains(value)) {
                    bail!("Unsupported Strata setting: {key}");
                }
                value.as_str().unwrap().to_owned()
            }
        };
        let flag = format!("--{key}");
        if let Some(pair) = new.chunks_exact_mut(2).find(|p| p[0] == flag) {
            pair[1] = val;
        } else {
            new.extend([flag, val]);
        }
    }
    cfg.server.extra_args = new;
    Ok(())
}
fn effective(cfg: &Config) -> Result<Value> {
    let mut run = run_config(Path::new(&cfg.server.model_path))?;
    // Run configs may reference local executables. Only load named official
    // components or the installed binary within a verified component tree.
    for exe in [
        &run["exe"],
        &run["vision"]["exe"],
        &run["vision"]["cpu_exe"],
        &run["images"]["exe"],
    ]
    .into_iter()
    .filter_map(Value::as_str)
    .filter(|s| !s.starts_with("component:"))
    {
        let base = root(Path::new(&cfg.server.exe))?;
        let folder = components(&base)
            .or_else(|| env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("Strata/components")))
            .context("Install a Strata engine.")?;
        let full = Path::new(exe).canonicalize()?;
        if !full.starts_with(folder.canonicalize()?)
            || !full
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n == "strata.exe" || (n.starts_with("strata-") && n.ends_with(".exe")))
        {
            bail!("Use a Strata profile from the installed engine. External executables are not launched.");
        }
    }
    let mut validate = cfg.clone();
    validate.server.extra_args.clear();
    let mut values = json!({});
    for pair in cfg.server.extra_args.chunks_exact(2) {
        values[pair[0].trim_start_matches("--")] = json!(pair[1]);
    }
    apply(&mut validate, &values)?;
    if validate.server.extra_args.len() != cfg.server.extra_args.len() {
        bail!("Unsupported Strata launch overrides.")
    }
    let context = cfg.provider.context_window;
    if run["arch"] == "muse-glimmer" && !(4096..=1_048_576).contains(&context) {
        bail!("Muse-Glimmer supports a context of 4,096 to 1,048,576 tokens.");
    }
    let args = run["args"].as_array_mut().unwrap();
    if context == 0 || cfg.provider.max_output_tokens == 0 || cfg.provider.max_output_tokens >= context {
        bail!("Choose a nonzero output limit smaller than the context window.");
    }
    if run_context(args).is_none() {
        bail!("This Strata profile has no adjustable context. Prepare it with an explicit context size.");
    }
    for i in 1..args.len() {
        if let Some(flag) = args[i - 1].as_str() {
            if CONTEXT_FLAGS.contains(&flag) {
                args[i] = json!(context.to_string());
            } else if let Some(v) = overridden(&validate, flag) {
                args[i] = json!(v);
            }
        }
    }
    for pair in validate.server.extra_args.chunks_exact(2) {
        if arg(args, &pair[0]).is_none() {
            args.extend([json!(pair[0]), json!(pair[1])]);
        }
    }
    run["max_tokens"] = json!(cfg.provider.max_output_tokens);
    run["host"] = json!("127.0.0.1");
    run["port"] = json!(cfg.server.port);
    run["open_browser"] = json!(false);
    // A native engine can write its own log separately from the HTTP
    // service. Keep both under Moon's private runtime directory.
    run["log"] = json!(state().join("runtime").join(format!("{}.engine.log", name())));
    Ok(run)
}
const CONTEXT_FLAGS: &[&str] = &["--max-context", "--ctx", "--max-ctx", "--capacity"];
fn run_context(args: &[Value]) -> Option<u64> {
    CONTEXT_FLAGS.iter().find_map(|f| arg(args, f)?.parse().ok())
}

#[derive(Serialize, Deserialize)]
struct Owner {
    pid: u32,
    started: u64,
    model: String,
    port: u16,
    terminal: PathBuf,
}
fn owner_path() -> PathBuf {
    state().join("owned.json")
}
fn owner() -> Option<Owner> {
    serde_json::from_slice(&fs::read(owner_path()).ok()?).ok()
}
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
pub(crate) fn tracked() -> Option<(u32, u64)> {
    let o = owner()?;
    let line = server::command_line(o.pid)?;
    (line.contains("strata_control.runtime") && line.contains(&name()))
        .then(|| (o.pid, now().saturating_sub(o.started)))
}
fn runtime(base: &Path, action: &str, opts: &[&str]) -> Result<Value> {
    let id = name();
    let mut args = vec!["runtime", action, "--profile", &id];
    args.extend(opts);
    cli(base, &args)
}
fn record(base: &Path, cfg: &Config, doc: &Value) -> Result<u32> {
    let pid = doc["host_pid"]
        .as_u64()
        .and_then(|n| u32::try_from(n).ok())
        .context("Strata did not report its runtime process.")?;
    let record = Owner {
        pid,
        started: now(),
        model: cfg.server.model_path.clone(),
        port: cfg.server.port,
        terminal: base.to_owned(),
    };
    crate::write_atomic(&owner_path(), &serde_json::to_vec(&record)?)?;
    Ok(pid)
}
pub(crate) fn start(cfg: &Config) -> Result<Started> {
    if cfg.server.host != "127.0.0.1" || !cfg.provider.is_local() || cfg.server.port == 0 {
        bail!("Moon runs Strata on 127.0.0.1 with a nonzero port.");
    }
    let base = root(Path::new(&cfg.server.exe))?;
    if let Some((pid, _)) = tracked() {
        if owner().is_some_and(|o| o.model == cfg.server.model_path && o.port == cfg.server.port) {
            return Ok(Started::AlreadyRunning(pid));
        }
        bail!("Stop the active Strata server before switching models.");
    }
    if TcpListener::bind(("127.0.0.1", cfg.server.port)).is_err() {
        bail!("Port {} is busy. Choose a free local port.", cfg.server.port);
    }
    let doc = effective(cfg)?;
    let profile_name = name();
    let config_file = state().join("active.json");
    let profile_file = state().join("profiles").join(format!("{profile_name}.json"));
    let profile = json!({"schema_version":1,"id":profile_name,"source_config":config_file,"overrides":{"host":"127.0.0.1","port":cfg.server.port,"offline":true}});
    crate::write_atomic(&config_file, &serde_json::to_vec(&doc)?)?;
    crate::write_atomic(&profile_file, &serde_json::to_vec(&profile)?)?;
    cli(
        &base,
        &[
            "doctor",
            "--profile",
            &config_file.to_string_lossy(),
            "--components",
        ],
    )?;
    runtime(&base, "start", &["--wait", "0", "--shutdown-timeout", "10"])?;
    let status = runtime(&base, "status", &[]).and_then(|s| record(&base, cfg, &s));
    match status {
        Ok(pid) => Ok(Started::New(pid)),
        Err(e) => {
            let _ = runtime(&base, "stop", &["--wait", "20"]);
            bail!("Strata failed to initialize: {e}. {}", diagnostic());
        }
    }
}
pub(crate) fn stop(cfg: &Config) -> Result<usize> {
    let Some(o) = owner() else { return Ok(0) };
    let base = root(&o.terminal).or_else(|_| root(Path::new(&cfg.server.exe)))?;
    if tracked().is_some() {
        runtime(&base, "stop", &["--wait", "20"])?;
        for _ in 0..50 {
            if tracked().is_none() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        if tracked().is_some() {
            bail!("Strata is still draining requests. Try again shortly.");
        }
    }
    let _ = fs::remove_file(owner_path());
    Ok(1)
}
fn tail(file: &Path, lines: usize) -> String {
    let Ok(mut log) = fs::File::open(file) else {
        return String::new();
    };
    let offset = log.metadata().map(|m| m.len().saturating_sub(65536)).unwrap_or(0);
    let _ = log.seek(SeekFrom::Start(offset));
    let mut raw = Vec::new();
    let _ = log.take(65536).read_to_end(&mut raw);
    let text = clean(&String::from_utf8_lossy(&raw));
    let all = text.lines().collect::<Vec<_>>();
    all[all.len().saturating_sub(lines)..].join("\n")
}
pub fn logs(lines: usize, previous: bool) -> String {
    let mut entries = vec![];
    for kind in ["server", "engine", "host"] {
        let file = state().join("runtime").join(format!(
            "{}.{kind}.log{}",
            name(),
            if previous { ".1" } else { "" }
        ));
        let log = tail(&file, lines);
        if !log.is_empty() {
            entries.push(format!("[{kind}]\n{log}"));
        }
    }
    entries.join("\n")
}
fn diagnostic() -> String {
    let text = logs(40, false).to_lowercase();
    if text.contains("out of memory") || text.contains("cuda_error_out_of_memory") {
        "Out of memory. Free RAM or VRAM, or choose a smaller model or context.".into()
    } else if text.contains("cuda") && (text.contains("error") || text.contains("failed")) {
        "CUDA initialization or inference failed. Check the engine package, driver and Strata logs.".into()
    } else {
        "Check the Strata server log for details.".into()
    }
}
pub(crate) fn status(
    cfg: &Config,
    gpu: Option<Gpu>,
    ready: bool,
    loading: bool,
    model: Option<String>,
    served: Option<u64>,
) -> Status {
    let host = tracked();
    let running = host.is_some();
    let timeout = host.is_some_and(|(_, secs)| secs >= 300);
    let healthy = ready && served.is_none_or(|ctx| ctx == cfg.provider.context_window);
    let (state, message) = if healthy {
        (State::Ready, "Strata is ready.".to_owned())
    } else if ready {
        (
            State::NotAnswering,
            format!(
                "Strata loaded a context of {} instead of {}. Check the model profile.",
                served.unwrap_or_default(),
                cfg.provider.context_window
            ),
        )
    } else if timeout {
        (
            State::NotAnswering,
            format!("Strata did not become ready in five minutes. {}", diagnostic()),
        )
    } else if running || loading {
        (State::Loading, "Strata is loading the model.".into())
    } else if owner().is_some() {
        (
            State::Stopped,
            format!("The Strata engine exited. {}", diagnostic()),
        )
    } else {
        (State::Stopped, "Strata is stopped.".into())
    };
    let telemetry = if healthy {
        server::http_get(
            &cfg.provider.root_url(),
            "/v1/telemetry",
            cfg.provider.key_to_send(),
            Instant::now() + Duration::from_millis(350),
        )
        .filter(|(status, _)| *status == 200)
        .and_then(|(_, body)| serde_json::from_str(&body).ok())
    } else {
        None
    };
    Status {
        engine: "strata".into(),
        telemetry,
        running,
        healthy,
        loading: state == State::Loading,
        pid: host.map(|p| p.0),
        model,
        base_url: cfg.provider.base_url.clone(),
        context_window: served.unwrap_or(cfg.provider.context_window),
        configured_context_window: cfg.provider.context_window,
        configured_model: cfg.provider.model.clone(),
        gpu,
        server_ram_mb: None,
        uptime_secs: host.map(|p| p.1),
        message,
        state,
        tracked: running,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake_server;
    fn fixture(label: &str) -> (PathBuf, PathBuf) {
        let d = crate::test_dir(label);
        for f in [
            "strata.py",
            "python/python.exe",
            "strata_control/runtime.py",
            "test.gguf",
        ] {
            crate::write_atomic(&d.join(f), b"").unwrap();
        }
        let source = d.join("glimmer.json");
        let doc = json!({"exe":"component:strata-glimmer","tokenizer":d,"port":18888,"arch":"muse-glimmer",
            "model_name":"glimmer-gsq-rco-iq2_xs","args":["--model",d.join("test.gguf"),"--ctx","262144","--kv","auto","--parallel","1"]});
        fs::write(&source, doc.to_string()).unwrap();
        (d, source)
    }
    #[test]
    fn glimmer_profile_uses_native_controls_and_leaves_original_intact() {
        let (d, p) = fixture("glimmer");
        let before = fs::read(&p).unwrap();
        let mut c = profile(&d, &p).unwrap();
        assert_eq!(c.provider.context_window, 262144);
        assert_eq!(c.provider.model, "glimmer-gsq-rco-iq2_xs");
        assert_eq!(c.provider.base_url, "http://127.0.0.1:18888/v1");
        assert_eq!(c.provider.reasoning_levels, ["low", "medium", "high", "xhigh"]);
        let options = controls(&c);
        assert!(options.iter().any(|item| item["key"] == "cpu-ffn"));
        assert!(
            !options
                .iter()
                .any(|item| item["key"] == "draft-k" || item["key"] == "vision-mode")
        );
        c.provider.context_window = 131072;
        apply(&mut c, &json!({"kv":"q4_1","cpu-ffn":"24"})).unwrap();
        let doc = effective(&c).unwrap();
        let args = doc["args"].as_array().unwrap();
        assert_eq!(arg(args, "--ctx"), Some("131072"));
        assert_eq!(arg(args, "--kv"), Some("q4_1"));
        assert_eq!(arg(args, "--cpu-ffn"), Some("24"));
        assert_eq!(doc["host"], "127.0.0.1");
        assert_eq!(fs::read(&p).unwrap(), before);
        assert!(apply(&mut c, &json!({"kv":"unsupported"})).is_err());
        c.provider.context_window = 1_048_577;
        assert!(effective(&c).is_err());
    }
    #[test]
    fn stale_strata_model_disappears_when_original_gguf_is_removed() {
        let (d, p) = fixture("glimmer-missing");
        assert!(discover(&d).contains(&p));
        fs::remove_file(d.join("test.gguf")).unwrap();
        assert!(!discover(&d).contains(&p));
        assert!(profile(&d, &p).is_err());
    }
    #[test]
    fn refuses_foreign_service_and_wrong_context() {
        let srv = fake_server::FakeServer::start(|_, _| fake_server::response(200, r#"{"status":"ok"}"#));
        let mut c = srv.config();
        c.server.engine = "strata".into();
        assert!(!server::is_healthy(&c));
        let s = status(&c, None, true, false, None, Some(8192));
        assert!(!s.healthy);
        assert!(s.message.contains("8192"));
    }
    #[test]
    fn controller_does_not_allow_hidden_arguments() {
        let (d, p) = fixture("glimmer-args");
        let mut c = profile(&d, &p).unwrap();
        c.server.extra_args = vec!["--host".into(), "0.0.0.0".into()];
        assert!(effective(&c).is_err());
        c.server.extra_args = vec!["--draft".into()];
        assert!(effective(&c).is_err());
    }
    #[test]
    fn no_shared_credentials_or_custom_helpers_in_private_runtime() {
        let (d, p) = fixture("glimmer-private");
        let c = profile(&d, &p).unwrap();
        let mut run = run_config(&p).unwrap();
        run["api_keys"] = json!(["placeholder"]);
        fs::write(&p, run.to_string()).unwrap();
        assert!(effective(&c).is_err());
        run["api_keys"] = json!([]);
        run["vision"] = json!({"exe": d.join("python/python.exe")});
        fs::write(&p, run.to_string()).unwrap();
        assert!(effective(&c).is_err());
    }
    #[test]
    fn live_status_checks_native_endpoints_without_conflating_versions() {
        let svc = fake_server::FakeServer::start(|p, _| match p {
            "/health" => fake_server::response(200, r#"{"status":"ok","service":"strata","loaded":true}"#),
            "/v1/models" => fake_server::response(200, r#"{"data":[{"id":"glimmer-iq2"}]}"#),
            "/props" => fake_server::response(200, r#"{"default_generation_settings":{"n_ctx":65536}}"#),
            "/v1/telemetry" => {
                fake_server::response(200, r#"{"work":{"active":1},"rates":{"answer_tok_s":8}}"#)
            }
            _ => fake_server::response(404, "{}"),
        });
        let mut c = svc.config();
        c.server.engine = "strata".into();
        let s = server::status_from(&c, &[], None, server::probe(&c, Duration::from_secs(1)));
        assert!(s.healthy);
        assert_eq!(s.model.as_deref(), Some("glimmer-iq2"));
        assert_eq!(s.telemetry.unwrap()["work"]["active"], 1);
    }
}
