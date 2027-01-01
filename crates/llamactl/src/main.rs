//! `llamactl`: start, stop and inspect the local model server without a terminal session.
//!
//! Every command prints one line of JSON and exits within a few seconds,
//! except `log`, which prints plain text, and `pick`, which waits for the person. The Zeron plugin and the agent both use it.

mod pick;
mod library;
mod studio;
mod benchmark;

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, bail};
use rh_core::config::{self, Config};
use rh_core::server::{self, Started};
use rh_core::setup::{self, Choice};
use rh_core::stats::{self, Stats};
use serde_json::{Value, json};

const USAGE: &str = "\
llamactl - control the local llama-server

  llamactl status [--json]        show whether the server is running and ready
  llamactl stats [--json]         CPU, RAM, GPU, busiest programs, server slots and token
                                  counts, measured over a quarter of a second
  llamactl start [--wait]         start the server (returns at once; --wait waits until ready)
  llamactl stop                   stop the server
  llamactl restart [--wait]       stop, then start
  llamactl log [--tail N]         print the end of the server log (default 200 lines)
  llamactl log --previous [--tail N]
                                  print the end of the log of the run before this one
                                  (kept at each start; it says why that run ended)
  llamactl config show            print every setting
  llamactl config path            print where the config file is
  llamactl config get <key>       read one setting, e.g. provider.base_url
  llamactl config set <key> <value>
  llamactl setup [--json] [--no-scan]
                                  whether the server program and model are set up, and
                                  the ones found on this PC (--no-scan: skip looking)
  llamactl setup apply --server <exe> --model <gguf> [--mmproj <gguf>] [--json]
                                  check the files and save them, with settings that suit
                                  the model
  llamactl pick server|model|mmproj [--json]
                                  show the open-file dialog and print the file chosen";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            println!("{}", json!({ "ok": false, "message": format!("{e:#}") }));
            ExitCode::FAILURE
        }
    }
}

fn image_status(status: &mut Value) {
    let Some(state) = rh_core::image::status() else { return };
    status["image_state"] = json!(state);
    if matches!(state.as_str(), "Loaded" | "Loading" | "Generating") {
        status["engine"] = json!(rh_core::image::ENGINE);
        status["model"] = json!(rh_core::image::NAME);
        status["base_url"] = json!("http://127.0.0.1:18368");
        status["configured_model"] = json!(rh_core::image::NAME);
        status["running"] = json!(true);
        status["healthy"] = json!(state != "Loading");
        status["loading"] = json!(state == "Loading");
        status["message"] = json!(format!("Qwen Image 2.1 · {state}"));
        status["state"] = json!(if state == "Loading" { "loading" } else { "ready" });
        status["tracked"] = json!(true);
        status["context_window"] = json!(0);
    }
}

fn run(args: &[String]) -> Result<()> {
    let has = |flag: &str| args.iter().any(|a| a == flag);
    match args.first().map(String::as_str) {
        Some("library") => library::command(&args[1..]),
        Some("profile") => studio::command(&args[1..]),
        Some("benchmark") => benchmark::command(&args[1..]),
        Some("logs") => {
            println!("{}",json!({"ok":true,"text":server::log_tail(160)}));
            Ok(())
        }
        Some("status") => {
            let cfg = Config::load()?;
            let status = server::status(&cfg);
            if has("--json") {
                let mut data = serde_json::to_value(status)?;
                image_status(&mut data);
                println!("{data}");
            } else {
                println!("{}", status.message);
                if let Some(pid) = status.pid {
                    println!("pid: {pid}");
                }
                if let Some(gpu) = &status.gpu {
                    println!("GPU memory: {} / {} MB ({})", gpu.used_mb, gpu.total_mb, gpu.name);
                }
                if let Some(ram) = status.server_ram_mb {
                    println!("server RAM: {ram} MB");
                }
            }
            Ok(())
        }
        Some("stats") => {
            let cfg = Config::load()?;
            let stats = stats::collect(&cfg);
            if has("--json") {
                let mut v=serde_json::to_value(&stats)?;
                v["engine"]=json!(cfg.server.engine);
                v["active_requests"]=v["server"]["telemetry"]["work"]["active"].as_u64().or(stats.server.slots_busy).map_or(Value::Null,Value::from);
                if v["server"].is_object() {
                    image_status(&mut v["server"]);
                    if v["server"]["engine"] == "image" {
                        v["engine"] = json!("image");
                        v["active_requests"] = json!(u8::from(v["server"]["image_state"]=="Generating"));
                    }
                }
                println!("{v}");
            } else {
                print_stats(&stats);
            }
            Ok(())
        }
        Some("start") => {
            let _lease=rh_core::profiles::inference()?;
            let cfg = Config::load()?;
            println!("{}", start(&cfg, has("--wait"))?);
            Ok(())
        }
        Some("stop") => {
            if let Some(state) = rh_core::image::status() {
                if matches!(state.as_str(), "Loaded" | "Generating") {
                    let action = if state=="Generating" { "stop" } else { "unload" };
                    println!("{}", studio::image_action(&Config::load()?,action)?);
                    return Ok(());
                }
            }
            let _lease=rh_core::profiles::switching()?;
            let stopped = server::stop()?;
            let message = if stopped == 0 {
                "The server was not running.".to_owned()
            } else {
                "The server was stopped.".to_owned()
            };
            println!("{}", json!({ "ok": true, "message": message }));
            Ok(())
        }
        Some("restart") => {
            if matches!(rh_core::image::status().as_deref(), Some("Loaded" | "Generating")) {
                println!("{}", studio::image_action(&Config::load()?,"restart")?);
                return Ok(());
            }
            let _lease=rh_core::profiles::switching()?;
            let cfg = Config::load()?;
            server::stop()?;
            println!("{}", start(&cfg, has("--wait"))?);
            Ok(())
        }
        Some("log") => {
            let lines = args
                .iter()
                .position(|a| a == "--tail")
                .and_then(|i| args.get(i + 1))
                .and_then(|n| n.parse().ok())
                .unwrap_or(200);
            if has("--previous") {
                let file = server::previous_log_file();
                if !file.is_file() {
                    eprintln!("no earlier server log at {}", file.display());
                    return Ok(());
                }
                println!("{}", server::previous_log_tail(lines));
                return Ok(());
            }
            if !server::log_file().is_file() {
                eprintln!("no server log yet at {}", server::log_file().display());
                return Ok(());
            }
            println!("{}", server::log_tail(lines));
            Ok(())
        }
        Some("config") => config_command(&args[1..]),
        Some("setup") if args.get(1).map(String::as_str) == Some("apply") => setup_apply(&args[2..], has("--json")),
        Some("setup") => {
            let cfg = Config::load()?;
            setup_show(&cfg, has("--json"), !has("--no-scan"))
        }
        Some("pick") => pick_file(args.get(1).map(String::as_str).unwrap_or(""), has("--json")),
        Some("help" | "--help" | "-h") | None => {
            println!("{USAGE}");
            Ok(())
        }
        Some(other) => bail!("unknown command: {other}. Run `llamactl help`."),
    }
}

