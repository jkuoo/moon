//! Offline inventory and explicit opt-in transfers for Moon's local models.
use anyhow::{Context, Result, bail, ensure};
use reqwest::blocking::Client;
use rh_core::{config::Config, profiles, setup};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
mod hub;
mod strata_install;

fn hide(cmd: &mut std::process::Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
}

fn dir() -> PathBuf {
    rh_core::home_dir().join("library")
}
fn is_sha(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}
fn client() -> Result<Client> {
    Ok(Client::builder()
        .user_agent("Moon-local-library/1")
        .https_only(true)
        .connect_timeout(Duration::from_secs(20))
        .timeout(Duration::from_secs(90))
        .build()?)
}
fn write_json(name: &str, value: &Value) -> Result<()> {
    rh_core::write_atomic(&dir().join(name), &serde_json::to_vec(value)?)?;
    Ok(())
}
fn pause_requested() -> bool {
    dir().join("pause").exists()
}

fn range_start(status: u16, range: &str, size: u64, requested: u64) -> Result<u64> {
    match status {
        200 => Ok(0),
        206 if requested < size && range == format!("bytes {requested}-{}/{size}", size - 1) => Ok(requested),
        206 => bail!("Invalid range from the download server."),
        _ => bail!("Unexpected download response."),
    }
}

struct Meter {
    total: u64,
    bytes: u64,
    downloaded: u64,
    start: Instant,
    last: Instant,
}
impl Meter {
    fn new(total: u64) -> Self {
        Self {
            total,
            bytes: 0,
            downloaded: 0,
            start: Instant::now(),
            last: Instant::now(),
        }
    }
    fn report(&mut self, file: &str, msg: &str) -> Result<()> {
        self.last = Instant::now();
        let speed = (self.downloaded as f64 / self.start.elapsed().as_secs_f64().max(0.05)) as u64;
        let eta = self.total.saturating_sub(self.bytes).checked_div(speed);
        write_json(
            "progress.json",
            &json!({"state":"running","file":file,"bytes":self.bytes,"total":self.total,"speed":speed,"eta":eta,"message":msg}),
        )
    }
    fn stage(&mut self, msg: &str) -> Result<()> {
        self.report("", msg)
    }
}

// Rehash retained bytes before resuming. A server ignoring Range restarts the
// file, while a mismatched Content-Range is never appended to existing data.
fn fetch(url: &str, path: &Path, size: u64, sha: &str, m: &mut Meter) -> Result<()> {
    ensure!(is_sha(sha) && size > 0, "Missing a trustworthy SHA-256 or size.");
    let name = path
        .file_name()
        .context("Invalid download name")?
        .to_string_lossy();
    let part = path.with_file_name(format!("{name}.part"));
    fs::create_dir_all(path.parent().context("Missing download folder")?)?;
    let exists = path.exists();
    let source = if exists { path } else { &part };
    let mut hash = Sha256::new();
    let mut buf = vec![0u8; 1024 * 1024];
    let mut start = 0u64;
    if source.exists() {
        m.report(&name, "Verifying saved data")?;
        let mut old = File::open(source)?;
        loop {
            ensure!(!pause_requested(), "Transfer paused");
            let n = old.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hash.update(&buf[..n]);
            start += n as u64;
        }
        if start >= size {
            if start == size && format!("{:x}", hash.clone().finalize()).eq_ignore_ascii_case(sha) {
                drop(old);
                if !exists {
                    fs::rename(&part, path)?;
                }
                m.bytes += size;
                return Ok(());
            }
            ensure!(
                !exists,
                "Existing file {name} has a different checksum. Move it aside before downloading."
            );
            start = 0;
            hash = Sha256::new();
        }
        ensure!(
            !exists,
            "Existing file {name} is incomplete. Move it aside before downloading."
        );
    }
    m.report(&name, "Connecting")?;
    let mut req = client()?.get(url);
    if start > 0 {
        req = req.header("Range", format!("bytes={start}-"));
    }
    let mut response = req
        .send()
        .map_err(|e| e.without_url())?
        .error_for_status()
        .map_err(|e| e.without_url())?;
    let range = response
        .headers()
        .get("content-range")
        .and_then(|s| s.to_str().ok())
        .unwrap_or("");
    start = range_start(response.status().as_u16(), range, size, start)?;
    if start == 0 {
        hash = Sha256::new();
    }
    if let Some(length) = response.content_length() {
        ensure!(
            length == size - start,
            "The server reported a different file size."
        );
    }
    let mut out = OpenOptions::new()
        .write(true)
        .create(true)
        .append(start > 0)
        .truncate(start == 0)
        .open(&part)?;
    m.bytes += start;
    let mut written = start;
    loop {
        ensure!(!pause_requested(), "Transfer paused");
        let n = response
            .read(&mut buf)
            .map_err(|e| anyhow::anyhow!("Download interrupted ({:?}). Resume to retry.", e.kind()))?;
        if n == 0 {
            break;
        }
        written += n as u64;
        ensure!(written <= size, "Received more bytes than expected.");
        out.write_all(&buf[..n])?;
        hash.update(&buf[..n]);
        m.bytes += n as u64;
        m.downloaded += n as u64;
        if m.last.elapsed() > Duration::from_millis(400) {
            m.report(&name, "Downloading")?;
        }
    }
    out.sync_all()?;
    drop(out);
    ensure!(written == size, "Incomplete download. Resume to retry.");
    ensure!(
        format!("{:x}", hash.finalize()).eq_ignore_ascii_case(sha),
        "SHA-256 verification failed for {name}. Resume to retry from scratch."
    );
    fs::rename(&part, path)?;
    m.report(&name, "Verified")?;
    Ok(())
}

