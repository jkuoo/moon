//! One model may own the local slot at a time. Only commit after the new
//! server reports ready. Store independent engine and per-model settings.
use anyhow::{Context, Result, bail, ensure};
use rh_core::{
    config::Config,
    gguf, image,
    profiles::{self, LLAMA, Library, Profile, STRATA},
    server, setup, strata,
};
use serde_json::{Value as V, json};
use sha2::{Digest, Sha256};
use std::{
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};
const PRESETS: [&str; 6] = [
    "Maximum speed",
    "Balanced",
    "Maximum quality",
    "Maximum context",
    "Gaming mode",
    "Custom",
];

fn id(engine: &str, path: &Path) -> String {
    let hash = Sha256::digest(profiles::key(engine, path).as_bytes());
    format!(
        "lm-{:016x}",
        u64::from_be_bytes(hash[..8].try_into().unwrap())
    )
}

fn engine(db: &Library, kind: &str) -> Result<Profile> {
    ensure!(
        [LLAMA, STRATA].contains(&kind),
        "Select llama.cpp or Strata."
    );
    let mut p = db.engines.get(kind).cloned().unwrap_or_default();
    let s = &mut p.config.server;
    s.engine = kind.into();
    if p.preset.is_empty() {
        p.preset = "Custom".into()
    }
    if kind == STRATA {
        if !db.engines.contains_key(kind) {
            s.port = 18081;
            s.exe.clear();
            s.extra_args.clear();
            p.config.provider.base_url = "http://127.0.0.1:18081/v1".into();
        }
        if !Path::new(&s.exe).is_file() {
            if let Some(path) = strata::detect() {
                s.exe = path.join("strata.py").to_string_lossy().into_owned();
            }
        }
    }
    p.config.provider.api_key.clear();
    Ok(p)
}

