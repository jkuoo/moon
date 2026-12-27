//! Windows releases for Moon. The Zeron engine protocol's version and feed
//! are unrelated. All HTTP and download work runs off the UI thread.
use serde_json::Value as Json;
use sha2::{Digest, Sha256};
use std::{
    cell::{Cell, OnceCell, RefCell},
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    process::Command,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use zgx_script::{ScriptHost, Shared, Value};

const VERSION: &str = env!("MOON_VERSION");
const API: &str = "https://api.github.com/repos/jkuoo/moon/releases/latest";
const DOWNLOAD: &str = "https://github.com/jkuoo/moon/releases/download";
const MAX_INSTALLER: u64 = 300 * 1024 * 1024;
const INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);
const NETWORK: &str = "Couldn’t reach GitHub. Check your connection and try again.";
const UNPUBLISHED: &str = "No public stable release was found on GitHub.";
const LIMITED: &str = "GitHub has limited update checks. Try again later.";
const INVALID: &str = "This release doesn’t have a valid Moon installer and SHA-256 digest.";
const MISMATCH: &str =
    "The download didn’t match GitHub’s size or SHA-256 digest. Nothing was installed.";
const DISK: &str = "Couldn’t save the update. Check disk space and permissions.";
const STOPPED: &str = "Download canceled.";
const IDLE: &str = "Stable releases from jkuoo/moon on GitHub.";
type Result<T> = std::result::Result<T, &'static str>;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Release {
    version: String,
    size: u64,
    sha256: String,
}

fn version(text: &str) -> Result<[u16; 3]> {
    let mut parts = text.split('.');
    let mut result = [0; 3];
    for value in &mut result {
        let n = parts.next().ok_or(INVALID)?;
        *value = n.parse::<u16>().map_err(|_| INVALID)?;
        if value.to_string() != n {
            return Err(INVALID);
        }
    }
    if parts.next().is_some() {
        return Err(INVALID);
    }
    Ok(result)
}

fn filename(v: &str) -> String {
    format!("Moon-{v}-setup.exe")
}

fn asset_url(v: &str) -> String {
    format!("{DOWNLOAD}/v{v}/{}", filename(v))
}

fn release(doc: &Json, current: &str) -> Result<Option<Release>> {
    if doc["draft"] != false || doc["prerelease"] != false {
        return Err(INVALID);
    }
    let v = doc["tag_name"]
        .as_str()
        .and_then(|tag| tag.strip_prefix('v'))
        .ok_or(INVALID)?;
    if version(v)? <= version(current)? {
        return Ok(None);
    }
    let name = filename(v);
    let mut matching = doc["assets"]
        .as_array()
        .ok_or(INVALID)?
        .iter()
        .filter(|a| a["name"] == name);
    let asset = matching.next().ok_or(INVALID)?;
    if matching.next().is_some()
        || asset["state"] != "uploaded"
        || asset["browser_download_url"] != asset_url(v)
    {
        return Err(INVALID);
    }
    let size = asset["size"]
        .as_u64()
        .filter(|&n| (1..=MAX_INSTALLER).contains(&n))
        .ok_or(INVALID)?;
    let digest = asset["digest"]
        .as_str()
        .and_then(|s| s.strip_prefix("sha256:"))
        .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or(INVALID)?;
    Ok(Some(Release {
        version: v.to_owned(),
        size,
        sha256: digest.to_ascii_lowercase(),
    }))
}

fn http(timeout: u64) -> ureq::Agent {
    ureq::AgentBuilder::new()
        .user_agent(&format!("Moon/{VERSION}"))
        .redirects(0)
        .timeout(Duration::from_secs(timeout))
        .timeout_connect(Duration::from_secs(10))
        .build()
}

fn check_error(error: ureq::Error) -> &'static str {
    match error {
        ureq::Error::Status(404, _) => UNPUBLISHED,
        ureq::Error::Status(429, _) => LIMITED,
        ureq::Error::Status(403, response)
            if response.header("X-RateLimit-Remaining") == Some("0")
                || response.header("Retry-After").is_some() =>
        {
            LIMITED
        }
        _ => NETWORK,
    }
}

