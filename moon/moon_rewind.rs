//! Local, bounded worktree undo. Keep preimages only for files that changed during a turn.
//! Never replay a command, move HEAD, touch the index or restore a mismatched postimage.
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    io::Write,
    path::{Component, Path, PathBuf},
    sync::Mutex,
};

type Files = BTreeMap<String, Vec<u8>>;
const MAX_FILE: u64 = 8 << 20;
const MAX_TREE: usize = 128 << 20;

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
    ensure!(
        root.is_absolute() && root.parent().is_some() && root != crate::repos::home_dir(),
        "Select a project folder."
    );
    let mut files = Files::new();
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
            total <= MAX_TREE && files.len() < 20000,
            "Project exceeds rewind limits."
        );
        files.insert(relative, fs::read(path)?);
    }
    Ok(files)
}

#[derive(Serialize, Deserialize)]
struct Change {
    before: Option<String>,
    after: Option<String>,
}
#[derive(Serialize, Deserialize)]
struct Record {
    root: PathBuf,
    changes: BTreeMap<String, Change>,
}

struct Start {
    root: PathBuf,
    path: PathBuf,
    files: Files,
}
impl Start {
    fn finish(self) -> Result<()> {
        let mut after = scan(&self.root)?;
        let mut changes = BTreeMap::new();
        for key in self.files.keys().chain(after.keys()) {
            if key.ends_with(".gitignore") || key.ends_with(".ignore") {
                ensure!(
                    self.files.get(key) == after.get(key),
                    "File exclusions changed."
                );
            }
        }
        for (name, bytes) in self.files {
            let next = after.remove(&name);
            if next.as_ref() == Some(&bytes) {
                continue;
            }
            ensure!(
                next.is_some() || !self.root.join(&name).try_exists()?,
                "File no longer tracked."
            );
            changes.insert(
                name,
                Change {
                    before: Some(STANDARD.encode(bytes)),
                    after: next.map(|v| hash(&v)),
                },
            );
        }
        for (name, bytes) in after {
            changes.insert(
                name,
                Change {
                    before: None,
                    after: Some(hash(&bytes)),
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
        tmp.persist_noclobber(self.path)?;
        Ok(())
    }
}

#[derive(Default)]
pub(crate) struct Capture(Mutex<HashMap<String, Start>>);
impl Capture {
    pub async fn begin(&self, data: &Path, chat: &str, message: &str, cwd: &str) {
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