fn catalog(cfg: &Config, db: &Library) -> Result<V> {
    if !cfg.provider.is_local() {
        return Ok(json!({"managed":false,"profiles":[]}));
    }
    let a = engine(db, LLAMA)?;
    let s = engine(db, STRATA)?;
    let status = server::status(cfg);
    let mut rows = vec![];
    let mut add = |kind: &str, path: &Path, name: String, meta: &V, levels: Vec<String>| {
        if !path.is_file() {
            return;
        }
        let key = profiles::key(kind, path);
        let saved = db.models.get(&key);
        let active =
            cfg.server.engine == kind && db.engines.get(kind).is_some_and(|p| p.key() == key);
        let name = saved
            .map(|p| p.config.provider.model.clone())
            .filter(|v| !v.is_empty())
            .unwrap_or(name);
        let levels = saved
            .map(|p| p.config.provider.reasoning_levels.clone())
            .unwrap_or(levels);
        let key = id(kind, path);
        if rows.iter().any(|p: &V| p["id"] == key) {
            return;
        }
        rows.push(
            json!({"id":key,"name":name,"engine":kind,"active":active,"path":path,
            "loaded":active && status.healthy,"favorite":meta["favorite"].as_bool().unwrap_or(false),
            "quant":meta["quant"].as_str().unwrap_or(""),"reasoning_levels":levels}),
        );
    };
    let models = crate::library::models()?;
    for m in &models {
        let path = Path::new(m["path"].as_str().unwrap_or(""));
        let name = m["name"].as_str().unwrap_or("Model").to_string();
        if m["format"] == "gguf"
            && !m["arch"]
                .as_str()
                .unwrap_or("")
                .to_lowercase()
                .contains("glimmer")
            && Path::new(&a.config.server.exe).is_file()
        {
            add(
                LLAMA,
                path,
                name.clone(),
                &m,
                serde_json::from_value(m["reasoning_levels"].clone()).unwrap_or_default(),
            );
        }
        if m["format"] == "strata"
            && Path::new(&s.config.server.exe).is_file()
            && m["missing"].as_array().is_none_or(Vec::is_empty)
        {
            add(STRATA, path, name, &m, vec![]);
        }
    }
    let root = Path::new(&s.config.server.exe);
    for path in strata::discover(root).into_iter().chain(
        db.models
            .values()
            .filter(|p| p.config.server.engine == STRATA)
            .map(|p| PathBuf::from(&p.config.server.model_path)),
    ) {
        if !crate::library::visible_profile(&path) {
            continue;
        }
        if let Ok(c) = strata::profile(root, &path) {
            let source = db
                .models
                .values()
                .find(|p| {
                    p.config.server.engine == STRATA
                        && Path::new(&p.config.server.model_path) == path
                })
                .map_or(path.as_path(), |p| p.source.as_path());
            let weights = crate::library::profile_weights(&path).unwrap_or_default();
            let meta = models.iter().find(|m| {
                m["path"]
                    .as_str()
                    .is_some_and(|p| weights.iter().any(|w| w == Path::new(p)))
            });
            add(
                STRATA,
                source,
                c.provider.model,
                meta.unwrap_or(&V::Null),
                c.provider.reasoning_levels,
            );
        }
    }
    let mut active_engine = cfg.server.engine.as_str();
    if let Some(state) = image::status() {
        let active = matches!(state.as_str(), "Loaded" | "Generating" | "Loading");
        if active {
            active_engine = image::ENGINE;
            for row in &mut rows {
                row["active"] = json!(false);
            }
        }
        rows.push(json!({"id":image::ID,"name":image::NAME,"engine":image::ENGINE,
            "active":active,"loaded":active && state!="Loading","state":state,"reasoning_levels":[]}));
    }
    rows.sort_by_key(|p| (p["active"] != true, p["favorite"] != true));
    Ok(
        json!({"managed":true,"profiles":rows,"active_requests":active_requests(cfg),"active_engine":active_engine}),
    )
}
fn active_requests(c: &Config) -> u64 {
    if profiles::switching().is_err() {
        return 1;
    }
    busy_slots(c)
}
fn busy_slots(c: &Config) -> u64 {
    let path = if c.server.engine == STRATA {
        "/v1/telemetry"
    } else {
        "/slots"
    };
    let Some((200, body)) = server::http_get(
        &c.provider.root_url(),
        path,
        c.provider.key_to_send(),
        Instant::now() + Duration::from_millis(400),
    ) else {
        return 0;
    };
    let v: V = serde_json::from_str(&body).unwrap_or_default();
    if let Some(a) = v.as_array() {
        return a.iter().filter(|s| s["is_processing"] == true).count() as u64;
    }
    v["work"]["active"].as_u64().unwrap_or(0) + v["work"]["queued"].as_u64().unwrap_or(0)
}

fn llama_info(c: &Config, flag: &str) -> String {
    let p = Path::new(&c.server.exe);
    if !p
        .file_name()
        .is_some_and(|s| s.eq_ignore_ascii_case("llama-server.exe"))
        || !p.is_file()
    {
        return String::new();
    }
    let Ok(out) = Command::new(p)
        .arg(flag)
        .creation_flags(0x08000000)
        .output()
    else {
        return String::new();
    };
    format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}
