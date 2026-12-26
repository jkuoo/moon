//! Local, bounded worktree undo. Keep preimages only for files that changed during a turn.
//! Never replay a command, move HEAD, touch the index or restore a mismatched postimage.
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use lz4_flex::block;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    io::Write,
    path::{Component, Path, PathBuf},
    sync::Mutex,
};

type Files = BTreeMap<String, Preimage>;
const MAX_FILE: u64 = 8 << 20;
const MAX_TREE: usize = 128 << 20;

// Only active turns use compressed data. Keep the limits based on original
// sizes and compare unchanged files without allocating a decompression buffer.
enum Preimage {
    Raw(Box<[u8]>),
    Packed {
        bytes: Box<[u8]>,
        len: usize,
        digest: [u8; 32],
    },
}
impl Preimage {
    fn capture(raw: Vec<u8>) -> Self {
        if raw.len() >= 2048 {
            let packed = block::compress(&raw);
            if packed.len() + 64 < raw.len() {
                return Self::Packed {
                    bytes: packed.into_boxed_slice(),
                    len: raw.len(),
                    digest: Sha256::digest(&raw).into(),
                };
            }
        }
        Self::Raw(raw.into_boxed_slice())
    }

    fn matches(&self, next: &[u8]) -> bool {
        match self {
            Self::Raw(bytes) => bytes.as_ref() == next,
            Self::Packed { len, digest, .. } => {
                *len == next.len() && Sha256::digest(next)[..] == digest[..]
            }
        }
    }
}

// Encode one changed file at a time while writing the existing JSON format.
impl Serialize for Preimage {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::Error;
        let decoded;
        let bytes = match self {
            Self::Raw(raw) => raw.as_ref(),
            Self::Packed { bytes, len, .. } => {
                decoded = block::decompress(bytes, *len).map_err(S::Error::custom)?;
                if !self.matches(&decoded) {
                    return Err(S::Error::custom("Invalid rewind preimage"));
                }
                &decoded
            }
        };
        serializer.serialize_str(&STANDARD.encode(bytes))
    }
}

pub(crate) fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
// One replaceable readable copy. The application database remains authoritative.
static WRITER: Mutex<()> = Mutex::new(());
fn transcript(data: &Path, id: &str) -> PathBuf {
    data.join("Chats")
        .join(format!("{}.md", hash(id.as_bytes())))
}
pub fn save_chat(data: &Path, chat: &zeron_proto::Chat, doc: &zeron_doc::SessionDoc) -> Result<()> {
    use zeron_doc::{MessagePart, MessageRole};
    let _guard = WRITER.lock().unwrap();
    let path = transcript(data, &chat.id);
    let dir = path.parent().unwrap();
    fs::create_dir_all(dir)?;
    let mut out = tempfile::NamedTempFile::new_in(dir)?;
    writeln!(out, "# {}\n", chat.title.as_deref().unwrap_or("Moon chat"))?;
    for e in doc.read_entries_shared()? {
        let role = match e.role {
            MessageRole::User => "You",
            MessageRole::Assistant => "Assistant",
            _ => continue,
        };
        let mut header = false;
        for part in &e.parts {
            if let MessagePart::Text { text, .. } = part {
                if !header {
                    writeln!(out, "## {role}\n")?;
                    header = true;
                }
                writeln!(out, "{text}\n")?;
            }
        }
    }
    out.persist(path)?;
    Ok(())
}
pub fn remove_chat(data: &Path, id: &str) {
    let _guard = WRITER.lock().unwrap();
    let _ = fs::remove_file(transcript(data, id));
    let _ = fs::remove_dir_all(data.join("moon-rewind").join(hash(id.as_bytes())));
}
fn location(data: &Path, chat: &str, message: &str) -> PathBuf {
    data.join("moon-rewind")
        .join(hash(chat.as_bytes()))
        .join(hash(message.as_bytes()))
}