fn latest(current: &str) -> Result<Option<Release>> {
    let response = http(20)
        .get(API)
        .set("Accept", "application/vnd.github+json")
        .call()
        .map_err(check_error)?;
    if response.status() != 200 {
        return Err(NETWORK);
    }
    let mut bytes = Vec::new();
    response
        .into_reader()
        .take(1_048_577)
        .read_to_end(&mut bytes)
        .map_err(|_| NETWORK)?;
    if bytes.len() > 1_048_576 {
        return Err(INVALID);
    }
    release(
        &serde_json::from_slice(&bytes).map_err(|_| INVALID)?,
        current,
    )
}

pub fn cli_check() -> i32 {
    match latest(VERSION) {
        Ok(None) => 0,
        Ok(Some(_)) => 10,
        Err(INVALID) => 3,
        Err(UNPUBLISHED) => 4,
        Err(LIMITED) => 5,
        Err(_) => 2,
    }
}

// Never follow a repository-supplied URL. The canonical GitHub download may
// redirect to one of GitHub's HTTPS asset hosts. Do not log signed redirects.
fn github_asset(url: &str) -> bool {
    [
        "https://release-assets.githubusercontent.com/",
        "https://objects.githubusercontent.com/",
        "https://github-releases.githubusercontent.com/",
    ]
    .iter()
    .any(|s| url.starts_with(s))
}

fn download(v: &str) -> Result<impl Read> {
    let agent = http(300);
    let mut url = asset_url(v);
    for _ in 0..4 {
        let response = agent
            .get(&url)
            .set("Accept", "application/octet-stream")
            .set("Accept-Encoding", "identity")
            .call()
            .map_err(|_| NETWORK)?;
        match response.status() {
            200 => return Ok(response.into_reader()),
            301 | 302 | 303 | 307 | 308 => {
                url = response
                    .header("Location")
                    .filter(|loc| github_asset(loc))
                    .ok_or(INVALID)?
                    .to_owned();
            }
            _ => return Err(NETWORK),
        }
    }
    Err(NETWORK)
}

fn copy_verified(
    mut source: impl Read,
    mut dest: impl Write,
    release: &Release,
    cancel: &AtomicBool,
) -> Result<()> {
    let mut hash = Sha256::new();
    let mut count = 0;
    let mut buffer = [0u8; 64 * 1024];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(STOPPED);
        }
        let n = source.read(&mut buffer).map_err(|_| NETWORK)?;
        if n == 0 {
            break;
        }
        count += n as u64;
        if count > release.size {
            return Err(MISMATCH);
        }
        hash.update(&buffer[..n]);
        dest.write_all(&buffer[..n]).map_err(|_| DISK)?;
    }
    if count != release.size || format!("{:x}", hash.finalize()) != release.sha256 {
        return Err(MISMATCH);
    }
    Ok(())
}

// Keep this handle open through CreateProcess to deny writers and deletes
// between the final digest check and starting the per-user installer.
fn verified_file(path: &Path, release: &Release, cancel: &AtomicBool) -> Result<File> {
    let meta = path.symlink_metadata().map_err(|_| DISK)?;
    if !meta.is_file() || meta.len() != release.size {
        return Err(MISMATCH);
    }
    let mut file = OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(path)
        .map_err(|_| DISK)?;
    copy_verified(&mut file, io::sink(), release, cancel)?;
    Ok(file)
}

fn stage<R: Read>(
    dir: &Path,
    release: &Release,
    cancel: &AtomicBool,
    fetch: impl FnOnce() -> Result<R>,
) -> Result<PathBuf> {
    fs::create_dir_all(dir).map_err(|_| DISK)?;
    let dest = dir.join(filename(&release.version));
    if verified_file(&dest, release, cancel).is_ok() {
        return Ok(dest);
    }
    if cancel.load(Ordering::Relaxed) {
        return Err(STOPPED);
    }
    let input = fetch()?;
    let partial = dest.with_extension("part");
    // A power loss or closing during a download can leave a partial file.
    // Only remove our own exact filename. create_new never follows a link.
    let _ = fs::remove_file(&partial);
    let mut out = OpenOptions::new()
        .create_new(true)
        .write(true)
        .share_mode(0)
        .open(&partial)
        .map_err(|_| DISK)?;
    let result = copy_verified(input, &mut out, release, cancel)
        .and_then(|_| out.sync_all().map_err(|_| DISK));
    drop(out);
    let result = result.and_then(|_| fs::rename(&partial, &dest).map_err(|_| DISK));
    if result.is_err() {
        let _ = fs::remove_file(&partial);
    }
    result.map(|_| dest)
}

