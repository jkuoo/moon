//! `llamactl`: start, stop and inspect the local model server without a terminal session.
//!
//! Every command prints one line of JSON and exits within a few seconds,
//! except `log`, which prints plain text. The Zeron plugin and the agent both use it.

use std::process::ExitCode;
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, bail};
use rh_core::config::{self, Config};
use rh_core::server::{self, Started};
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
  llamactl config set <key> <value>";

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

fn run(args: &[String]) -> Result<()> {
    let has = |flag: &str| args.iter().any(|a| a == flag);
    match args.first().map(String::as_str) {
        Some("status") => {
            let cfg = Config::load()?;
            let status = server::status(&cfg);
            if has("--json") {
                println!("{}", serde_json::to_string(&status)?);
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
                println!("{}", serde_json::to_string(&stats)?);
            } else {
                print_stats(&stats);
            }
            Ok(())
        }
        Some("start") => {
            let cfg = Config::load()?;
            println!("{}", start(&cfg, has("--wait"))?);
            Ok(())
        }
        Some("stop") => {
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
            if !server::processes().iter().any(|(running, _)| *running == pid) {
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