/// A few plain lines; a reading that could not be taken is left out.
fn print_stats(stats: &Stats) {
    let server = &stats.server;
    println!("{}", server.status.message);
    let sys = &stats.system;
    let cpu = sys.cpu_percent.map_or("?".to_owned(), |c| format!("{c}%"));
    match (sys.ram_used_mb, sys.ram_total_mb) {
        (Some(used), Some(total)) => {
            println!("CPU: {cpu} of {} cores, RAM: {used} / {total} MB", sys.cpu_cores)
        }
        _ => println!("CPU: {cpu} of {} cores", sys.cpu_cores),
    }
    if server.status.running {
        let mut parts = Vec::new();
        if let Some(cpu) = server.cpu_percent {
            parts.push(format!("CPU {cpu}%"));
        }
        if let Some(ram) = server.status.server_ram_mb {
            parts.push(format!("RAM {ram} MB"));
        }
        if let (Some(busy), Some(total)) = (server.slots_busy, server.slots_total) {
            parts.push(format!("{busy} of {total} slots busy"));
        }
        println!("server: {}", parts.join(", "));
    }
    if let Some(gpu) = &stats.gpu {
        let mut line = format!("GPU: {} / {} MB", gpu.used_mb, gpu.total_mb);
        if let Some(util) = gpu.util_percent {
            line.push_str(&format!(", {util}% busy"));
        }
        if let Some(temp) = gpu.temp_c {
            line.push_str(&format!(", {temp} C"));
        }
        if let Some(power) = gpu.power_w {
            line.push_str(&format!(", {power} W"));
        }
        println!("{line} ({})", gpu.name);
    }
    let (today, all) = (stats.usage.today, stats.usage.all_time);
    println!(
        "tokens today: {} in, {} out, {} requests (all time: {} in, {} out)",
        today.input_tokens, today.output_tokens, today.requests, all.input_tokens, all.output_tokens
    );
    let top: Vec<String> =
        stats.processes.iter().take(4).map(|p| format!("{} {}% {} MB", p.name, p.cpu_percent, p.ram_mb)).collect();
    if !top.is_empty() {
        println!("busiest: {}", top.join(", "));
    }
}

fn start(cfg: &Config, wait: bool) -> Result<Value> {
    let (pid, fresh) = match server::start(cfg)? {
        Started::New(pid) => (pid, true),
        Started::AlreadyRunning(pid) => (pid, false),
    };
    if wait {
        let deadline = Instant::now() + Duration::from_secs(240);
        while !server::is_healthy(cfg) {
            if !server::is_running(cfg,pid) {
                bail!(
                    "the server exited while loading. Last log lines:\n{}",
                    server::log_tail(15)
                );
            }
            if Instant::now() > deadline {
                bail!("the server did not become ready within 4 minutes");
            }
            std::thread::sleep(Duration::from_secs(2));
        }
    }
    let message = match (fresh, wait) {
        (true, true) => "The server started and the model is ready.",
        (true, false) => "The server is starting; the model takes about 30 seconds to load.",
        (false, _) => "The server was already running.",
    };
    Ok(json!({ "ok": true, "pid": pid, "message": message }))
}