fn param(args: &[String], names: &[&str]) -> Option<String> {
    args.windows(2)
        .find(|pair| names.contains(&pair[0].as_str()))
        .map(|pair| pair[1].clone())
}
fn put(args: &mut Vec<String>, names: &[&str], value: &str) {
    let mut i = 0;
    while i < args.len() {
        if names.contains(&args[i].as_str()) {
            args.drain(i..(i + 2).min(args.len()));
        } else {
            i += 1
        }
    }
    args.extend([names[0].into(), value.into()]);
}
const KNOBS: [(&str, &str, &str, &str, i64, i64); 8] = [
    ("threads", "CPU threads", "--threads", "-t", 1, 1024),
    ("batch", "Batch size", "--batch-size", "-b", 1, 65536),
    (
        "ubatch",
        "Microbatch size",
        "--ubatch-size",
        "-ub",
        1,
        65536,
    ),
    (
        "reserve",
        "VRAM reserve (MiB)",
        "--fit-target",
        "-fitt",
        0,
        131072,
    ),
    ("flash", "Flash attention", "--flash-attn", "-fa", 0, 0),
    ("key", "Key cache", "--cache-type-k", "-ctk", 0, 0),
    ("value", "Value cache", "--cache-type-v", "-ctv", 0, 0),
    ("fit", "Automatic GPU offload", "--fit", "-fit", 0, 0),
];
fn controls(c: &Config) -> Vec<V> {
    if c.server.engine == STRATA {
        return strata::controls(c);
    }
    let help = llama_info(c, "--help");
    let mut rows = vec![];
    for (k, label, long, short, min, max) in KNOBS {
        if !help.contains(long) {
            continue;
        }
        let val = param(&c.server.extra_args, &[long, short]);
        if max > 0 {
            rows.push(json!({"key":k,"label":label,"kind":"number","min":min,"max":max,"value":val.unwrap_or_default()}));
        } else {
            let options = match k {
                "flash" => vec!["auto", "on", "off"],
                "fit" => vec!["on", "off"],
                _ => vec!["f16", "q8_0", "q4_0"],
            };
            rows.push(json!({"key":k,"label":label,"kind":"select","value":val.as_deref().unwrap_or(options[0]),"options":options}));
        }
    }
    if help.contains("draft-mtp")
        && gguf::read_header(Path::new(&c.server.model_path))
            .is_ok_and(|h| h.arch_number("nextn_predict_layers").unwrap_or(0) > 0)
    {
        rows.push(json!({"key":"spec","label":"Speculative decoding","kind":"select","value":param(&c.server.extra_args,&["--spec-type"]).unwrap_or("none".into()),"options":["none","draft-mtp"]}));
    }
    rows
}
fn tune(c: &mut Config, changes: &V) -> Result<()> {
    let entries = changes.as_object().context("Expected control values.")?;
    if entries.is_empty() {
        return Ok(());
    }
    if c.server.engine == STRATA {
        return strata::apply(c, changes);
    }
    let options = controls(c);
    for (key, value) in entries {
        let row = options
            .iter()
            .find(|r| r["key"] == *key)
            .context("This option is unavailable on the selected server.")?;
        let val = if let Some(opts) = row["options"].as_array() {
            ensure!(opts.contains(value), "Unsupported option for {key}");
            value.as_str().unwrap().to_owned()
        } else {
            let n = value.as_i64().context("Enter a whole number.")?;
            ensure!(
                n >= row["min"].as_i64().unwrap() && n <= row["max"].as_i64().unwrap(),
                "Invalid value for {key}"
            );
            n.to_string()
        };
        if key == "spec" {
            put(&mut c.server.extra_args, &["--spec-type"], &val)
        } else if let Some((_, _, long, short, _, _)) = KNOBS.iter().find(|n| n.0 == key) {
            put(&mut c.server.extra_args, &[long, short], &val)
        }
    }
    Ok(())
}
fn hardware() -> (usize, u64) {
    (
        std::thread::available_parallelism().map_or(4, |n| n.get().div_ceil(2)),
        server::gpu().map_or(0, |g| g.total_mb),
    )
}
fn preset(c: &mut Config, name: &str) -> Result<()> {
    ensure!(PRESETS.contains(&name), "Unknown preset.");
    if name == "Custom" {
        return Ok(());
    }
    let (threads, gpu) = hardware();
    let game = name == "Gaming mode";
    let long = name == "Maximum context";
    let cache = if long || game || gpu > 0 && gpu <= 8192 && name != "Maximum quality" {
        "q4_0"
    } else {
        "q8_0"
    };
    let mut changes = json!({});
    for item in controls(c) {
        let k = item["key"].as_str().unwrap_or("");
        let val = match k {
            "threads" => json!(if game { (threads / 2).max(1) } else { threads }),
            "key" | "value" | "kv" => json!(if name == "Maximum quality" && k != "kv" {
                "f16"
            } else {
                cache
            }),
            "reserve" | "vram-reserve-mib" => json!(if game {
                (gpu / 3).max(1536)
            } else if name == "Maximum speed" {
                512
            } else {
                1024
            }),
            "batch" if c.server.engine == LLAMA => json!(if game {
                256
            } else if name == "Maximum speed" {
                1024
            } else {
                512
            }),
            "ubatch" => json!(if game { 128 } else { 256 }),
            "flash" | "fit" => json!("on"),
            _ => continue,
        };
        if item["options"]
            .as_array()
            .is_none_or(|opts| opts.contains(&val))
        {
            changes[k] = val
        }
    }
    if long && c.server.engine == LLAMA {
        if let Ok(h) = gguf::read_header(Path::new(&c.server.model_path)) {
            if let Some(n) = h.arch_number("context_length").filter(|n| *n > 0) {
                c.provider.context_window = c.provider.context_window.max((n as u64).min(262144))
            }
        }
    }
    tune(c, &changes)
}
fn snapshot(cfg: &Config, db: &Library, kind: &str) -> Result<V> {
    let p = engine(db, kind)?;
    let c = &p.config;
    let mut details = vec![];
    for k in [LLAMA, STRATA] {
        let e = engine(db, k)?;
        let exe = Path::new(&e.config.server.exe);
        let version = if k == STRATA {
            strata::inspect(exe).unwrap_or_default()["version"]
                .as_str()
                .unwrap_or("")
                .to_owned()
        } else {
            llama_info(&e.config, "--version")
                .lines()
                .find(|l| l.contains("version:"))
                .unwrap_or_default()
                .to_owned()
        };
        details.push(
            json!({"id":k,"exe":exe,"installed":exe.is_file(),"version":version,"model_dir":e.model_dir}),
        );
    }
    let (threads, mem) = hardware();
    let mut obj = catalog(cfg, db)?;
    // In the library, merge prepared Strata profiles with their source
    // weights. The chat catalog keeps the unique launch profile ID.
    if kind == STRATA {
        for row in obj["profiles"].as_array_mut().into_iter().flatten() {
            if row["engine"] == STRATA {
                let path = Path::new(row["path"].as_str().unwrap_or_default());
                if let Some(weight) = primary_weight(path) {
                    row["path"] = json!(weight);
                }
            }
        }
    }
    obj["ok"] = json!(true);
    obj["engine"] = json!(kind);
    obj["engines"] = json!(details);
    let model_path = Path::new(&c.server.model_path);
    obj["settings"] = json!({"exe":c.server.exe,"model_dir":p.model_dir,"model_path":if model_path.is_file(){&c.server.model_path}else{""},
        "context_window":c.provider.context_window,"max_output_tokens":c.provider.max_output_tokens,
        "compact_at_percent":c.agent.compact_at_percent,"port":c.server.port,"preset":p.preset,"autostart":c.server.autostart});
    obj["controls"] = json!(controls(c));
    obj["presets"] = json!(PRESETS);
    obj["recommendation"] = json!(if mem == 0 {
        format!("Try Balanced with {threads} CPU threads. GPU capacity unavailable.")
    } else {
        format!(
            "{mem} MiB VRAM · Try Balanced with {threads} CPU threads. Use Gaming mode to reserve more VRAM. Benchmark before increasing context."
        )
    });
    Ok(obj)
}
fn check(c: &Config) -> Result<()> {
    ensure!(
        c.server.port > 0 && c.provider.is_local(),
        "Use a local address and a nonzero port."
    );
    ensure!(
        c.provider.max_output_tokens > 0
            && c.provider.max_output_tokens < c.provider.context_window,
        "Output tokens must fit within the context window."
    );
    ensure!(
        (30..=95).contains(&c.agent.compact_at_percent),
        "Set compaction between 30 and 95 percent."
    );
    if c.server.engine == LLAMA {
        if let Ok(h) = gguf::read_header(Path::new(&c.server.model_path)) {
            if let Some(n) = h.arch_number("context_length").filter(|n| *n > 0) {
                ensure!(
                    c.provider.context_window <= n as u64,
                    "This GGUF declares a maximum context of {n} tokens."
                );
            }
        }
    }
    Ok(())
}
fn apply(cfg: &Config, db: &mut Library, data: V) -> Result<V> {
    let kind = data["engine"].as_str().context("Choose an engine.")?;
    let mut p = engine(db, kind)?;
    let c = &mut p.config;
    if let Some(dir) = data["model_dir"].as_str() {
        ensure!(
            dir.is_empty() || Path::new(dir).is_absolute() && Path::new(dir).is_dir(),
            "Choose an existing absolute model directory."
        );
        p.model_dir = dir.into();
    }
    if let Some(path) = data["exe"].as_str() {
        ensure!(
            Path::new(path).is_absolute(),
            "Choose an absolute engine path."
        );
        if kind == LLAMA {
            setup::check_server(Path::new(path), &mut vec![])?;
            c.server.exe = path.into()
        } else {
            c.server.exe = strata::inspect(Path::new(path))?["exe"]
                .as_str()
                .context("Choose Strata Terminal.")?
                .to_owned()
        }
    }
    if let Some(name) = data["preset"].as_str() {
        preset(c, name)?;
        p.preset = name.into()
    }
    if !data["controls"].is_null() {
        tune(c, &data["controls"])?;
        if data["preset"].is_null() {
            p.preset = "Custom".into()
        }
    }
    for (k, target) in [
        ("context_window", "provider.context_window"),
        ("max_output_tokens", "provider.max_output_tokens"),
        ("port", "server.port"),
        ("compact_at_percent", "agent.compact_at_percent"),
        ("autostart", "server.autostart"),
    ] {
        if !data[k].is_null() {
            c.set(target, &data[k].to_string())?
        }
    }
    if !data["port"].is_null() {
        c.server.host = "127.0.0.1".into();
        c.provider.base_url = format!("http://127.0.0.1:{}/v1", c.server.port);
    }
    check(c)?;
    if cfg.server.engine == kind && data.as_object().is_some_and(|a| a.len() > 1) {
        let _guard = profiles::switching()?;
        ensure!(
            cfg.provider.is_local(),
            "Select a local model before changing these settings."
        );
        ensure!(
            server::tracked_pid().is_none() || c.server.port == cfg.server.port,
            "Unload the model before changing ports."
        );
        profiles::commit(c)?;
    }
    db.preferred = kind.to_string();
    db.remember(p);
    db.save()?;
    Ok(
        json!({"ok":true,"message":"Profile saved. Load or restart the model to use launch changes."}),
    )
}
fn primary_weight(path: &Path) -> Option<PathBuf> {
    if !path.extension()?.eq_ignore_ascii_case("json") {
        return None;
    }
    crate::library::profile_weights(path)
        .ok()?
        .into_iter()
        .find(|p| {
            p.extension().is_some_and(|ext| {
                ext.eq_ignore_ascii_case("gguf") || ext.eq_ignore_ascii_case("strata")
            })
        })
}

