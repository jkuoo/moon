//! Install the Windows Terminal control package exactly as the upstream
//! bootstrapper does, but without running downloaded shell code or changing PATH.
//! The packaged updater verifies the signed feed and selects the CUDA/HIP
//! component against the real GPU and driver before activating it.
use super::*;
use std::process::Stdio;

const RELEASE: &str = "https://api.github.com/repos/Niko1221/Strata/releases/latest";
const ASSETS: &str = "https://github.com/Niko1221/Strata/releases/download";

struct Package {
    version: String,
    feed: String,
    file: String,
    sha: String,
    size: u64,
}

fn numeric(v: &str) -> bool {
    !v.is_empty()
        && v.len() < 40
        && v.split('.')
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
}

fn package(doc: &Value) -> Result<Package> {
    let tag = doc["tag_name"].as_str().unwrap_or("");
    ensure!(
        doc["draft"] == false && doc["prerelease"] == false && numeric(tag.trim_start_matches('v')),
        "No stable Strata release found."
    );
    let assets = doc["assets"]
        .as_array()
        .context("Missing GitHub release assets")?;
    let mut controls = assets.iter().filter_map(|asset| {
        let file = asset["name"].as_str()?;
        let v = file
            .strip_prefix("strata-control-")?
            .strip_suffix("-windows-x86_64.zip")?;
        Some((asset, file, v))
    });
    let (asset, file, version) = controls
        .next()
        .context("This release has no Windows x64 Terminal package.")?;
    ensure!(
        controls.next().is_none() && numeric(version),
        "Ambiguous package version"
    );
    let feed = format!("{ASSETS}/{tag}");
    ensure!(
        asset["browser_download_url"] == format!("{feed}/{file}"),
        "Unexpected Strata package origin."
    );
    let sha = asset["digest"]
        .as_str()
        .and_then(|v| v.strip_prefix("sha256:"))
        .context("Missing official package digest")?;
    let size = asset["size"].as_u64().unwrap_or(0);
    ensure!(
        (1..=512 * 1024 * 1024).contains(&size) && is_sha(sha),
        "Invalid package metadata."
    );
    Ok(Package {
        version: version.into(),
        feed,
        file: file.into(),
        sha: sha.into(),
        size,
    })
}

fn latest() -> Result<Package> {
    ensure!(
        cfg!(all(windows, target_arch = "x86_64")),
        "Moon installs Strata Terminal on Windows x64."
    );
    let doc = client()?
        .get(RELEASE)
        .timeout(Duration::from_secs(30))
        .send()?
        .error_for_status()?
        .json()?;
    package(&doc)
}

fn root() -> PathBuf {
    rh_core::home_dir().join("strata")
}

pub(super) fn release() -> Result<Value> {
    let p = latest()?;
    let installed = rh_core::strata::detect()
        .and_then(|path| fs::read_to_string(path.join("VERSION")).ok())
        .unwrap_or_default();
    let current = root().join(&p.version);
    let engine = active_engine(&current.join("components")).ok();
    Ok(
        json!({"version":p.version,"installed":installed.trim(),"backend":engine.as_deref().unwrap_or("Automatic (Strata hardware detection)"),
        "size_bytes":p.size,"available":installed.trim()!=p.version || engine.is_none(),
        "message":format!("Strata Terminal {}. Additional engine download depends on your GPU.", p.version)}),
    )
}

fn unpack(zip: &Path, dest: &Path, p: &Package) -> Result<()> {
    let mut reader = zip::ZipArchive::new(File::open(zip)?)?;
    let mut bytes = 0u64;
    fs::create_dir(dest)?;
    for i in 0..reader.len() {
        let mut entry = reader.by_index(i)?;
        let path = entry.enclosed_name().context("Unsafe Strata archive path")?;
        ensure!(
            !entry.is_symlink() && !path.to_string_lossy().contains(':'),
            "Unsupported archive link or stream."
        );
        bytes = bytes.checked_add(entry.size()).context("Archive overflow")?;
        ensure!(
            bytes < 2 * 1024 * 1024 * 1024,
            "Strata bundle is unexpectedly large."
        );
        let out = dest.join(path);
        if entry.is_dir() {
            fs::create_dir_all(out)?;
            continue;
        }
        fs::create_dir_all(out.parent().context("Missing package directory")?)?;
        let mut file = File::create_new(out)?;
        ensure!(
            std::io::copy(&mut entry, &mut file)? == entry.size(),
            "Incomplete archive member."
        );
    }
    ensure!(
        fs::read_to_string(dest.join("VERSION"))?.trim() == p.version
            && dest.join("python/python.exe").is_file()
            && dest.join("strata.py").is_file(),
        "Incomplete Strata Terminal bundle."
    );
    Ok(())
}