fn config_command(args: &[String]) -> Result<()> {
    match args.first().map(String::as_str) {
        Some("path") => println!("{}", config::path().display()),
        Some("show") => print!("{}", Config::load()?.to_display_toml()?),
        Some("get") => {
            let key = args.get(1).ok_or_else(|| anyhow!("config get needs a setting name"))?;
            let value = Config::load()?.get(key)?;
            println!("{}", json!({ "ok": true, "value": value }));
        }
        Some("set") => {
            let key = args.get(1).ok_or_else(|| anyhow!("config set needs a setting name"))?;
            let value = args.get(2).ok_or_else(|| anyhow!("config set needs a value"))?;
            // Changes that one value in the file and keeps the rest of it as it was.
            Config::set_in_file(key, value)?;
            println!("{}", json!({ "ok": true, "message": format!("{key} saved") }));
        }
        _ => bail!("use: llamactl config show | path | get <key> | set <key> <value>"),
    }
    Ok(())
}

fn setup_show(cfg: &Config, as_json: bool, scan: bool) -> Result<()> {
    let check = setup::check(cfg);
    let found = scan.then(|| setup::search(&setup::usual_places(), &setup::path_dirs(), setup::SEARCH_TIME));
    if as_json {
        let mut out = json!({ "ok": true });
        if let (Value::Object(out), Value::Object(more)) = (&mut out, serde_json::to_value(&check)?) {
            out.extend(more);
        }
        out["found"] = serde_json::to_value(&found)?;
        println!("{out}");
        return Ok(());
    }
    println!("{}", check.message);
    let line = |what: &str, f: &setup::FileState| {
        let state = if f.path.trim().is_empty() { "none" } else if f.found { "found" } else { "missing" };
        println!("{what}: {} ({state})", if f.path.is_empty() { "-" } else { &f.path });
    };
    line("server program", &check.files.server);
    line("model", &check.files.model);
    line("image file", &check.files.mmproj);
    if let Some(found) = found {
        println!("found on this PC{}:", if found.complete { "" } else { " (the search stopped early)" });
        for s in &found.servers {
            println!("  server: {}", s.path);
        }
        for m in &found.models {
            let parts = if m.parts > 1 { format!(", {} of {} parts", m.parts_found, m.parts) } else { String::new() };
            println!("  model: {} ({} MB{parts})", m.path, m.size_mb);
        }
        for i in &found.mmproj {
            println!("  image file: {} ({} MB)", i.path, i.size_mb);
        }
    }
    Ok(())
}

/// The value after `flag`, if the flag is there.
fn value_of<'a>(args: &'a [String], flag: &str) -> Result<Option<&'a str>> {
    match args.iter().position(|a| a == flag) {
        Some(i) => match args.get(i + 1) {
            Some(v) if !v.starts_with("--") || v.is_empty() => Ok(Some(v)),
            _ => bail!("{flag} needs a file"),
        },
        None => Ok(None),
    }
}

fn setup_apply(args: &[String], as_json: bool) -> Result<()> {
    let server = value_of(args, "--server")?.ok_or_else(|| anyhow!("setup apply needs --server <llama-server.exe>"))?;
    let model = value_of(args, "--model")?.ok_or_else(|| anyhow!("setup apply needs --model <file.gguf>"))?;
    let mmproj = value_of(args, "--mmproj")?.map(str::trim).filter(|m| !m.is_empty()).map(PathBuf::from);
    let choice = Choice { server: PathBuf::from(server.trim()), model: PathBuf::from(model.trim()), mmproj };
    let applied = setup::apply(&choice)?;
    if as_json {
        let mut out = serde_json::to_value(&applied)?;
        out["ok"] = json!(true);
        println!("{out}");
    } else {
        println!("{}", applied.message);
        for note in &applied.notes {
            println!("note: {note}");
        }
    }
    Ok(())
}

fn pick_file(what: &str, as_json: bool) -> Result<()> {
    let cfg = Config::load().unwrap_or_default();
    let now = match what {
        "server" => &cfg.server.exe,
        "model" => &cfg.server.model_path,
        _ => &cfg.server.mmproj_path,
    };
    let start_in = Path::new(now).parent().filter(|d| d.is_dir()).map(Path::to_path_buf).or_else(|| {
        std::env::var_os("USERPROFILE").map(|h| PathBuf::from(h).join("Downloads"))
    });
    let chosen = pick::pick(what, start_in.as_deref())?;
    match (chosen, as_json) {
        (Some(path), true) => println!("{}", json!({ "ok": true, "cancelled": false, "path": path.to_string_lossy() })),
        (Some(path), false) => println!("{}", path.display()),
        (None, true) => println!("{}", json!({ "ok": true, "cancelled": true, "message": "No file was chosen." })),
        (None, false) => println!("No file was chosen."),
    }
    Ok(())
}