fn prepare(db: &Library, kind: &str, path: &Path) -> Result<Profile> {
    let base = engine(db, kind)?;
    let mut p = base.clone();
    ensure!(
        path.is_absolute() && path.is_file(),
        "The model is no longer on disk. Refresh the library."
    );
    let resolved;
    let path = if kind == STRATA && !db.models.contains_key(&profiles::key(kind, path)) {
        resolved = std::iter::once(base.source.clone())
            .chain(strata::discover(Path::new(&base.config.server.exe)))
            .find(|p| {
                primary_weight(p).as_deref() == Some(path) && crate::library::visible_profile(p)
            });
        resolved.as_deref().unwrap_or(path)
    } else {
        path
    };
    if let Some(saved) = db.models.get(&profiles::key(kind, path)) {
        p = saved.clone();
        p.model_dir = base.model_dir.clone();
        p.config.server.exe = base.config.server.exe.clone();
        if kind == LLAMA {
            setup::check_model(path)?;
        } else {
            strata::profile(
                Path::new(&p.config.server.exe),
                Path::new(&p.config.server.model_path),
            )?;
        }
    } else if kind == STRATA {
        let root = Path::new(&base.config.server.exe);
        let run = strata::import(root, path)?;
        p.config = strata::profile(root, &run)?;
        if db.engines.contains_key(kind) {
            p.config.server.port = base.config.server.port;
            p.config.agent.compact_at_percent = base.config.agent.compact_at_percent;
            p.config.server.autostart = base.config.server.autostart;
        }
    } else {
        let projection = crate::library::models()?
            .into_iter()
            .find(|m| m["path"].as_str().is_some_and(|s| Path::new(s) == path))
            .and_then(|m| {
                m["mmproj"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(PathBuf::from)
            });
        let plan = setup::plan(
            &base.config,
            &setup::Choice {
                server: base.config.server.exe.clone().into(),
                model: path.into(),
                mmproj: projection,
            },
        )?;
        for (k, v) in plan.changes {
            p.config.set(&k, &v)?;
        }
        if !p
            .config
            .server
            .extra_args
            .iter()
            .any(|a| a == "--spec-type")
            && p.preset != "Custom"
        {
            preset(&mut p.config, &p.preset)?;
        }
    }
    p.source = path.to_owned();
    p.config.server.host = "127.0.0.1".into();
    p.config.provider.base_url = format!("http://127.0.0.1:{}/v1", p.config.server.port);
    check(&p.config)?;
    Ok(p)
}
fn wait_ready(c: &Config) -> Result<()> {
    super::start(c, true)?;
    let status = server::status(c);
    ensure!(
        status.healthy && status.tracked,
        "The selected model did not pass its health check."
    );
    ensure!(
        status.context_window >= c.provider.context_window,
        "Server provided {} tokens instead of {}.",
        status.context_window,
        c.provider.context_window
    );
    Ok(())
}
fn switch(cfg: &Config, db: &mut Library, kind: &str, path: &Path, wait: bool) -> Result<V> {
    ensure!(
        cfg.provider.is_local(),
        "This provider uses a remote endpoint. Switch to a local configuration first."
    );
    let deadline = Instant::now() + Duration::from_secs(30);
    let _guard = loop {
        if let Ok(file) = profiles::switching() {
            if busy_slots(cfg) == 0 {
                break file;
            }
        }
        if !wait || Instant::now() > deadline {
            return Ok(
                json!({"ok":true,"needs_confirmation":true,"message":"Local inference is active. Wait up to 30 seconds for it to finish, or press Stop in chat and retry."}),
            );
        }
        std::thread::sleep(Duration::from_millis(400))
    };
    if kind == image::ENGINE {
        return load_image(cfg, "load");
    }
    let next = prepare(db, kind, path)?;
    let state = server::status(cfg);
    ensure!(
        !state.running || state.tracked,
        "An external server is running. Stop it before switching."
    );
    let previous = db.clone();
    let had_image = image::release()?;
    let same = cfg.server.engine == kind && next.config.server.model_path == cfg.server.model_path;
    if !same && state.tracked {
        server::stop_for(cfg)?;
    }
    let target = &next.config;
    let result = (|| -> Result<()> {
        wait_ready(target)?;
        db.preferred = kind.into();
        db.remember(next.clone());
        db.save()?;
        profiles::commit(target)?;
        Ok(())
    })();
    if let Err(err) = result {
        if (!same || !state.healthy) && server::tracked_pid().is_some() {
            server::stop_for(target).context("Could not stop failed model")?;
        }
        previous.save()?;
        if had_image {
            image::control("load").context("Could not restore Qwen Image")?;
        }
        if state.tracked && !same {
            if let Err(restore) = wait_ready(cfg) {
                bail!("Switch failed: {err:#}. Previous model could not restart: {restore:#}")
            }
        }
        bail!("Switch failed: {err:#}. Previous settings retained.")
    }
    Ok(
        json!({"ok":true,"model":target.provider.model,"message":format!("{} is ready.",target.provider.model)}),
    )
}
fn load_image(cfg: &Config, action: &str) -> Result<V> {
    let restore = image::prepare(cfg)?;
    let result = image::control(action);
    if !matches!(result.as_deref(), Ok("Loaded")) {
        if restore {
            image::control("unload")?;
            wait_ready(cfg).context("Failed to restore previous text model")?;
        }
        bail!(
            "Image model did not become ready: {}",
            result.unwrap_or_else(|e| e.to_string())
        );
    }
    Ok(json!({"ok":true,"model":image::NAME,"message":"Qwen Image 2.1 loaded."}))
}

pub fn image_action(cfg: &Config, action: &str) -> Result<V> {
    // Stop must reach the worker even while an image turn holds the lease.
    if action == "stop" {
        image::control("stop")?;
        return Ok(json!({"ok":true,"message":"Cancellation requested."}));
    }
    let _lease = profiles::switching()?;
    match action {
        "load" | "restart" => {
            ensure!(busy_slots(cfg) == 0, "Wait for active inference to finish.");
            load_image(cfg, action)
        }
        "unload" => {
            image::release()?;
            Ok(json!({"ok":true,"message":"Qwen Image 2.1 unloaded."}))
        }
        _ => bail!("Unknown image operation."),
    }
}

pub fn command(args: &[String]) -> Result<()> {
    let cfg = Config::load()?;
    let mut db = Library::load()?;
    db.capture(&cfg);
    let at = |i: usize| {
        args.get(i)
            .map(String::as_str)
            .context("Missing profile argument.")
    };
    let wait = args.iter().any(|s| s == "--confirm");
    let value = match args.first().map(String::as_str) {
        Some("image") => image_action(&cfg, at(1)?)?,
        Some("apply") => apply(&cfg, &mut db, serde_json::from_str(at(1)?)?)?,
        Some("switch") => switch(&cfg, &mut db, at(1)?, Path::new(at(2)?), wait)?,
        Some("catalog") => catalog(&cfg, &db)?,
        Some("load-id") => {
            let key = at(1)?;
            let cat = catalog(&cfg, &db)?;
            let row = cat["profiles"]
                .as_array()
                .and_then(|a| a.iter().find(|m| m["id"] == key))
                .context("Model removed. Refresh the picker.")?;
            switch(
                &cfg,
                &mut db,
                row["engine"].as_str().unwrap(),
                Path::new(row["path"].as_str().unwrap_or_default()),
                wait,
            )?
        }
        _ => {
            let kind = args
                .windows(2)
                .find(|p| p[0] == "--engine")
                .map(|p| p[1].as_str())
                .unwrap_or(if db.preferred.is_empty() {
                    &cfg.server.engine
                } else {
                    &db.preferred
                });
            snapshot(&cfg, &db, kind)?
        }
    };
    println!("{value}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn picker_keys_distinguish_engines_and_paths() {
        let p = Path::new("a.gguf");
        assert_ne!(id(LLAMA, p), id(STRATA, p));
        assert_eq!(id(STRATA, p).len(), 19);
        assert_ne!(id(LLAMA, p), id(LLAMA, Path::new("b.gguf")));
    }
    #[test]
    fn controls_replace_aliases_without_losing_unrelated_flags() {
        let mut args = vec!["-t".into(), "4".into(), "--jinja".into()];
        put(&mut args, &["--threads", "-t"], "8");
        assert_eq!(args, ["--jinja", "--threads", "8"]);
    }
}