#[derive(Default, serde::Deserialize, serde::Serialize)]
#[serde(default)]
struct Index {
    imports: BTreeSet<PathBuf>,
    favorites: BTreeSet<PathBuf>,
    hidden: BTreeSet<PathBuf>,
}

fn read_json(path: &Path) -> Result<Value> {
    Ok(serde_json::from_reader(File::open(path)?)?)
}
impl Index {
    fn load() -> Result<Self> {
        let path = dir().join("index.json");
        if !path.exists() {
            return Ok(Self::default());
        }
        Ok(serde_json::from_reader(File::open(path)?).context("Model library index could not be read")?)
    }
    fn save(&self) -> Result<()> {
        write_json("index.json", &serde_json::to_value(self)?)
    }
}

fn exclusive(name: &str) -> Result<File> {
    fs::create_dir_all(dir())?;
    let f = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir().join(name))?;
    f.try_lock()
        .context("Another library operation is in progress. Try again shortly.")?;
    Ok(f)
}
fn normal(path: &Path) -> PathBuf {
    let p = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    #[cfg(windows)]
    if let Some(x) = p
        .to_str()
        .and_then(|s| s.strip_prefix(r"\\?\"))
        .filter(|s| s.as_bytes().get(1) == Some(&b':'))
    {
        return PathBuf::from(x);
    }
    p
}
fn sidecar(name: &str) -> bool {
    name.to_ascii_lowercase().split(['-', '_', '.']).any(|s| {
        matches!(
            s,
            "mmproj"
                | "vision"
                | "dflash"
                | "dflash2"
                | "dspark"
                | "mtp"
                | "dmtp5"
                | "ple"
                | "engram"
                | "drafter"
                | "projector"
                | "speculator"
                | "adapter"
                | "lora"
        )
    })
}
fn quant(name: &str) -> String {
    let upper = name.to_ascii_uppercase();
    for part in upper.split(['-', '.', '/']).rev() {
        if part.starts_with("IQ")
            || part.starts_with("Q") && part.as_bytes().get(1).is_some_and(u8::is_ascii_digit)
            || matches!(
                part,
                "COMPACT"
                    | "ULTRA"
                    | "BALANCED"
                    | "BF16"
                    | "FP16"
                    | "F16"
                    | "NVFP4"
                    | "FP8"
                    | "MXFP8"
                    | "FP32"
                    | "F32"
            )
        {
            return part.to_owned();
        }
    }
    String::new()
}
fn model_name(name: &str) -> bool {
    let s = name.to_ascii_lowercase();
    (s.ends_with(".gguf") || s.ends_with(".strata"))
        && !sidecar(&s)
        && setup::split_part(name).is_none_or(|(_, i, n)| i == 1 && n <= 512)
}
fn walk(dir: &Path, depth: u8, paths: &mut BTreeSet<PathBuf>, budget: &mut usize) {
    if *budget == 0 || depth == 0 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        if *budget == 0 {
            return;
        }
        *budget -= 1;
        let Ok(ty) = entry.file_type() else { continue };
        if ty.is_dir() && !entry.file_name().to_string_lossy().starts_with('.') {
            walk(&entry.path(), depth - 1, paths, budget);
        } else if ty.is_file() && model_name(&entry.file_name().to_string_lossy()) {
            paths.insert(normal(&entry.path()));
        }
    }
}
fn owned_dir(path: &Path) -> Option<PathBuf> {
    let root = normal(&rh_core::home_dir().join("models"));
    let rel = path.strip_prefix(&root).ok()?;
    let id = rel.iter().next()?.to_str()?;
    if !is_sha(id) {
        return None;
    }
    let owned = root.join(id);
    if normal(&owned) != owned {
        return None;
    }
    let receipt = read_json(&owned.join(".moon-model.json")).ok()?;
    (receipt["id"] == id
        && receipt["file"]
            .as_str()
            .is_some_and(|file| hub::safe_file(file) && normal(&owned.join(file)) == path))
    .then_some(owned)
}
// Prepared Strata profiles refer to the actual weights via engine arguments.
// A hidden/removed GGUF must not come back as a selectable JSON profile.
pub(crate) fn profile_weights(path: &Path) -> Result<Vec<PathBuf>> {
    let data = read_json(path)?;
    let args = data["args"].as_array().context("Invalid Strata profile")?;
    Ok(args
        .windows(2)
        .filter_map(|pair| match pair[0].as_str()? {
            "--model"
            | "--gguf"
            | "--pack"
            | "--model-file"
            | "--native"
            | "--native-dense-gguf"
            | "--ple-gguf"
            | "--mmproj"
            | "--draft"
            | "--engram" => {
                let weight = Path::new(pair[1].as_str()?);
                weight.is_absolute().then(|| normal(weight))
            }
            _ => None,
        })
        .collect())
}
pub fn visible_profile(path: &Path) -> bool {
    let Ok(idx) = Index::load() else { return false };
    profile_weights(path).is_ok_and(|files| files.iter().all(|p| p.exists() && !idx.hidden.contains(p)))
}
fn inspect(path: &Path, idx: &Index) -> Result<Value> {
    let file = path
        .file_name()
        .and_then(|v| v.to_str())
        .context("Choose a model file.")?;
    ensure!(
        model_name(file),
        "Choose a complete .strata or .gguf model, not a companion file."
    );
    let (format, size, parts, context, arch, levels) = if file.to_ascii_lowercase().ends_with(".gguf") {
        let model = setup::check_model(path)?;
        if let Some((prefix, _, count)) = setup::split_part(file) {
            for i in 2..=count {
                ensure!(
                    rh_core::gguf::has_magic(&path.with_file_name(setup::part_name(&prefix, i, count))),
                    "Invalid GGUF shard {i}."
                );
            }
        }
        let header = &model.header;
        (
            "gguf",
            model.size,
            model.parts,
            header.arch_number("context_length"),
            header.architecture().unwrap_or("").to_owned(),
            setup::reasoning_levels(header.text("tokenizer.chat_template")).0,
        )
    } else {
        let mut f = File::open(path)?;
        let mut magic = [0; 6];
        f.read_exact(&mut magic)?;
        ensure!(
            &magic == b"STRATA" && f.metadata()?.len() >= 4096,
            "Invalid Strata model header."
        );
        ("strata", f.metadata()?.len(), 1, None, String::new(), Vec::new())
    };
    let mut companions = Vec::new();
    let mut mmproj = Vec::new();
    if let Some(parent) = path.parent() {
        for f in fs::read_dir(parent)?.flatten().take(1024) {
            let n = f.file_name().to_string_lossy().to_lowercase();
            if sidecar(&n)
                && (n.ends_with(".gguf") || n.ends_with(".strata") || n.ends_with(".safetensors"))
                && f.path().is_file()
            {
                if n.contains("mmproj") || n.contains("vision") {
                    mmproj.push(f.path())
                }
                companions.push(f.path())
            }
        }
    }
    let first = setup::split_part(file).map(|t| t.0).unwrap_or_else(|| {
        path.file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    });
    let mut missing = Vec::new();
    let has = |pattern: &str| {
        companions.iter().any(|p| {
            p.file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_lowercase()
                .contains(pattern)
        })
    };
    if format == "strata" && first.to_lowercase().contains("qwen4") && !has("ple") {
        missing.push("PLE")
    }
    if first.to_lowercase().contains("deepseek-v4.1") && !has("engram") {
        missing.push("Engram")
    }
    let projector = if mmproj.len() == 1 {
        mmproj[0].to_string_lossy().into_owned()
    } else {
        String::new()
    };
    Ok(
        json!({"name":first,"path":path,"quant":quant(&first),"format":format,"arch":arch,"context":context,
        "favorite":idx.favorites.contains(path),"managed":owned_dir(path).is_some(),"mmproj":projector,
        "companions":companions,"missing":missing,"reasoning_levels":levels,"size_bytes":size,"parts":parts,
        "ram_bytes":size,"vram_bytes":size}),
    )
}
pub fn models() -> Result<Vec<Value>> {
    let idx = Index::load()?;
    let mut paths = idx.imports.clone();
    let mut dirs = profiles::directories();
    dirs.push(rh_core::home_dir().join("models"));
    dirs.push(rh_core::home_dir().join("strata/data/models"));
    dirs.push(rh_core::home_dir().join("strata/Strata-data/models"));
    if let Some(active) = profiles::active_path().filter(|p| p.is_file()) {
        paths.insert(normal(&active));
    }
    if let Ok(cfg) = Config::load() {
        let model = PathBuf::from(&cfg.server.model_path);
        if model.is_file() {
            paths.insert(normal(&model));
        }
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
        dirs.extend([
            local.join("Moon-Qwen"),
            local.join("Programs/StrataTerminal/Store/Strata/Strata-data/models"),
            local.join("Strata/Strata-data/models"),
        ]);
    }
    if let Some(data) = std::env::var_os("STRATA_DATA_DIR") {
        dirs.push(PathBuf::from(data).join("models"));
    }
    dirs.sort();
    dirs.dedup();
    for d in dirs {
        walk(&d, 5, &mut paths, &mut 4096)
    }
    let mut result: Vec<_> = paths
        .iter()
        .filter(|p| p.is_file() && !idx.hidden.contains(*p))
        .filter_map(|p| inspect(p, &idx).ok())
        .collect();
    result.sort_by(|a, b| {
        b["favorite"]
            .as_bool()
            .cmp(&a["favorite"].as_bool())
            .then_with(|| a["name"].as_str().cmp(&b["name"].as_str()))
    });
    Ok(result)
}
fn argument(args: &[String], i: usize) -> Result<&str> {
    args.get(i)
        .map(String::as_str)
        .filter(|s| !s.trim().is_empty())
        .context("Missing library command argument")
}
fn change(args: &[String]) -> Result<Value> {
    let _lock = exclusive("index.lock")?;
    let mut idx = Index::load()?;
    let mut path = normal(Path::new(argument(args, 1)?));
    // A Strata profile may be shown alongside ordinary files. Resolve user
    // actions to its weights, never to a config or an arbitrary linked file.
    let from_profile = path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("json"));
    if from_profile {
        path = profile_weights(&path)?
            .into_iter()
            .find(|p| p.is_file() && p.file_name().and_then(|s| s.to_str()).is_some_and(model_name))
            .context("This profile has no available primary model file.")?;
    }
    if let Some((prefix, _, count)) =
        setup::split_part(path.file_name().unwrap_or_default().to_str().unwrap_or(""))
    {
        path.set_file_name(setup::part_name(&prefix, 1, count));
    }
    let result = inspect(&path, &idx)?;
    let message = match args[0].as_str() {
        "import" => {
            idx.imports.insert(path.clone());
            idx.hidden.remove(&path);
            "Model imported."
        }
        "favorite" => {
            if !idx.favorites.remove(&path) {
                idx.favorites.insert(path.clone());
            }
            "Favorites updated."
        }
        "remove" => {
            ensure!(
                args.get(2).is_some_and(|v| v == "--confirm"),
                "Confirm removal first."
            );
            let _lease = profiles::switching()?;
            let cfg = Config::load()?;
            let mut active = vec![
                PathBuf::from(&cfg.server.model_path),
                PathBuf::from(&cfg.server.mmproj_path),
            ];
            active.extend(profiles::active_path());
            if cfg.server.engine == "strata"
                && active[0].is_file()
                && active[0]
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
            {
                active.extend(profile_weights(&active[0])?);
            }
            // A profile row only asks to unregister files, never to erase a download.
            let managed = if from_profile { None } else { owned_dir(&path) };
            for p in active.into_iter().filter(|p| !p.as_os_str().is_empty()) {
                let p = normal(&p);
                ensure!(
                    p != path && !managed.as_ref().is_some_and(|d| p.starts_with(d)),
                    "Select a different model before removing the active one."
                );
            }
            idx.favorites.remove(&path);
            idx.imports.remove(&path);
            if let Some(folder) = managed {
                let _job = exclusive("transfer.lock")?;
                hub::remove(&folder)?;
                "Downloaded model removed."
            } else {
                idx.hidden.insert(path.clone());
                "Model removed from the library. Original files kept."
            }
        }
        _ => bail!("Unknown model action"),
    };
    idx.save()?;
    Ok(json!({"message":message,"model":result,"favorite":idx.favorites.contains(&path)}))
}