pub(super) fn install() -> Result<String> {
    let p = latest()?;
    let base = root();
    fs::create_dir_all(&base)?;
    let zip = base.join(&p.file);
    let mut meter = Meter::new(p.size);
    fetch(
        &format!("{}/{}", p.feed, p.file),
        &zip,
        p.size,
        &p.sha,
        &mut meter,
    )?;
    meter.stage("Extracting verified Strata Terminal")?;
    let dest = base.join(&p.version);
    if !dest.exists() {
        let staging = base.join(format!(
            "unpack-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_millis()
        ));
        unpack(&zip, &staging, &p)?;
        fs::rename(staging, &dest)?;
    }
    let components = dest.join("components");
    ensure!(!pause_requested(), "Installation paused.");
    meter.stage("Strata is verifying its signed feed and installing the engine selected for this GPU")?;
    let mut cmd = std::process::Command::new(dest.join("python/python.exe"));
    hide(&mut cmd);
    let result = cmd
        .current_dir(&dest)
        .env("PYTHONUTF8", "1")
        .env("PYTHONNOUSERSITE", "1")
        .env_remove("PYTHONHOME")
        .env_remove("PYTHONPATH")
        .env_remove("STRATA_UPDATE_TRUSTED_KEYS")
        .env("STRATA_COMPONENTS_DIR", &components)
        .arg(dest.join("strata.py"))
        .args([
            "update",
            "--yes",
            "--no-control",
            "--want-engine",
            "--feed",
            &p.feed,
            "--components-dir",
        ])
        .arg(&components)
        .args(["--output", "json"])
        .stdin(Stdio::null())
        .output()
        .context("Could not start the verified Strata runtime")?;
    let report: Value = serde_json::from_slice(&result.stdout).unwrap_or(Value::Null);
    if !result.status.success() {
        let note = report["message"]
            .as_str()
            .or_else(|| report["engine"]["note"].as_str())
            .filter(|s| s.len() < 260 && !s.contains(['?', '\n']) && !s.contains("://"))
            .unwrap_or("Check GPU drivers, network and free disk space.");
        bail!(
            "Strata could not install its verified GPU engine ({}). {}",
            result.status,
            note
        );
    }
    active_engine(&components)?;
    rh_core::write_atomic(&base.join("current.txt"), p.version.as_bytes())?;
    Ok(format!(
        "Installed Strata Terminal {} and its GPU engine.",
        p.version
    ))
}

fn active_engine(components: &Path) -> Result<String> {
    let state = read_json(&components.join(".updates/state.json"))?;
    let active = state["engine"]["active"]
        .as_str()
        .context("No verified GPU engine was activated by Strata.")?;
    ensure!(
        hub::safe_file(active)
            && !active.contains('/')
            && components
                .join("engine")
                .join(active)
                .join("strata.exe")
                .is_file(),
        "Missing Strata engine executable."
    );
    Ok(active.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn package_is_bound_to_stable_release_origin_version_and_digest() {
        let name = "strata-control-0.1.96-windows-x86_64.zip";
        let asset = json!({"name":name,"size":4096,"browser_download_url":format!("{ASSETS}/v0.2.44/{name}"),
            "digest":format!("sha256:{}","a".repeat(64))});
        let release = json!({"tag_name":"v0.2.44","draft":false,"prerelease":false,"assets":[asset]});
        assert_eq!(package(&release).unwrap().version, "0.1.96");
        for (key, value) in [
            ("digest", Value::Null),
            ("size", json!(0)),
            ("browser_download_url", json!("https://example.com/not-strata")),
        ] {
            let mut invalid = release.clone();
            invalid["assets"][0][key] = value;
            assert!(package(&invalid).is_err());
        }
        let mut invalid = release.clone();
        invalid["prerelease"] = json!(true);
        assert!(package(&invalid).is_err());
        let mut duplicate = release;
        duplicate["assets"].as_array_mut().unwrap().push(asset);
        assert!(package(&duplicate).is_err());
    }
}