pub(crate) fn installed_dir() -> Option<PathBuf> {
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW};
    let key: Vec<u16> = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{E69AD026-3115-4650-BB24-288E3C131839}_is1"
        .encode_utf16().chain([0]).collect();
    let name: Vec<u16> = "InstallLocation".encode_utf16().chain([0]).collect();
    let mut buffer = [0u16; 1024];
    let mut bytes = size_of_val(&buffer) as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buffer.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    if status != 0 {
        return None;
    }
    let end = buffer.iter().position(|&unit| unit == 0)?;
    let dir = PathBuf::from(String::from_utf16(&buffer[..end]).ok()?);
    let exe = std::env::current_exe().ok()?;
    if !dir.is_absolute()
        || !dir.join("unins000.exe").is_file()
        || dir.join("zeron.exe").canonicalize().ok()? != exe.canonicalize().ok()?
    {
        return None;
    }
    // Use the executable's parent so /DIR never carries a trailing slash.
    Some(exe.parent()?.to_owned())
}

fn automatic(dir: &Path) -> bool {
    matches!(dir.join("disabled").try_exists(), Ok(false))
}

fn save_automatic(dir: &Path, enabled: bool) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let path = dir.join("disabled");
    if enabled {
        match fs::remove_file(path) {
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
            result => result,
        }
    } else if !path.try_exists()? {
        File::create_new(path).map(drop)
    } else {
        Ok(())
    }
}

fn due_in(dir: &Path) -> Duration {
    let elapsed = dir
        .join("checked")
        .metadata()
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .unwrap_or(INTERVAL);
    INTERVAL.saturating_sub(elapsed)
}

struct Pending {
    path: PathBuf,
    release: Release,
    manual: bool,
}

struct Updater {
    cache: Option<PathBuf>,
    enabled: Cell<bool>,
    task: RefCell<Option<Arc<AtomicBool>>>,
    pending: RefCell<Option<Pending>>,
    available: Cell<bool>,
    message: RefCell<String>,
    listeners: RefCell<Vec<Shared>>,
}

thread_local! {
    static UPDATER: OnceCell<Rc<Updater>> = const { OnceCell::new() };
}

async fn background<T: Send + 'static>(
    work: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    crate::about::on_tokio(async move { tokio::task::spawn_blocking(work).await })
        .await
        .and_then(|r| r.ok())
        .unwrap_or(Err(NETWORK))
}

impl Updater {
    fn new(cache: Option<PathBuf>) -> Self {
        Self {
            enabled: Cell::new(cache.as_deref().is_some_and(automatic)),
            cache,
            task: RefCell::default(),
            pending: RefCell::default(),
            available: Cell::new(false),
            message: RefCell::new(IDLE.into()),
            listeners: RefCell::default(),
        }
    }

    fn value(&self) -> Value {
        Value::record([
            ("supported", Value::Bool(true)),
            ("managed", Value::Bool(self.cache.is_some())),
            ("enabled", Value::Bool(self.enabled.get())),
            ("busy", Value::Bool(self.task.borrow().is_some())),
            ("available", Value::Bool(self.available.get())),
            ("ready", Value::Bool(self.pending.borrow().is_some())),
            ("message", Value::from(self.message.borrow().as_str())),
        ])
    }

    fn publish(&self, text: impl Into<String>) {
        self.message.replace(text.into());
        let value = self.value();
        for listener in self.listeners.borrow().iter() {
            listener.set(value.clone());
        }
    }

    fn cancel(&self) {
        if let Some(task) = self.task.take() {
            task.store(true, Ordering::Relaxed);
        }
        self.pending.take();
        self.available.set(false);
        self.publish(IDLE);
    }