fn progress() -> Result<Value> {
    let path = dir().join("progress.json");
    if !path.exists() {
        return Ok(json!({"state":"idle","bytes":0,"total":0,"speed":0,"message":""}));
    }
    let mut status = read_json(&path)?;
    if status["state"] == "running" && exclusive("transfer.lock").is_ok() {
        let age = path.metadata()?.modified()?.elapsed().unwrap_or_default();
        if age > Duration::from_secs(8) {
            status["state"] = json!("paused");
            status["message"] = json!("Download interrupted. Resume to continue.");
        }
    }
    Ok(status)
}

fn run_job(args: &[String]) -> Result<String> {
    match argument(args, 0)? {
        "install" => strata_install::install(),
        "download" => hub::download(args),
        _ => bail!("No saved download."),
    }
}
fn worker(lease: File) -> Result<Value> {
    let args: Vec<String> = serde_json::from_value(read_json(&dir().join("job.json"))?["args"].clone())?;
    let result = run_job(&args);
    let mut p = read_json(&dir().join("progress.json"))?;
    let (state, msg) = match &result {
        Ok(message) => ("done", message.to_owned()),
        Err(e) => (
            if pause_requested() { "paused" } else { "failed" },
            format!("{e:#}"),
        ),
    };
    p["state"] = json!(state);
    p["message"] = json!(msg);
    p["speed"] = json!(0);
    if result.is_ok() {
        p["bytes"] = p["total"].clone();
    }
    p["eta"] = Value::Null;
    write_json("progress.json", &p)?;
    drop(lease);
    result?;
    Ok(p)
}
fn launch(args: &[String]) -> Result<Value> {
    let _ctl = exclusive("launch.lock")?;
    let lease = exclusive("transfer.lock")?;
    let wait = args.last().is_some_and(|a| a == "--wait");
    let args = if wait { &args[..args.len() - 1] } else { args };
    if args[0] == "resume" {
        ensure!(dir().join("job.json").is_file(), "No previous download.");
    } else {
        if args[0] == "download" {
            argument(args, 2)?;
        }
        write_json("job.json", &json!({"args":args}))?;
    }
    let flag = dir().join("pause");
    if flag.is_file() {
        fs::remove_file(flag)?;
    }
    let p = json!({"state":"running","file":"","message":"Preparing download…","bytes":0,"total":0,"speed":0,"eta":null});
    write_json("progress.json", &p)?;
    if wait {
        return worker(lease);
    }
    let mut command = std::process::Command::new(std::env::current_exe()?);
    hide(&mut command);
    use std::process::Stdio;
    drop(lease);
    let mut child = command
        .args(["library", "worker"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    // Hold the launch lock until the child takes the transfer lease.
    for _ in 0..100 {
        if exclusive("transfer.lock").is_err() || child.try_wait()?.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(p)
}
pub fn command(args: &[String]) -> Result<()> {
    let mut result = match argument(args, 0)? {
        "list" => json!({"models":models()?}),
        "favorite" | "remove" | "import" => change(args)?,
        "release" => strata_install::release()?,
        "search" => hub::search(argument(args, 1)?)?,
        "progress" => progress()?,
        "pause" => {
            rh_core::write_atomic(&dir().join("pause"), b"pause")?;
            json!({"message":"Pausing download…"})
        }
        "install" | "download" | "resume" => launch(args)?,
        "worker" => worker(exclusive("transfer.lock")?)?,
        _ => bail!("Unknown library operation."),
    };
    result["ok"] = json!(true);
    println!("{result}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resumes_only_at_verified_partial_offset() {
        assert_eq!(range_start(206, "bytes 16-63/64", 64, 16).unwrap(), 16);
        assert_eq!(range_start(200, "", 64, 16).unwrap(), 0);
        assert!(range_start(206, "bytes 14-63/64", 64, 16).is_err());
        assert!(range_start(206, "bytes 16-64/65", 64, 16).is_err());
        assert!(range_start(416, "", 64, 16).is_err());
    }

    #[test]
    fn shard_and_companion_discovery_and_invalidation() {
        let tmp = std::env::temp_dir().join(format!(
            "moon-shards-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&tmp).unwrap();
        let model = tmp.join("Example-UD-Q2_K_XL-00001-of-00002.gguf");
        let part = tmp.join("Example-UD-Q2_K_XL-00002-of-00002.gguf");
        let projector = tmp.join("mmproj-example.gguf");
        let profile = tmp.join("strata-example.json");
        let mut bytes = Vec::from(*b"GGUF");
        bytes.extend(3u32.to_le_bytes());
        bytes.extend(0u64.to_le_bytes());
        bytes.extend(1u64.to_le_bytes());
        bytes.extend(11u64.to_le_bytes());
        bytes.extend(b"split.count");
        bytes.extend(4u32.to_le_bytes());
        bytes.extend(2u32.to_le_bytes());
        fs::write(&model, &bytes).unwrap();
        fs::write(&projector, b"GGUF").unwrap();
        let idx = Index::default();
        assert!(inspect(&model, &idx).is_err());
        fs::write(&part, &bytes).unwrap();
        fs::write(
            &profile,
            json!({"args":["--model",model,"--port","8080"]}).to_string(),
        )
        .unwrap();
        assert_eq!(profile_weights(&profile).unwrap(), vec![normal(&model)]);
        let meta = inspect(&model, &idx).unwrap();
        assert_eq!(meta["quant"], "Q2_K_XL");
        assert_eq!(meta["parts"], 2);
        assert_eq!(meta["mmproj"], json!(projector));
        let mut paths = BTreeSet::new();
        walk(&tmp, 3, &mut paths, &mut 256);
        assert_eq!(paths, BTreeSet::from([normal(&model)]));
        fs::remove_file(&part).unwrap();
        assert!(inspect(&model, &idx).is_err());
        fs::remove_file(model).unwrap();
        fs::remove_file(projector).unwrap();
        fs::remove_file(profile).unwrap();
        fs::remove_dir(tmp).unwrap();
    }

    #[test]
    fn topology_is_not_inferred_from_companion_files() {
        for name in [
            "mmproj-A.gguf",
            "model-MTP.strata",
            "abc-engram.gguf",
            "draft-dflash.gguf",
            "Test-LoRA.gguf",
            "Qwen4-35B-A3B-PLE-Q4.gguf",
            "test.gguf.part",
            "other-00002-of-00003.gguf",
        ] {
            assert!(!model_name(name), "{name}");
        }
        assert!(model_name("Muse-Glimmer-1.5-30B-GSQ-RCO-IQ3_S.gguf"));
        assert_eq!(quant("Qwen4-35B-A3B-Compact.strata"), "COMPACT");
    }
}