fn excluded(name: &str) -> bool {
    let n = name.to_lowercase();
    matches!(
        n.as_str(),
        ".git"
            | ".hg"
            | ".svn"
            | "node_modules"
            | "target"
            | ".venv"
            | "__pycache__"
            | ".ssh"
            | ".aws"
            | ".gnupg"
            | ".npmrc"
            | "credentials.json"
            | "credentials.toml"
            | "id_rsa"
            | "id_ed25519"
    ) || n.starts_with(".env")
        || n.ends_with(".key")
        || n.ends_with(".pem")
        || n.ends_with(".pfx")
}
fn link(m: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        m.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        m.is_symlink()
    }
}
fn scan(root: &Path) -> Result<Files> {
    let mut files = Files::new();
    walk(root, |k, v| {
        files.insert(k, Preimage::capture(v));
        Ok(())
    })?;
    Ok(files)
}
fn walk(root: &Path, mut visit: impl FnMut(String, Vec<u8>) -> Result<()>) -> Result<()> {
    ensure!(
        root.is_absolute() && root.parent().is_some() && root != crate::repos::home_dir(),
        "Select a project folder."
    );
    let mut count = 0;
    let mut total = 0;
    let walk = ignore::WalkBuilder::new(root)
        .hidden(false)
        .require_git(false)
        .follow_links(false)
        .filter_entry(|e| {
            e.depth() == 0
                || (!excluded(&e.file_name().to_string_lossy())
                    && fs::symlink_metadata(e.path()).is_ok_and(|m| !link(&m)))
        })
        .build();
    for item in walk {
        let item = item?;
        if !item.file_type().is_some_and(|t| t.is_file()) {
            continue;
        }
        let path = item.path();
        let relative = path
            .strip_prefix(root)?
            .to_str()
            .context("Unsupported filename")?
            .to_owned();
        let size = item.metadata()?.len();
        ensure!(size <= MAX_FILE, "File exceeds rewind limits.");
        total += size as usize;
        ensure!(
            total <= MAX_TREE && count < 20000,
            "Project exceeds rewind limits."
        );
        visit(relative, fs::read(path)?)?;
        count += 1;
    }
    Ok(())
}

/// Manual copies are exported only on request. Never overwrite working files.
pub(crate) fn checkpoint(data: &Path, cwd: &str) -> Result<(PathBuf, usize)> {
    ensure!(
        Path::new(cwd).is_absolute(),
        "Choose a project folder first"
    );
    let root = Path::new(cwd).canonicalize()?;
    let base = data.canonicalize()?;
    ensure!(
        !root.starts_with(&base)
            && !base.starts_with(&root)
            && crate::repos::home_dir().canonicalize().ok().as_ref() != Some(&root),
        "Select a project directory."
    );
    let target = base.join("Moon checkpoints");
    fs::create_dir_all(&target)?;
    ensure!(
        !link(&fs::symlink_metadata(&target)?),
        "Choose a local storage folder."
    );
    let staging = tempfile::Builder::new()
        .prefix("snapshot-")
        .tempdir_in(&target)?;
    let mut count = 0;
    walk(&root, |name, bytes| {
        let dest = staging.path().join(&name);
        fs::create_dir_all(dest.parent().unwrap())?;
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(dest)?;
        file.write_all(&bytes)?;
        count += 1;
        Ok(())
    })?;
    Ok((staging.keep(), count))
}

// A per-chat cap prevents unbounded automatic retention without evicting an
// existing restore point. A full cache leaves chat-only rewind available.
fn room(dir: &Path, extra: u64, cap: u64) -> Result<()> {
    let mut used = extra;
    ensure!(used <= cap, "Rewind storage cap reached");
    for item in fs::read_dir(dir)? {
        let file = item?;
        if file.file_name().len() == 64 && file.file_type()?.is_file() {
            used = used.saturating_add(file.metadata()?.len());
            ensure!(used <= cap, "Rewind storage cap reached");
        }
    }
    Ok(())
}

#[derive(Serialize, Deserialize)]
struct Change<B> {
    before: Option<B>,
    after: Option<String>,
}
#[derive(Serialize, Deserialize)]
struct Record<B = String> {
    root: PathBuf,
    changes: BTreeMap<String, Change<B>>,
}

struct Start {
    root: PathBuf,
    path: PathBuf,
    files: Files,
}
impl Start {
    fn finish(self) -> Result<()> {
        // Compare one file at a time. Preserve conflict detection even if another
        // editor preserves a timestamp and writes the same number of bytes.
        let mut before = self.files;
        let mut changes = BTreeMap::new();
        let rules = |name: &str| name.ends_with(".gitignore") || name.ends_with(".ignore");
        walk(&self.root, |name, next| {
            let prior = before.remove(&name);
            if !prior.as_ref().is_some_and(|old| old.matches(&next)) {
                ensure!(!rules(&name), "File exclusions changed.");
                changes.insert(
                    name,
                    Change {
                        before: prior,
                        after: Some(hash(&next)),
                    },
                );
            }
            Ok(())
        })?;
        for (name, old) in before {
            ensure!(!rules(&name), "File exclusions changed.");
            ensure!(
                !self.root.join(&name).try_exists()?,
                "File no longer tracked."
            );
            changes.insert(
                name,
                Change {
                    before: Some(old),
                    after: None,
                },
            );
        }
        let dir = self.path.parent().unwrap();
        fs::create_dir_all(dir)?;
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        serde_json::to_writer(
            &mut tmp,
            &Record {
                root: self.root,
                changes,
            },
        )?;
        let cap = std::env::var("MOON_REWIND_MB")
            .ok()
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(512)
            .saturating_mul(1 << 20);
        let _guard = WRITER.lock().unwrap();
        room(dir, tmp.as_file().metadata()?.len(), cap)?;
        tmp.persist_noclobber(self.path)?;
        Ok(())
    }
}