    fn enable(self: &Rc<Self>, enabled: bool) {
        let Some(dir) = &self.cache else { return };
        if save_automatic(dir, enabled).is_err() {
            if !enabled {
                self.enabled.set(false);
                self.cancel();
                self.publish(
                    "Updates are off for this session. Moon couldn’t save the preference.",
                );
            } else {
                self.publish("Couldn’t save your update preference. Check permissions.");
            }
            return;
        }
        self.enabled.set(enabled);
        self.cancel();
        if enabled {
            self.check(false);
        }
    }

    fn check(self: &Rc<Self>, manual_download: bool) {
        if self.task.borrow().is_some() {
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.task.replace(Some(cancel.clone()));
        self.pending.take();
        self.available.set(false);
        self.publish("Checking GitHub for a new release…");
        let this = self.clone();
        crate::engine::get().spawn(async move {
            let result = this.run(manual_download, &cancel).await;
            if !cancel.load(Ordering::Relaxed) {
                this.task.take();
                this.publish(result.unwrap_or_else(String::from));
            }
        });
    }

    async fn run(&self, manual: bool, cancel: &Arc<AtomicBool>) -> Result<String> {
        let next = background(|| latest(VERSION)).await?;
        if cancel.load(Ordering::Relaxed) {
            return Err(STOPPED);
        }
        let Some(release) = next else {
            if let Some(dir) = &self.cache {
                // Throttle repeated short launches. A pending update always
                // needs fresh release metadata on the next launch.
                let _ = fs::create_dir_all(dir);
                let _ = fs::remove_file(dir.join("checked"));
                let _ = File::create_new(dir.join("checked"));
                let _ = fs::remove_file(dir.join(filename(VERSION)));
            }
            return Ok(format!("Moon {VERSION} is up to date."));
        };
        let version = release.version.clone();
        let Some(dir) = self.cache.clone() else {
            return Ok(format!(
                "Moon {version} is available. Download it from GitHub for this portable copy."
            ));
        };
        let _ = fs::remove_file(dir.join("checked"));
        if !manual && !self.enabled.get() {
            self.available.set(true);
            return Ok(format!(
                "Moon {version} is available. Download to install on your next idle exit."
            ));
        }
        self.publish(format!("Downloading and verifying Moon {version}…"));
        let flag = cancel.clone();
        let asset = release.clone();
        let path =
            background(move || stage(&dir, &asset, &flag, || download(&asset.version))).await?;
        if cancel.load(Ordering::Relaxed) {
            return Err(STOPPED);
        }
        self.pending.replace(Some(Pending {
            path,
            release,
            manual,
        }));
        Ok(format!(
            "Moon {version} is ready. Close Moon and its terminals when chats are idle to install."
        ))
    }

    async fn schedule(self: Rc<Self>) {
        let Some(dir) = &self.cache else { return };
        // No polling thread. Give the first window time to paint.
        zgx::timer::sleep(Duration::from_secs(15)).await;
        loop {
            let delay = due_in(dir);
            if delay.is_zero() && self.enabled.get() && automatic(dir) {
                self.check(false);
            }
            zgx::timer::sleep(if delay.is_zero() { INTERVAL } else { delay }).await;
        }
    }
}

pub fn install(host: &ScriptHost) {
    let updater = UPDATER.with(|cell| {
        cell.get_or_init(|| {
            let cache = installed_dir()
                .and_then(|_| crate::engine::data_dir())
                .map(|d| d.join("updates"));
            let service = Rc::new(Updater::new(cache));
            if service.cache.is_some() {
                crate::engine::get().spawn(service.clone().schedule());
            }
            service
        })
        .clone()
    });
    updater
        .listeners
        .borrow_mut()
        .push(host.shared("moon.update", updater.value()));
    let prefs = updater.clone();
    host.action("moon.update_enable", move |value| {
        if crate::plugins::preview::current().is_none()
            && let Value::Bool(on) = value
        {
            prefs.enable(on);
        }
    });
    let check = updater.clone();
    host.action("moon.update_check", move |_| {
        if crate::plugins::preview::current().is_none() {
            check.check(false);
        }
    });
    host.action("moon.update_manual", move |_| {
        if crate::plugins::preview::current().is_some() {
            return;
        }
        if updater.enabled.get() {
            return;
        }
        if updater.pending.borrow().is_some() {
            updater.cancel();
        } else if updater.available.get() {
            updater.check(true);
        }
    });
}

fn cli_idle(dir: &Path) -> bool {
    OpenOptions::new()
        .write(true)
        .share_mode(0)
        .open(dir.join("bin/moon.exe"))
        .is_ok()
}

fn with_pending(f: impl FnOnce(&Path, &Pending) -> bool) -> bool {
    UPDATER.with(|cell| {
        let Some(service) = cell.get() else {
            return false;
        };
        let Some(cache) = &service.cache else {
            return false;
        };
        let pending = service.pending.borrow();
        let Some(pending) = pending.as_ref() else {
            return false;
        };
        if !pending.manual && !automatic(cache) {
            return false;
        }
        let Some(dir) = installed_dir() else {
            return false;
        };
        cli_idle(&dir) && f(&dir, pending)
    })
}

pub fn pending() -> bool {
    with_pending(|_, _| true)
}

pub fn install_on_quit() {
    with_pending(|dir, pending| {
        let Ok(_guard) = verified_file(&pending.path, &pending.release, &AtomicBool::new(false))
        else {
            return false;
        };
        Command::new(&pending.path)
            .current_dir(dir)
            .args([
                "/VERYSILENT",
                "/SUPPRESSMSGBOXES",
                "/NORESTART",
                "/NOCLOSEAPPLICATIONS",
                "/SP-",
                "/MOONAUTO=1",
            ])
            .arg(format!("/DIR={}", dir.display()))
            .spawn()
            .is_ok()
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const CONTENT: &[u8] = b"test data, never executed";

    #[test]
    fn distinguish_unpublished_rate_limited_and_unavailable() {
        for (status, expected) in [(404, UNPUBLISHED), (429, LIMITED), (503, NETWORK)] {
            let res = ureq::Response::new(status, "Test", "").unwrap();
            assert_eq!(check_error(ureq::Error::Status(status, res)), expected);
        }
    }

    fn fixture() -> Json {
        let v = "1.10.0";
        json!({
            "draft":false, "prerelease":false, "tag_name":format!("v{v}"),
            "assets":[{"name":filename(v), "size":CONTENT.len(), "state":"uploaded",
                "digest":format!("sha256:{:x}", Sha256::digest(CONTENT)), "browser_download_url":asset_url(v)}]
        })
    }

    fn asset() -> Release {
        release(&fixture(), "1.9.8").unwrap().unwrap()
    }

    #[test]
    fn only_newer_canonical_stable_releases() {
        assert_eq!(asset().version, "1.10.0");
        assert_eq!(release(&fixture(), "1.10.0"), Ok(None));
        assert_eq!(release(&fixture(), "2.0.0"), Ok(None));
        assert!(version(VERSION).is_ok());
        for bad in [
            "",
            "v1.11",
            "1.11.0",
            "v01.11.0",
            "v1.11.0-rc.1",
            "v1.11.0.0",
            "v1.65536.0",
            "v1.+12.0",
            "v1.11.0/../run.exe",
        ] {
            let mut doc = fixture();
            doc["tag_name"] = json!(bad);
            assert_eq!(release(&doc, "1.0.0"), Err(INVALID));
        }
        for flag in ["draft", "prerelease"] {
            for value in [json!(true), Json::Null] {
                let mut doc = fixture();
                doc[flag] = value;
                assert_eq!(release(&doc, "1.0.0"), Err(INVALID));
            }
        }
    }

    #[test]
    fn ambiguous_missing_unsigned_metadata_and_cross_repo_assets_are_rejected() {
        for (field, value) in [
            ("size", json!(0)),
            ("size", json!(MAX_INSTALLER + 1)),
            ("digest", Json::Null),
            ("digest", json!("sha256:1234")),
            ("digest", json!(format!("sha256:{}", "g".repeat(64)))),
            ("state", json!("open")),
            ("name", json!("Moon-1.10.0.zip")),
            (
                "browser_download_url",
                json!(asset_url("1.10.0").replace("jkuoo", "other")),
            ),
        ] {
            let mut doc = fixture();
            doc["assets"][0][field] = value;
            assert_eq!(release(&doc, "1.0.0"), Err(INVALID));
        }
        let mut doc = fixture();
        doc["assets"]
            .as_array_mut()
            .unwrap()
            .push(fixture()["assets"][0].clone());
        assert_eq!(release(&doc, "1.0.0"), Err(INVALID));
        assert!(github_asset(
            "https://release-assets.githubusercontent.com/asset"
        ));
        for url in [
            "http://release-assets.githubusercontent.com/asset",
            "https://release-assets.githubusercontent.com.example.com/asset",
            "https://objects.githubusercontent.com@invalid.example/asset",
            "file:///setup.exe",
        ] {
            assert!(!github_asset(url));
        }
    }

    #[test]
    fn incomplete_oversized_modified_and_canceled_downloads_never_stage() {
        let dir = tempfile::tempdir().unwrap();
        let a = asset();
        let cancel = AtomicBool::new(false);
        for bytes in [
            &CONTENT[1..],
            &[0u8; CONTENT.len()][..],
            &[0u8; CONTENT.len() + 1][..],
        ] {
            assert_eq!(stage(dir.path(), &a, &cancel, || Ok(bytes)), Err(MISMATCH));
            assert_eq!(dir.path().read_dir().unwrap().count(), 0);
        }
        cancel.store(true, Ordering::Relaxed);
        assert_eq!(stage(dir.path(), &a, &cancel, || Ok(CONTENT)), Err(STOPPED));
        assert_eq!(dir.path().read_dir().unwrap().count(), 0);
    }

    #[test]
    fn cached_bytes_are_reverified_and_locked_through_launch() {
        let dir = tempfile::tempdir().unwrap();
        let a = asset();
        let cancel = AtomicBool::new(false);
        let dest = stage(dir.path(), &a, &cancel, || Ok(CONTENT)).unwrap();
        let cached =
            stage::<&[u8]>(dir.path(), &a, &cancel, || panic!("downloaded again")).unwrap();
        assert_eq!(cached, dest);
        let guard = verified_file(&dest, &a, &cancel).unwrap();
        assert!(fs::write(&dest, b"change").is_err());
        assert!(fs::remove_file(&dest).is_err());
        drop(guard);
        fs::write(&dest, [0u8; CONTENT.len()]).unwrap();
        assert!(verified_file(&dest, &a, &cancel).is_err());
        stage(dir.path(), &a, &cancel, || Ok(CONTENT)).unwrap();
        assert_eq!(fs::read(&dest).unwrap(), CONTENT);
    }

    #[test]
    fn defaults_persist_and_opting_out_cancels_in_flight_and_pending() {
        let dir = tempfile::tempdir().unwrap();
        assert!(due_in(dir.path()).is_zero());
        File::create_new(dir.path().join("checked")).unwrap();
        assert!(due_in(dir.path()) > Duration::from_secs(60));
        assert!(!Updater::new(None).enabled.get());
        let new = || Rc::new(Updater::new(Some(dir.path().to_owned())));
        let u = new();
        assert!(u.enabled.get());
        let flag = Arc::new(AtomicBool::new(false));
        u.task.replace(Some(flag.clone()));
        u.pending.replace(Some(Pending {
            release: asset(),
            path: dir.path().join("file"),
            manual: false,
        }));
        u.enable(false);
        assert!(flag.load(Ordering::Relaxed));
        assert!(u.pending.borrow().is_none());
        assert!(!new().enabled.get());
        save_automatic(dir.path(), true).unwrap();
        assert!(new().enabled.get());
    }

    #[test]
    fn cli_file_must_be_idle() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!cli_idle(dir.path()));
        fs::create_dir(dir.path().join("bin")).unwrap();
        let path = dir.path().join("bin/moon.exe");
        let busy = File::create_new(&path).unwrap();
        assert!(!cli_idle(dir.path()));
        drop(busy);
        assert!(cli_idle(dir.path()));
    }

    #[test]
    #[ignore = "requires a published GitHub release; verifies bytes without running setup"]
    fn live_github_release() {
        let asset = latest("0.0.0").unwrap().unwrap();
        assert_eq!(asset.version, VERSION);
        let dir = tempfile::tempdir().unwrap();
        let cancel = AtomicBool::new(false);
        let path = stage(dir.path(), &asset, &cancel, || download(&asset.version)).unwrap();
        verified_file(&path, &asset, &cancel).unwrap();
        assert_eq!(latest(VERSION), Ok(None));
    }
}