#[derive(Default)]
pub(crate) struct Capture(Mutex<HashMap<String, Start>>);
impl Capture {
    pub async fn begin(&self, data: &Path, chat: &str, message: &str, cwd: &str) {
        if std::env::var_os("MOON_REWIND_MB").as_deref() == Some(std::ffi::OsStr::new("0")) {
            return;
        }
        let path = location(data, chat, message);
        let root = PathBuf::from(cwd);
        if !root.is_absolute() || data.starts_with(&root) || root.starts_with(data) || path.exists()
        {
            return;
        }
        let job = tokio::task::spawn_blocking(move || -> Result<Start> {
            let root = root.canonicalize()?;
            ensure!(
                crate::repos::home_dir().canonicalize().ok().as_ref() != Some(&root),
                "Select a project directory."
            );
            let files = scan(&root)?;
            Ok(Start { root, path, files })
        });
        if let Ok(Ok(start)) = job.await {
            self.0.lock().unwrap().insert(chat.to_owned(), start);
        }
    }
    pub fn finish(&self, chat: &str) {
        let Some(start) = self.0.lock().unwrap().remove(chat) else {
            return;
        };
        tokio::task::spawn_blocking(move || {
            if start.finish().is_err() {
                tracing::debug!("File rewind unavailable for this turn");
            }
        });
    }
}

fn checked(root: &Path, name: &str) -> Result<PathBuf> {
    ensure!(
        !name.is_empty() && !name.contains(':'),
        "Invalid checkpoint path"
    );
    let mut path = root.to_owned();
    for part in Path::new(name).components() {
        let Component::Normal(value) = part else {
            bail!("Invalid checkpoint path")
        };
        ensure!(
            !excluded(&value.to_string_lossy()),
            "Excluded checkpoint path"
        );
        path.push(value);
        match fs::symlink_metadata(&path) {
            Ok(m) => ensure!(!link(&m), "A file path now contains a link."),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
        }
    }
    Ok(path)
}
fn read(path: &Path) -> Result<Option<Vec<u8>>> {
    match fs::metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Ok(m) if m.is_file() && m.len() <= MAX_FILE && !link(&m) => Ok(Some(fs::read(path)?)),
        _ => bail!("A file is unavailable or has changed type."),
    }
}
type Image = Option<Vec<u8>>;
pub(crate) struct Plan {
    root: PathBuf,
    edits: BTreeMap<String, (Image, Image)>,
}
impl Plan {
    pub fn load(data: &Path, chat: &str, cwd: &str, ids: &[String]) -> Result<Self> {
        let root = Path::new(cwd)
            .canonicalize()
            .context("Open the original project folder to restore files.")?;
        let mut edits = BTreeMap::new();
        let mut bytes = 0;
        for id in ids.iter().rev() {
            let path = location(data, chat, id);
            let file = fs::File::open(path).context("No complete file history for this selection. Older or overlapping turns may lack checkpoints.")?;
            let record: Record = serde_json::from_reader(file)?;
            ensure!(record.root == root, "The checkout has changed.");
            for (name, change) in record.changes {
                if !edits.contains_key(&name) {
                    let now = read(&checked(&root, &name)?)?;
                    bytes += now.as_ref().map_or(0, Vec::len);
                    ensure!(bytes <= MAX_TREE, "Too many files to undo together.");
                    edits.insert(name.clone(), (now.clone(), now));
                }
                let (_, current) = edits.get_mut(&name).unwrap();
                ensure!(
                    current.as_deref().map(hash) == change.after,
                    "A file changed outside this turn. No files were restored."
                );
                *current = change.before.map(|v| STANDARD.decode(v)).transpose()?;
            }
        }
        edits.retain(|_, (a, b)| a != b);
        Ok(Self { root, edits })
    }
    pub fn names(&self) -> Vec<String> {
        self.edits.keys().cloned().collect()
    }
    fn write(&self, name: &str, from: &Image, to: &Image) -> Result<()> {
        let path = checked(&self.root, name)?;
        ensure!(read(&path)? == *from, "The file changed during rewind.");
        if let Some(bytes) = to {
            let dir = path.parent().unwrap();
            fs::create_dir_all(dir)?;
            let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
            tmp.write_all(bytes)?;
            if from.is_some() {
                tmp.as_file()
                    .set_permissions(fs::metadata(&path)?.permissions())?;
                tmp.persist(path)?;
            } else {
                tmp.persist_noclobber(path)?;
            }
        } else {
            fs::remove_file(path)?;
        }
        Ok(())
    }
    pub fn rollback(&self) -> Result<()> {
        for (n, (a, b)) in self.edits.iter().rev() {
            self.write(n, b, a)?;
        }
        Ok(())
    }
    pub fn apply(&self) -> Result<()> {
        for (i, (name, (old, new))) in self.edits.iter().enumerate() {
            if let Err(err) = self.write(name, old, new) {
                for (n, (a, b)) in self.edits.iter().take(i).rev() {
                    self.write(n, b, a)
                        .context("Rollback incomplete. Check the project files.")?;
                }
                return Err(err.context("Could not restore the files. Chat kept."));
            }
        }
        Ok(())
    }
}

#[test]
fn moon_rewind_compact_snapshot() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let data = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    let source = |file: usize| -> String {
        (0..512)
            .map(|line| format!("pub fn item_{file}_{line}(v: usize) -> usize {{ v + {line} }}\n"))
            .collect()
    };
    let mut raw_size = 0;
    for i in 0..128 {
        let text = source(i);
        raw_size += text.len() + size_of::<Vec<u8>>();
        fs::write(root.join(format!("{i}.rs")), text)?;
    }
    let files = scan(&root)?;
    let retained: usize = files
        .values()
        .map(|image| {
            size_of::<Preimage>()
                + match image {
                    Preimage::Packed { bytes, .. } | Preimage::Raw(bytes) => bytes.len(),
                }
        })
        .sum();
    eprintln!("Rewind values (128 source files): {raw_size} bytes raw, {retained} retained");
    assert!(retained < raw_size / 2);
    let edited = root.join("0.rs");
    let deleted = root.join("1.rs");
    fs::write(&edited, source(0).replace("pub", "mod"))?;
    fs::remove_file(&deleted)?;
    Start {
        root: root.clone(),
        path: location(data.path(), "chat", "1"),
        files,
    }
    .finish()?;
    let load = || Plan::load(data.path(), "chat", root.to_str().unwrap(), &["1".into()]);
    let plan = load()?;
    assert_eq!(plan.names(), ["0.rs", "1.rs"]);
    fs::write(&edited, source(0).replace("pub", "let"))?;
    assert!(load().is_err() && plan.apply().is_err());
    fs::write(&edited, source(0).replace("pub", "mod"))?;
    plan.apply()?;
    assert_eq!(fs::read_to_string(&edited)?, source(0));
    assert_eq!(fs::read_to_string(&deleted)?, source(1));
    Ok(())
}

#[test]
fn moon_rewind_skips_compression_for_small_and_incompressible_files() {
    let noise: Vec<u8> = (0u32..256)
        .flat_map(|i| Sha256::digest(i.to_le_bytes()))
        .collect();
    for raw in [vec![], vec![1; 1024], noise] {
        let image = Preimage::capture(raw.clone());
        assert!(matches!(image, Preimage::Raw(_)));
        assert!(image.matches(&raw));
        assert_eq!(serde_json::to_value(image).unwrap(), STANDARD.encode(raw));
    }
}

#[test]
fn moon_rewind_files() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let data = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    let file = root.join("edit.txt");
    fs::write(&file, b"original")?;
    let start = |id: &str| -> Result<Start> {
        Ok(Start {
            root: root.clone(),
            path: location(data.path(), "chat", id),
            files: scan(&root)?,
        })
    };
    let first = start("1")?;
    fs::write(&file, b"one")?;
    fs::write(root.join("new.txt"), b"added")?;
    first.finish()?;
    let second = start("2")?;
    fs::remove_file(&file)?;
    second.finish()?;
    let load = || {
        Plan::load(
            data.path(),
            "chat",
            root.to_str().unwrap(),
            &["1".into(), "2".into()],
        )
    };
    let plan = load()?;
    fs::write(&file, b"manual")?;
    assert!(load().is_err() && plan.apply().is_err());
    assert_eq!(fs::read(&file)?, b"manual");
    fs::remove_file(&file)?;
    load()?.apply()?;
    assert_eq!(fs::read(&file)?, b"original");
    assert!(!root.join("new.txt").exists());
    assert!(checked(&root, "../escape").is_err());
    Ok(())
}

#[test]
fn moon_checkpoint_is_separate_and_bounded() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("project");
    let data = dir.path().join("storage");
    fs::create_dir_all(&root)?;
    fs::create_dir_all(&data)?;
    fs::write(root.join("ok.txt"), "v1")?;
    fs::write(root.join(".env"), "excluded")?;
    let (snapshot, n) = checkpoint(&data, root.to_str().unwrap())?;
    assert_eq!(n, 1);
    fs::write(root.join("ok.txt"), "v2")?;
    assert_eq!(fs::read_to_string(snapshot.join("ok.txt"))?, "v1");
    assert!(!snapshot.join(".env").exists());
    fs::write(data.join(hash(b"sample")), b"123")?;
    assert!(room(&data, 2, 4).is_err());
    assert!(room(&data, 2, 5).is_ok());
    Ok(())
}
