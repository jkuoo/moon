//! The tools the model may call: reading, searching and changing files, and running commands.
//!
//! Each call is first *planned* (arguments checked, the change worked out, nothing touched),
//! so an approval prompt can show exactly what will happen, and then *applied*.

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use regex::{Regex, RegexBuilder};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

/// The most text `read_file` returns in one call.
const MAX_READ_BYTES: usize = 120_000;
/// A single line longer than this is cut, so one line cannot use up a whole read.
const MAX_LINE_BYTES: usize = 20_000;
/// Files larger than this are not opened by the read, edit and write tools.
const MAX_FILE_BYTES: u64 = 10 * 1024 * 1024;
const MAX_SEARCH_FILE_BYTES: u64 = 2_000_000;
const DEFAULT_READ_LINES: usize = 2000;
const MAX_SEARCH_HITS: usize = 200;
const MAX_FIND_HITS: usize = 500;
const MAX_LIST_ENTRIES: usize = 500;
const MAX_OUTPUT_CHARS: usize = 16_000;
const MAX_COMMAND_SECS: u64 = 900;
/// How long a search or a file listing may walk the disk before it returns what it has.
const WALK_SECS: u64 = 30;
/// How much command output is kept in memory: the first and the last part of each stream.
const OUTPUT_HEAD_BYTES: usize = 64 * 1024;
const OUTPUT_TAIL_BYTES: usize = 128 * 1024;
/// After a command ends, how long to wait for output that is still arriving, and how long a
/// silent pipe is given before we stop waiting for a background process to close it.
const PIPE_GRACE: Duration = Duration::from_secs(3);
const PIPE_IDLE: Duration = Duration::from_millis(300);
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub fn definitions() -> Value {
    let tool = |name: &str, description: &str, properties: Value, required: &[&str]| {
        json!({
            "type": "function",
            "function": {
                "name": name,
                "description": description,
                "parameters": { "type": "object", "properties": properties, "required": required },
            },
        })
    };
    json!([
        tool(
            "read_file",
            "Read a text file. Returns up to 2000 lines; use offset and limit for longer files.",
            json!({
                "path": { "type": "string", "description": "File path, relative to the workspace or absolute" },
                "offset": { "type": "integer", "description": "First line to read, starting at 1" },
                "limit": { "type": "integer", "description": "How many lines to read" },
            }),
            &["path"],
        ),
        tool(
            "list_dir",
            "List the files and folders directly inside a directory.",
            json!({ "path": { "type": "string", "description": "Directory path; defaults to the workspace root" } }),
            &[],
        ),
        tool(
            "search_text",
            "Search file contents with a regular expression. Skips files ignored by .gitignore. Returns matching lines as path:line: text.",
            json!({
                "pattern": { "type": "string", "description": "Regular expression" },
                "path": { "type": "string", "description": "Directory or file to search; defaults to the workspace root" },
                "glob": { "type": "string", "description": "Only search files matching this glob, e.g. *.rs" },
                "case_sensitive": { "type": "boolean" },
            }),
            &["pattern"],
        ),
        tool(
            "find_files",
            "Find files by name with a glob pattern such as **/*.toml or src/**/mod.rs.",
            json!({
                "pattern": { "type": "string" },
                "path": { "type": "string", "description": "Directory to search; defaults to the workspace root" },
            }),
            &["pattern"],
        ),
        tool(
            "edit_file",
            "Replace an exact piece of text in a file. old_text must match the file exactly, including indentation, and must be unique unless replace_all is true. Read the file first.",
            json!({
                "path": { "type": "string" },
                "old_text": { "type": "string" },
                "new_text": { "type": "string" },
                "replace_all": { "type": "boolean" },
            }),
            &["path", "old_text", "new_text"],
        ),
        tool(
            "write_file",
            "Create a file, or replace the whole contents of an existing one. Prefer edit_file for small changes.",
            json!({ "path": { "type": "string" }, "content": { "type": "string" } }),
            &["path", "content"],
        ),
        tool(
            "run_command",
            "Run a command in Windows PowerShell from the workspace folder and return its output and exit code. Do not start programs that never exit.",
            json!({
                "command": { "type": "string" },
                "timeout_secs": { "type": "integer", "description": "Stop the command after this many seconds (default 120)" },
            }),
            &["command"],
        ),
        tool(
            "update_plan",
            "Show the user a short to-do list for a task with several steps, and keep it current as steps finish.",
            json!({
                "entries": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "content": { "type": "string" },
                            "status": { "type": "string", "enum": ["pending", "in_progress", "completed"] },
                        },
                        "required": ["content", "status"],
                    },
                },
            }),
            &["entries"],
        ),
    ])
}

pub enum Action {
    Read { path: PathBuf, offset: usize, limit: usize },
    List { path: PathBuf },
    Search { pattern: String, path: PathBuf, glob: Option<String>, case_sensitive: bool },
    Find { pattern: String, path: PathBuf },
    /// A change worked out while planning. `old` is what the file held then (`None`: no file),
    /// and nothing is written if that is no longer true.
    Write { path: PathBuf, old: Option<String>, new: String, summary: String },
    /// An edit to a file outside the workspace that is only worked out once it is approved,
    /// so that a refusal cannot be used to learn what such a file contains.
    Edit { path: PathBuf, old_text: String, new_text: String, replace_all: bool, label: String },
    /// The same for a whole-file write outside the workspace.
    Overwrite { path: PathBuf, content: String, label: String },
    Run { command: String, timeout: Duration },
    Plan { entries: Vec<Value> },
}

pub struct Planned {
    /// Tool kind in Agent Client Protocol terms: read, edit, search, execute, think.
    pub kind: &'static str,
    pub title: String,
    pub raw_input: Value,
    pub location: Option<String>,
    /// Whether to ask the user first when the session is supervised.
    pub needs_permission: bool,
    /// Kind to show in the approval request; differs from `kind` for reads outside the workspace.
    pub ask_kind: &'static str,
    /// The change an edit or write will make. `None` for a change outside the workspace that
    /// is worked out after approval; `Outcome::diff` carries it then.
    pub diff: Option<Diff>,
    /// The path this call reads or changes really lies outside the workspace, links and
    /// junctions followed. Always false for commands and plan updates.
    pub outside_workspace: bool,
    pub action: Action,
}

#[derive(Clone)]
pub struct Diff {
    pub path: String,
    pub old: Option<String>,
    pub new: String,
}

pub struct Outcome {
    pub ok: bool,
    pub text: String,
    /// The change that was made, when it could not be shown in `Planned::diff` beforehand.
    pub diff: Option<Diff>,
}

impl Outcome {
    fn ok(text: impl Into<String>) -> Self {
        Self { ok: true, text: text.into(), diff: None }
    }
    fn fail(text: impl Into<String>) -> Self {
        Self { ok: false, text: text.into(), diff: None }
    }
}

// ---------------------------------------------------------------------------------------------
// Paths
// ---------------------------------------------------------------------------------------------

/// Removes `.` and resolves `..` the way Windows does: by name, without looking at the disk.
fn clean(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => match out.components().next_back() {
                Some(Component::Normal(_)) => {
                    out.pop();
                }
                // Already at the top of the drive: `C:\..` is `C:\`.
                Some(Component::RootDir) => {}
                // A relative path keeps the parents it cannot resolve.
                _ => out.push(".."),
            },
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Reads `\\?\C:\x` as `C:\x` and `\\?\UNC\server\share` as `\\server\share`, and refuses the
/// other device paths (pipes, raw volumes), which are not files.
fn plain(raw: &str) -> Result<PathBuf, String> {
    let text = raw.trim();
    let slashed = text.replace('/', "\\");
    let device = [r"\\?\", r"\\.\", r"\??\"].iter().find_map(|prefix| slashed.strip_prefix(prefix));
    let Some(rest) = device else {
        return Ok(PathBuf::from(text));
    };
    if let Some(share) = rest.get(..4).filter(|p| p.eq_ignore_ascii_case(r"UNC\")).map(|_| &rest[4..]) {
        return Ok(PathBuf::from(format!(r"\\{share}")));
    }
    let bytes = rest.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Ok(PathBuf::from(rest));
    }
    Err(format!("{text} is a device path, not a file or folder"))
}

fn unverbatim(path: &Path) -> PathBuf {
    plain(&path.to_string_lossy()).unwrap_or_else(|_| path.to_path_buf())
}

/// Turns a path argument into a full, tidy path. Relative paths start at the workspace.
fn resolve(cwd: &Path, raw: &str) -> Result<PathBuf, String> {
    let path = plain(raw)?;
    if matches!(path.components().next(), Some(Component::Prefix(_))) && !path.has_root() {
        return Err(format!(
            "{} is a drive-relative path. Give the full path (for example C:\\folder\\file) or a path relative to the workspace.",
            raw.trim()
        ));
    }
    let full = clean(&if path.is_absolute() { path } else { cwd.join(path) });
    for part in full.components() {
        if let Component::Normal(name) = part {
            // Windows drops these silently, so the name checked would not be the name opened.
            if name.to_string_lossy().ends_with(['.', ' ']) {
                return Err(format!(
                    "{} has a part that ends with a dot or a space, which Windows does not allow",
                    raw.trim()
                ));
            }
        }
    }
    Ok(full)
}

fn lowered(path: &Path) -> String {
    path.to_string_lossy().replace('/', "\\").trim_end_matches('\\').to_ascii_lowercase()
}

/// Whether `target` is `root` or below it, going by the names alone.
fn within(root: &Path, target: &Path) -> bool {
    let (root, target) = (lowered(root), lowered(target));
    target == root || target.starts_with(&format!("{root}\\"))
}

/// Where a path really leads: links and junctions followed, short names expanded. The part of
/// the path that does not exist yet is kept as written. `None` when something on the way
/// exists but cannot be resolved, such as a link to nowhere.
fn real_path(path: &Path) -> Option<PathBuf> {
    let mut missing = Vec::new();
    let mut at = path;
    loop {
        if let Ok(real) = std::fs::canonicalize(at) {
            let mut real = unverbatim(&real);
            real.extend(missing.iter().rev());
            return Some(real);
        }
        if std::fs::symlink_metadata(at).is_ok() {
            return None;
        }
        missing.push(at.file_name()?);
        at = at.parent()?;
    }
}

/// Whether `path` is the workspace folder `cwd` or really lies inside it.
///
/// Both are resolved on disk first, so a link or junction inside the workspace that leads out
/// of it counts as outside, and another spelling of an inside path (a short 8.3 name, a
/// `\\?\` prefix) counts as inside.
pub fn inside(cwd: &Path, path: &Path) -> bool {
    let (root, target) = (clean(&unverbatim(cwd)), clean(&unverbatim(path)));
    match (real_path(&root), real_path(&target)) {
        (Some(root), Some(target)) => within(&root, &target),
        _ => false,
    }
}

/// A path as shown to the user and the model: relative when it is written under the workspace.
fn shown(cwd: &Path, path: &Path) -> String {
    let root = clean(cwd);
    if within(&root, path) {
        let rel: PathBuf = path.components().skip(root.components().count()).collect();
        let text = rel.to_string_lossy().replace('\\', "/");
        if text.is_empty() { ".".into() } else { text }
    } else {
        path.to_string_lossy().into_owned()
    }
}

/// Like `shown`, but says where a path leads when it only looks as if it were in the workspace.
fn label(cwd: &Path, path: &Path, outside: bool) -> String {
    let text = shown(cwd, path);
    if outside && within(&clean(cwd), path) {
        match real_path(path) {
            Some(real) => format!("{text} (links to {})", real.display()),
            None => format!("{text} (a link that cannot be followed)"),
        }
    } else {
        text
    }
}

// ---------------------------------------------------------------------------------------------
// Arguments
// ---------------------------------------------------------------------------------------------

fn text_arg<'a>(args: &'a Value, key: &str) -> Result<&'a str, String> {
    args.get(key).and_then(Value::as_str).ok_or_else(|| format!("missing argument: {key}"))
}

/// A whole number, also when the model wrote it as `10.0` or `"10"`.
fn number_arg(args: &Value, key: &str) -> Option<u64> {
    let whole = |n: f64| (n.fract() == 0.0 && (0.0..=9.0e15).contains(&n)).then_some(n as u64);
    match args.get(key)? {
        Value::Number(n) => n.as_u64().or_else(|| whole(n.as_f64()?)),
        Value::String(s) => {
            let s = s.trim();
            s.parse::<u64>().ok().or_else(|| whole(s.parse::<f64>().ok()?))
        }
        _ => None,
    }
}

fn bool_arg(args: &Value, key: &str) -> bool {
    match args.get(key) {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => s.eq_ignore_ascii_case("true"),
        _ => false,
    }
}

// ---------------------------------------------------------------------------------------------
// Commands we refuse
// ---------------------------------------------------------------------------------------------

/// The patterns behind `destructive_reason`, matched against the lower-cased command.
///
/// A seatbelt, not a sandbox: it catches the plain ways of wiping a drive, a user folder or a
/// system folder. It does not follow variables, scripts written to disk, short 8.3 names or a
/// `cd` to a root followed by a relative delete.
static RULES: LazyLock<Vec<(Regex, &'static str)>> = LazyLock::new(|| {
    // Where a command name can begin: the start, after a separator, or handed to another shell.
    const START: &str = r#"(?:^|[;&|({\n]|\bcmd(?:\.exe)?\b[^|;&\n]*?\s/[ck]|\s-c(?:ommand)?|\b(?:iex|invoke-expression))\s*['"]?\s*"#;
    // An optional folder in front of a program name, as in C:\Windows\System32\shutdown.exe.
    const FOLDER: &str = r#"(?:[^\s'"|;&]*[\\/])?"#;
    const VERBS: &str = "rm|del|erase|rmdir|rd|remove-item|ri";
    const HOME_VARS: &str = "userprofile|homepath";
    const SYSTEM_VARS: &str = r"homedrive|systemdrive|systemroot|windir|programfiles(?:\(x86\))?|programw6432|programdata|allusersprofile|public|onedrive|appdata|localappdata";
    // A user folder, or one of the folders directly in it that hold a person's files.
    let home = r#"(?:~|\$home|\$\{?env:(?:<vars>)\}?|%(?:<vars>)%|[a-z]:[\\/]users[\\/][^\\/\s'"]+)(?:[\\/](?:documents|desktop|downloads|pictures|music|videos|onedrive|appdata(?:[\\/](?:local|roaming))?|\.ssh))?"#
        .replace("<vars>", HOME_VARS);
    let system = r#"(?:\$\{?env:(?:<vars>)\}?|%(?:<vars>)%|[a-z]:[\\/](?:windows(?:[\\/](?:system32|syswow64))?|users|program files(?: \(x86\))?|programdata))"#
        .replace("<vars>", SYSTEM_VARS);
    // A drive, a user or system folder, the root, or only `..` steps; optionally `*` or `*.*`.
    let roots = r#"(?:(?:[a-z]:|<home>|<system>|\.\.(?:[\\/]\.\.)*)[\\/]?|[\\/])(?:\*(?:\.\*)?)?"#
        .replace("<home>", &home)
        .replace("<system>", &system);
    let rules: [(&str, &str); 15] = [
        (r"<start><folder>format(?:\.com)?\s+[a-z]:", "it formats a drive"),
        (
            r"\b(?:format-volume|clear-disk|initialize-disk|remove-partition|diskpart)\b",
            "it changes disks or partitions",
        ),
        (
            r#"<start>(?:<verbs>)\b[^|;&\n]*[\s:]['"]?<roots>['"]?(?:\s|$|[;|&)}])"#,
            "it deletes a drive root, your user folder or a system folder",
        ),
        (
            r#"\b(?:get-childitem|gci|ls|dir)\b[^|;\n]*[\s:]['"]?<roots>['"]?(?:\s[^;\n]*)?\|\s*(?:<verbs>)\b"#,
            "it deletes everything in a drive root, your user folder or a system folder",
        ),
        (
            r#"\b(?:get-childitem|gci|ls|dir)\b[^|;\n]*[\s:]['"]?<roots>['"]?(?:\s[^;\n]*)?\|\s*(?:%|foreach(?:-object)?)\s*\{[^}\n]*\b(?:<verbs>)\b"#,
            "it deletes everything in a drive root, your user folder or a system folder",
        ),
        (
            r#"\[(?:system\.)?io\.directory\]::delete\(\s*['"]?<roots>['"]?\s*[,)]"#,
            "it deletes a drive root, your user folder or a system folder",
        ),
        (
            r#"\brobocopy(?:\.exe)?\b[^|;&\n]*\s['"]?<roots>['"]?(?:\s[^|;&\n]*)?\s/(?:mir|purge)\b"#,
            "it mirrors over a drive root, your user folder or a system folder, deleting what is there",
        ),
        (r"\b(?:bcdedit|bootrec|vssadmin\s+delete|wbadmin\s+delete)\b", "it changes boot or recovery data"),
        (r"\bcipher(?:\.exe)?\s+/w\b", "it overwrites the free space of a drive"),
        (
            r#"\breg(?:\.exe)?\s+delete\s+['"]?(?:hk(?:lm|cr|ey_local_machine|ey_classes_root)\b|hk(?:cu|ey_current_user)(?:\\software(?:\\(?:microsoft|classes))?)?\\?['"]?(?:\s|$))"#,
            "it deletes system registry keys",
        ),
        (
            r#"\b(?:<verbs>)\b[^|;&\n]*\s['"]?(?:(?:hklm|hkcr|registry::hkey_local_machine|registry::hkey_classes_root):|(?:hkcu|registry::hkey_current_user):[\\/]?(?:software(?:[\\/](?:microsoft|classes))?)?[\\/]?['"]?(?:\s|$))"#,
            "it deletes system registry keys",
        ),
        (
            r#"<start><folder>shutdown(?:\.exe)?\b[^|;&\n]*[\s'"][/-][srhpgl](?:['"\s]|$)"#,
            "it shuts down or restarts the PC",
        ),
        (r"\b(?:restart-computer|stop-computer)\b", "it shuts down or restarts the PC"),
        (r"\bmkfs\b|\bdd\s[^|;&\n]*\bof=", "it overwrites a disk"),
        (
            r"\b(?:powershell|pwsh)(?:\.exe)?\b[^|;&\n]*\s[-/](?:e|ec|en[a-z]*)\s",
            "it runs an encoded PowerShell command, which cannot be checked",
        ),
    ];
    rules
        .into_iter()
        .map(|(pattern, reason)| {
            let pattern = pattern
                .replace("<start>", START)
                .replace("<folder>", FOLDER)
                .replace("<verbs>", VERBS)
                .replace("<roots>", &roots);
            (Regex::new(&pattern).expect("a rule for destructive commands is not a valid pattern"), reason)
        })
        .collect()
});

/// Commands we refuse to run in any mode. The user can still run them personally.
pub fn destructive_reason(command: &str) -> Option<&'static str> {
    // Lower case, without PowerShell's escape character (so `Rem``ove-Item` and a command
    // continued on the next line read as written) and without the `\\?\` path prefix.
    let text = command
        .to_ascii_lowercase()
        .replace("`\r\n", " ")
        .replace("`\n", " ")
        .replace('`', "")
        .replace(r"\\?\", "");
    RULES.iter().find_map(|(rule, reason)| rule.is_match(&text).then_some(*reason))
}

// ---------------------------------------------------------------------------------------------
// Reading and writing text files
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq)]
enum Encoding {
    Utf8,
    Utf8Bom,
    Utf16Le,
    Utf16Be,
}

struct TextFile {
    text: String,
    encoding: Encoding,
    /// The text is exactly what the file holds; false when bytes that are not valid in its
    /// encoding had to be replaced, so writing the text back would damage the file.
    exact: bool,
}

/// Decodes a file's bytes, or returns `None` when they do not look like text.
fn decode(bytes: &[u8]) -> Option<TextFile> {
    let utf16 = |body: &[u8], encoding: Encoding, unit: fn([u8; 2]) -> u16| {
        let units: Vec<u16> = body.chunks_exact(2).map(|pair| unit([pair[0], pair[1]])).collect();
        match String::from_utf16(&units) {
            Ok(text) => TextFile { text, encoding, exact: body.len() % 2 == 0 },
            Err(_) => TextFile { text: String::from_utf16_lossy(&units), encoding, exact: false },
        }
    };
    // Windows PowerShell's `>` writes UTF-16 with a byte order mark.
    if let Some(body) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        return Some(utf16(body, Encoding::Utf16Le, u16::from_le_bytes));
    }
    if let Some(body) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        return Some(utf16(body, Encoding::Utf16Be, u16::from_be_bytes));
    }
    let (body, encoding) = match bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        Some(body) => (body, Encoding::Utf8Bom),
        None => (bytes, Encoding::Utf8),
    };
    if body.iter().take(8192).any(|b| *b == 0) {
        return None;
    }
    let text = String::from_utf8_lossy(body);
    let exact = matches!(text, std::borrow::Cow::Borrowed(_));
    Some(TextFile { text: text.into_owned(), encoding, exact })
}

fn encode(text: &str, encoding: Encoding) -> Vec<u8> {
    let marked = encoding != Encoding::Utf8;
    let text = if marked { text.strip_prefix('\u{feff}').unwrap_or(text) } else { text };
    match encoding {
        Encoding::Utf8 => text.as_bytes().to_vec(),
        Encoding::Utf8Bom => [&[0xEF, 0xBB, 0xBF][..], text.as_bytes()].concat(),
        Encoding::Utf16Le => {
            [0xFF, 0xFE].into_iter().chain(text.encode_utf16().flat_map(u16::to_le_bytes)).collect()
        }
        Encoding::Utf16Be => {
            [0xFE, 0xFF].into_iter().chain(text.encode_utf16().flat_map(u16::to_be_bytes)).collect()
        }
    }
}

fn human(bytes: u64) -> String {
    let mut size = bytes as f64;
    let mut unit = "";
    for name in ["KB", "MB", "GB", "TB"] {
        if size < 1024.0 {
            break;
        }
        size /= 1024.0;
        unit = name;
    }
    if unit.is_empty() { format!("{bytes} bytes") } else { format!("{size:.1} {unit}") }
}

/// True for a file on a disk; false for a pipe, a console or another device, where a read
/// may never return.
fn is_disk_file(file: &std::fs::File) -> bool {
    use std::os::windows::io::AsRawHandle;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetFileType(handle: *mut std::ffi::c_void) -> u32;
    }
    const FILE_TYPE_DISK: u32 = 1;
    // SAFETY: the handle stays open for as long as `file` is borrowed.
    unsafe { GetFileType(file.as_raw_handle().cast()) == FILE_TYPE_DISK }
}

/// Reads a file after checking that it is a file and small enough to be worth reading.
fn read_bytes(path: &Path) -> Result<Vec<u8>, String> {
    let failed = |e: std::io::Error| format!("could not read {}: {e}", path.display());
    let too_big = |size: u64| {
        format!(
            "{} is {} and the file tools only open files up to {} MB. Use a command such as Select-String or Get-Content -TotalCount to look at part of it.",
            path.display(),
            human(size),
            MAX_FILE_BYTES / (1024 * 1024)
        )
    };
    let meta = std::fs::metadata(path).map_err(failed)?;
    if meta.is_dir() {
        return Err(format!("{} is a folder, not a file", path.display()));
    }
    if meta.len() > MAX_FILE_BYTES {
        return Err(too_big(meta.len()));
    }
    let file = std::fs::File::open(path).map_err(failed)?;
    if !is_disk_file(&file) {
        return Err(format!("{} is not a regular file", path.display()));
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize + 1);
    // The file may have grown since its size was checked.
    file.take(MAX_FILE_BYTES + 1).read_to_end(&mut bytes).map_err(failed)?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err(too_big(bytes.len() as u64));
    }
    Ok(bytes)
}

/// Reads a text file for showing or searching. Bytes that are not valid text are replaced.
fn load(path: &Path) -> Result<TextFile, String> {
    decode(&read_bytes(path)?).ok_or_else(|| format!("{} looks like a binary file", path.display()))
}

/// The file at `path`, or `None` when there is nothing there.
fn existing(path: &Path) -> Result<Option<TextFile>, String> {
    match std::fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        _ => load(path).map(Some),
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Endings {
    Crlf,
    Lf,
    Unknown,
}

/// The line endings a text uses. Mixed text counts as Windows-style when most lines are.
fn endings(text: &str) -> Endings {
    let crlf = text.matches("\r\n").count();
    let lf = text.matches('\n').count() - crlf;
    if crlf > lf {
        Endings::Crlf
    } else if crlf == 0 && lf > 0 {
        Endings::Lf
    } else {
        Endings::Unknown
    }
}

fn with_endings(text: &str, endings: Endings) -> String {
    match endings {
        Endings::Crlf => text.replace("\r\n", "\n").replace('\n', "\r\n"),
        Endings::Lf => text.replace("\r\n", "\n"),
        Endings::Unknown => text.to_owned(),
    }
}

/// How often `needle` occurs in `hay`, counting occurrences that overlap.
fn occurrences(hay: &str, needle: &str) -> usize {
    let step = needle.chars().next().map_or(1, char::len_utf8);
    let (mut count, mut at) = (0, 0);
    while let Some(found) = hay[at..].find(needle) {
        count += 1;
        at += found + step;
    }
    count
}

/// Complaints about an edit's arguments alone, which say nothing about any file.
fn check_edit(old: &str, new: &str) -> Result<(), String> {
    if old.is_empty() {
        return Err("old_text is empty; use write_file to create a file".into());
    }
    if old == new {
        return Err("old_text and new_text are the same".into());
    }
    Ok(())
}

fn apply_edit(content: &str, old: &str, new: &str, all: bool) -> Result<String, String> {
    check_edit(old, new)?;
    // The new text gets the file's line endings, whichever way the model wrote them.
    let new = with_endings(new, endings(content));
    // Look for the old text as written, then with Windows and with plain line endings.
    let mut wanted = vec![old.to_owned()];
    if old.contains('\n') {
        let lf = old.replace("\r\n", "\n");
        wanted.push(lf.replace('\n', "\r\n"));
        wanted.push(lf);
    }
    for old in &wanted {
        match occurrences(content, old) {
            0 => continue,
            1 => {}
            _ if all => {}
            count => {
                return Err(format!(
                    "old_text appears {count} times. Include more surrounding lines to make it unique, or set replace_all."
                ));
            }
        }
        let updated = if all { content.replace(old, &new) } else { content.replacen(old, &new, 1) };
        if updated == content {
            return Err("old_text and new_text are the same".into());
        }
        return Ok(updated);
    }
    Err("old_text was not found in the file. Read the file again and copy the text exactly.".into())
}

/// What a write will do: what the file holds now (`None`: no file) and what it will hold.
struct Change {
    old: Option<String>,
    new: String,
}

fn plan_edit(path: &Path, old_text: &str, new_text: &str, all: bool) -> Result<Change, String> {
    let file = load(path)?;
    if !file.exact {
        let kind = if matches!(file.encoding, Encoding::Utf16Le | Encoding::Utf16Be) { "UTF-16" } else { "UTF-8" };
        return Err(format!(
            "{} is not valid {kind} text; editing it would corrupt it. Nothing was changed.",
            path.display()
        ));
    }
    let new = apply_edit(&file.text, old_text, new_text, all)?;
    Ok(Change { old: Some(file.text), new })
}

fn plan_write(path: &Path, content: &str) -> Result<Change, String> {
    if matches!(std::fs::symlink_metadata(path), Err(e) if e.kind() == std::io::ErrorKind::NotFound) {
        return Ok(Change { old: None, new: content.to_owned() });
    }
    // Only text is replaced: what is there now could not be shown truthfully for approval,
    // and a model that asks to overwrite a binary file has most likely mistaken the path.
    let file = decode(&read_bytes(path)?).filter(|file| file.exact).ok_or_else(|| {
        format!(
            "{} is not a text file (it is binary, or not valid UTF-8), so it was not overwritten. If replacing it is really intended, delete it first.",
            path.display()
        )
    })?;
    // Keep Windows line endings when the model, as usual, wrote plain ones.
    let new = if endings(&file.text) == Endings::Crlf {
        with_endings(content, Endings::Crlf)
    } else {
        content.to_owned()
    };
    Ok(Change { old: Some(file.text), new })
}

fn write_summary(label: &str, replaced: bool, content: &str) -> String {
    let lines = content.lines().count();
    if replaced { format!("Replaced {label} ({lines} lines).") } else { format!("Created {label} ({lines} lines).") }
}

/// Writes `new` to `path` if the file still holds `old`, in the encoding the file had.
fn commit(path: &Path, old: Option<&str>, new: &str) -> Result<(), String> {
    // The file may have changed while the user was deciding.
    let encoding = match (old, existing(path)) {
        (None, Ok(None)) => Encoding::Utf8,
        (Some(old), Ok(Some(file))) if file.text == old => file.encoding,
        _ => {
            return Err(
                "The file changed since it was read, so nothing was written. Read it again and retry.".into()
            );
        }
    };
    write_atomic(path, &encode(new, encoding))
}

/// Replaces a file in one step: the bytes go to a temporary file beside it, which then takes
/// its place, so a crash cannot leave the file half written.
fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    static SERIAL: AtomicU64 = AtomicU64::new(0);
    // Write through a link to the file it names instead of replacing the link.
    let target = match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => std::fs::canonicalize(path)
            .map(|real| unverbatim(&real))
            .map_err(|e| format!("could not follow the link {}: {e}", path.display()))?,
        _ => path.to_path_buf(),
    };
    let failed = |e: std::io::Error| format!("could not write {}: {e}", target.display());
    if let Ok(meta) = std::fs::metadata(&target) {
        if meta.is_dir() {
            return Err(format!("{} is a folder", target.display()));
        }
        if meta.permissions().readonly() {
            return Err(format!("could not write {}: the file is read-only", target.display()));
        }
    }
    let (Some(parent), Some(name)) = (target.parent(), target.file_name()) else {
        return Err(format!("{} is not a file path", target.display()));
    };
    std::fs::create_dir_all(parent).map_err(|e| format!("could not create {}: {e}", parent.display()))?;
    let temp = parent.join(format!(
        ".{}.{}-{}.tmp",
        name.to_string_lossy(),
        std::process::id(),
        SERIAL.fetch_add(1, Ordering::Relaxed)
    ));
    let mut file = match std::fs::OpenOptions::new().write(true).create_new(true).open(&temp) {
        Ok(file) => file,
        // No new files may be made in this folder; the file itself may still be writable.
        Err(_) => return std::fs::write(&target, bytes).map_err(failed),
    };
    let written = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    if let Err(e) = written {
        let _ = std::fs::remove_file(&temp);
        return Err(failed(e));
    }
    if std::fs::rename(&temp, &target).is_err() {
        // Another program holds the file open in a way that forbids replacing it. All the
        // bytes are known to fit on the disk by now, so write into the file directly.
        let _ = std::fs::remove_file(&temp);
        return std::fs::write(&target, bytes).map_err(failed);
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Planning
// ---------------------------------------------------------------------------------------------

/// Checks a tool call and works out what it will do, without doing it.
pub fn plan(name: &str, args: &Value, cwd: &Path, default_timeout: u64) -> Result<Planned, String> {
    let root = unverbatim(cwd);
    if !root.is_absolute() && name != "update_plan" {
        return Err(format!("the workspace folder {} is not an absolute path", cwd.display()));
    }
    let cwd = &clean(&root);
    let dir_arg = || resolve(cwd, args.get("path").and_then(Value::as_str).unwrap_or("."));
    match name {
        "read_file" => {
            let path = resolve(cwd, text_arg(args, "path")?)?;
            let outside = !inside(cwd, &path);
            Ok(Planned {
                kind: "read",
                title: format!("Read {}", label(cwd, &path, outside)),
                raw_input: json!({ "path": path.to_string_lossy() }),
                location: Some(path.to_string_lossy().into_owned()),
                needs_permission: outside,
                ask_kind: "other",
                diff: None,
                outside_workspace: outside,
                action: Action::Read {
                    path,
                    offset: number_arg(args, "offset").unwrap_or(1).max(1) as usize,
                    limit: number_arg(args, "limit").unwrap_or(DEFAULT_READ_LINES as u64).max(1) as usize,
                },
            })
        }
        "list_dir" => {
            let path = dir_arg()?;
            let outside = !inside(cwd, &path);
            Ok(Planned {
                kind: "read",
                title: format!("List {}", label(cwd, &path, outside)),
                raw_input: json!({ "path": path.to_string_lossy() }),
                location: Some(path.to_string_lossy().into_owned()),
                needs_permission: outside,
                ask_kind: "other",
                diff: None,
                outside_workspace: outside,
                action: Action::List { path },
            })
        }
        "search_text" => {
            let pattern = text_arg(args, "pattern")?.to_owned();
            let case_sensitive = bool_arg(args, "case_sensitive");
            RegexBuilder::new(&pattern)
                .build()
                .map_err(|e| format!("the pattern is not a valid regular expression: {e}"))?;
            let path = dir_arg()?;
            let outside = !inside(cwd, &path);
            let glob = args.get("glob").and_then(Value::as_str).filter(|g| !g.is_empty()).map(str::to_owned);
            Ok(Planned {
                kind: "search",
                title: format!("Search for {pattern}"),
                raw_input: json!({ "pattern": pattern, "path": path.to_string_lossy() }),
                location: None,
                needs_permission: outside,
                ask_kind: "other",
                diff: None,
                outside_workspace: outside,
                action: Action::Search { pattern, path, glob, case_sensitive },
            })
        }
        "find_files" => {
            let pattern = text_arg(args, "pattern")?.to_owned();
            let path = dir_arg()?;
            let outside = !inside(cwd, &path);
            Ok(Planned {
                kind: "search",
                title: format!("Find files {pattern}"),
                raw_input: json!({ "pattern": pattern, "path": path.to_string_lossy() }),
                location: None,
                needs_permission: outside,
                ask_kind: "other",
                diff: None,
                outside_workspace: outside,
                action: Action::Find { pattern, path },
            })
        }
        "edit_file" => {
            let path = resolve(cwd, text_arg(args, "path")?)?;
            let old_text = text_arg(args, "old_text")?.to_owned();
            let new_text = text_arg(args, "new_text")?.to_owned();
            let replace_all = bool_arg(args, "replace_all");
            check_edit(&old_text, &new_text)?;
            let outside = !inside(cwd, &path);
            let label = label(cwd, &path, outside);
            let location = path.to_string_lossy().into_owned();
            let (diff, action) = match plan_edit(&path, &old_text, &new_text, replace_all) {
                Ok(change) => (
                    Some(Diff { path: location.clone(), old: change.old.clone(), new: change.new.clone() }),
                    Action::Write { path, old: change.old, new: change.new, summary: format!("Edited {label}.") },
                ),
                // Inside the workspace the model may read the file anyway, so say what is wrong.
                Err(e) if !outside => return Err(e),
                // Outside it, why the edit fails (no such file, text not found, found three
                // times) says something about a file nobody has agreed to show. Ask first;
                // the real answer comes when the approved edit is applied.
                Err(_) => (None, Action::Edit { path, old_text, new_text, replace_all, label: label.clone() }),
            };
            Ok(Planned {
                kind: "edit",
                title: format!("Edit {label}"),
                raw_input: json!({ "path": location }),
                location: Some(location),
                needs_permission: true,
                ask_kind: "edit",
                diff,
                outside_workspace: outside,
                action,
            })
        }
        "write_file" => {
            let path = resolve(cwd, text_arg(args, "path")?)?;
            let content = text_arg(args, "content")?.to_owned();
            let outside = !inside(cwd, &path);
            let label = label(cwd, &path, outside);
            let location = path.to_string_lossy().into_owned();
            let (diff, action) = match plan_write(&path, &content) {
                Ok(change) => (
                    Some(Diff { path: location.clone(), old: change.old.clone(), new: change.new.clone() }),
                    Action::Write {
                        summary: write_summary(&label, change.old.is_some(), &change.new),
                        path,
                        old: change.old,
                        new: change.new,
                    },
                ),
                Err(e) if !outside => return Err(e),
                Err(_) => (None, Action::Overwrite { path, content, label: label.clone() }),
            };
            Ok(Planned {
                kind: "edit",
                title: format!("Write {label}"),
                raw_input: json!({ "path": location }),
                location: Some(location),
                needs_permission: true,
                ask_kind: "edit",
                diff,
                outside_workspace: outside,
                action,
            })
        }
        "run_command" => {
            let command = text_arg(args, "command")?.trim().to_owned();
            if command.is_empty() {
                return Err("the command is empty".into());
            }
            if let Some(reason) = destructive_reason(&command) {
                return Err(format!(
                    "Blocked: this command was not run because {reason}. Tell the user; they can run it themselves if they really want to."
                ));
            }
            let secs = number_arg(args, "timeout_secs").unwrap_or(default_timeout).clamp(1, MAX_COMMAND_SECS);
            Ok(Planned {
                kind: "execute",
                title: format!("`{}`", command.replace('`', "\\`")),
                raw_input: json!({ "command": command }),
                location: None,
                needs_permission: true,
                ask_kind: "execute",
                diff: None,
                outside_workspace: false,
                action: Action::Run { command, timeout: Duration::from_secs(secs) },
            })
        }
        "update_plan" => {
            let entries = args
                .get("entries")
                .and_then(Value::as_array)
                .cloned()
                .ok_or("missing argument: entries")?;
            Ok(Planned {
                kind: "think",
                title: "Update plan".into(),
                raw_input: Value::Null,
                location: None,
                needs_permission: false,
                ask_kind: "think",
                diff: None,
                outside_workspace: false,
                action: Action::Plan { entries },
            })
        }
        other => Err(format!("unknown tool: {other}")),
    }
}

// ---------------------------------------------------------------------------------------------
// Applying
// ---------------------------------------------------------------------------------------------

const STOPPED: &str = "stopped by the user";

/// Tells long-running disk work when to give up.
struct Stop {
    cancel: CancellationToken,
    deadline: Instant,
}

enum Halt {
    Cancelled,
    OutOfTime,
}

impl Stop {
    fn new(cancel: &CancellationToken) -> Self {
        Self { cancel: cancel.clone(), deadline: Instant::now() + Duration::from_secs(WALK_SECS) }
    }

    fn halt(&self) -> Option<Halt> {
        if self.cancel.is_cancelled() {
            Some(Halt::Cancelled)
        } else if Instant::now() >= self.deadline {
            Some(Halt::OutOfTime)
        } else {
            None
        }
    }
}

pub async fn apply(action: Action, cwd: &Path, cancel: &CancellationToken) -> Outcome {
    match action {
        Action::Read { path, offset, limit } => stoppable(cancel, move |_| read_file(&path, offset, limit)).await,
        Action::List { path } => stoppable(cancel, move |stop| list_dir(&path, stop)).await,
        Action::Search { pattern, path, glob, case_sensitive } => {
            let root = clean(&unverbatim(cwd));
            stoppable(cancel, move |stop| {
                search_text(&root, &pattern, &path, glob.as_deref(), case_sensitive, stop)
            })
            .await
        }
        Action::Find { pattern, path } => {
            let root = clean(&unverbatim(cwd));
            stoppable(cancel, move |stop| find_files(&root, &pattern, &path, stop)).await
        }
        Action::Write { path, old, new, summary } => {
            blocking(move || match commit(&path, old.as_deref(), &new) {
                Ok(()) => Outcome::ok(summary),
                Err(e) => Outcome::fail(e),
            })
            .await
        }
        Action::Edit { path, old_text, new_text, replace_all, label } => {
            blocking(move || match plan_edit(&path, &old_text, &new_text, replace_all) {
                Ok(change) => finish(&path, change, format!("Edited {label}.")),
                Err(e) => Outcome::fail(e),
            })
            .await
        }
        Action::Overwrite { path, content, label } => {
            blocking(move || match plan_write(&path, &content) {
                Ok(change) => {
                    let summary = write_summary(&label, change.old.is_some(), &change.new);
                    finish(&path, change, summary)
                }
                Err(e) => Outcome::fail(e),
            })
            .await
        }
        Action::Run { command, timeout } => run_command(&command, cwd, timeout, cancel).await,
        Action::Plan { .. } => Outcome::ok("Plan updated."),
    }
}

/// Carries out a change that was worked out only now, and reports it with its diff.
fn finish(path: &Path, change: Change, summary: String) -> Outcome {
    match commit(path, change.old.as_deref(), &change.new) {
        Ok(()) => Outcome {
            ok: true,
            text: summary,
            diff: Some(Diff { path: path.to_string_lossy().into_owned(), old: change.old, new: change.new }),
        },
        Err(e) => Outcome::fail(e),
    }
}

async fn blocking(work: impl FnOnce() -> Outcome + Send + 'static) -> Outcome {
    tokio::task::spawn_blocking(work)
        .await
        .unwrap_or_else(|e| Outcome::fail(format!("the tool crashed: {e}")))
}

/// Runs disk work that only reads, and returns at once when the user stops the turn. The
/// work itself checks `Stop` between files and winds down on its own thread.
async fn stoppable(cancel: &CancellationToken, work: impl FnOnce(&Stop) -> Outcome + Send + 'static) -> Outcome {
    let stop = Stop::new(cancel);
    let task = tokio::task::spawn_blocking(move || work(&stop));
    // Searches stop themselves at `WALK_SECS`; this is for a disk or share that does not answer.
    let patience = Duration::from_secs(WALK_SECS + 15);
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Outcome::fail(STOPPED),
        done = task => done.unwrap_or_else(|e| Outcome::fail(format!("the tool crashed: {e}"))),
        _ = tokio::time::sleep(patience) => Outcome::fail(format!(
            "gave up after {} seconds: the disk or network share did not answer",
            patience.as_secs()
        )),
    }
}

fn read_file(path: &Path, offset: usize, limit: usize) -> Outcome {
    let text = match load(path) {
        Ok(file) => file.text,
        Err(e) => return Outcome::fail(e),
    };
    let total = text.lines().count();
    if total == 0 {
        return Outcome::ok("(the file is empty)");
    }
    if offset > total {
        return Outcome::fail(format!("the file has only {total} lines"));
    }
    let mut out = String::new();
    let mut last = offset - 1;
    let mut cut = 0;
    for line in text.lines().skip(offset - 1).take(limit) {
        // A very long line (minified code, a lockfile, JSON on one line) is shown in part,
        // so that it can be returned at all and cannot crowd out everything else.
        let mut end = line.len().min(MAX_LINE_BYTES);
        while !line.is_char_boundary(end) {
            end -= 1;
        }
        if !out.is_empty() && out.len() + end > MAX_READ_BYTES {
            break;
        }
        out.push_str(&line[..end]);
        if end < line.len() {
            out.push_str(&format!(" [line cut here: {} more bytes]", line.len() - end));
            cut += 1;
        }
        out.push('\n');
        last += 1;
    }
    if offset > 1 || last < total {
        out.push_str(&format!("\n[lines {offset}-{last} of {total}; use offset and limit to read more]"));
    }
    if cut > 0 {
        out.push_str(&format!(
            "\n[{cut} long line(s) cut at {MAX_LINE_BYTES} bytes; use a command to see the rest of such a line]"
        ));
    }
    Outcome::ok(out)
}

fn list_dir(path: &Path, stop: &Stop) -> Outcome {
    let entries = match std::fs::read_dir(path) {
        Ok(entries) => entries,
        Err(e) => return Outcome::fail(format!("could not list {}: {e}", path.display())),
    };
    let mut names = Vec::new();
    for entry in entries.flatten() {
        if stop.cancel.is_cancelled() {
            return Outcome::fail(STOPPED);
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        names.push(if entry.path().is_dir() { format!("{name}/") } else { name });
    }
    names.sort_by_key(|n| (!n.ends_with('/'), n.to_ascii_lowercase()));
    let total = names.len();
    if total == 0 {
        return Outcome::ok("(the folder is empty)");
    }
    names.truncate(MAX_LIST_ENTRIES);
    let mut out = names.join("\n");
    if total > MAX_LIST_ENTRIES {
        out.push_str(&format!("\n[{} more entries not shown]", total - MAX_LIST_ENTRIES));
    }
    Outcome::ok(out)
}

/// Walks a folder, leaving out `.git` and whatever `.gitignore` files exclude, whether or not
/// the folder is a git repository. Links and junctions are not followed. Names come in order,
/// so the same search gives the same answer twice.
fn walker(path: &Path) -> ignore::Walk {
    ignore::WalkBuilder::new(path)
        .hidden(false)
        .require_git(false)
        .follow_links(false)
        .sort_by_file_name(|a, b| a.cmp(b))
        .filter_entry(|e| e.file_name() != ".git")
        .build()
}

fn relative(root: &Path, path: &Path) -> String {
    shown(root, &clean(path))
}

/// A glob as the model wrote it, with `/` between folders and no leading `./`.
fn glob_text(pattern: &str) -> String {
    let text = pattern.trim().replace('\\', "/");
    let mut rest = text.as_str();
    while let Some(shorter) = rest.strip_prefix("./") {
        rest = shorter;
    }
    rest.to_owned()
}

/// File names on Windows do not differ by case, so neither do globs.
fn glob_matcher(pattern: &str, literal_separator: bool) -> Result<globset::GlobMatcher, String> {
    globset::GlobBuilder::new(pattern)
        .literal_separator(literal_separator)
        .case_insensitive(true)
        .build()
        .map(|glob| glob.compile_matcher())
        .map_err(|e| format!("invalid glob: {e}"))
}

fn out_of_time(found: usize, what: &str) -> String {
    format!(
        "stopped after {WALK_SECS} seconds with {found} {what} so far; the rest was not looked at. Narrow the path or the pattern."
    )
}

fn search_text(
    root: &Path,
    pattern: &str,
    path: &Path,
    glob: Option<&str>,
    case_sensitive: bool,
    stop: &Stop,
) -> Outcome {
    let regex = match RegexBuilder::new(pattern).case_insensitive(!case_sensitive).build() {
        Ok(regex) => regex,
        Err(e) => return Outcome::fail(format!("invalid pattern: {e}")),
    };
    let matcher = match glob.map(|g| glob_matcher(&glob_text(g), false)) {
        Some(Ok(matcher)) => Some(matcher),
        Some(Err(e)) => return Outcome::fail(e),
        None => None,
    };
    let base_len = clean(path).components().count();
    let mut hits = Vec::new();
    let mut note = None;
    'files: for entry in walker(path) {
        match stop.halt() {
            Some(Halt::Cancelled) => return Outcome::fail(STOPPED),
            Some(Halt::OutOfTime) => {
                note = Some(out_of_time(hits.len(), "matches"));
                break;
            }
            None => {}
        }
        let Ok(entry) = entry else { continue };
        if !entry.file_type().is_some_and(|t| t.is_file()) {
            continue;
        }
        let file = entry.path();
        if let Some(matcher) = &matcher {
            // The glob may name the file, or its path from the workspace or from the search folder.
            let name = file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let from_base: PathBuf = clean(file).components().skip(base_len).collect();
            if !matcher.is_match(&name)
                && !matcher.is_match(relative(root, file))
                && !matcher.is_match(from_base.to_string_lossy().replace('\\', "/"))
            {
                continue;
            }
        }
        if entry.metadata().map(|m| m.len() > MAX_SEARCH_FILE_BYTES).unwrap_or(true) {
            continue;
        }
        let Ok(loaded) = load(file) else { continue };
        for (number, line) in loaded.text.lines().enumerate() {
            if regex.is_match(line) {
                if hits.len() == MAX_SEARCH_HITS {
                    note = Some(format!("stopped at {MAX_SEARCH_HITS} matches; narrow the search"));
                    break 'files;
                }
                let shown: String = line.trim_end().chars().take(300).collect();
                hits.push(format!("{}:{}: {}", relative(root, file), number + 1, shown));
            }
        }
    }
    match (hits.is_empty(), note) {
        (true, None) => Outcome::ok("No matches."),
        (true, Some(note)) => Outcome::fail(note),
        (false, None) => Outcome::ok(hits.join("\n")),
        (false, Some(note)) => Outcome::ok(format!("{}\n[{note}]", hits.join("\n"))),
    }
}

fn find_files(root: &Path, pattern: &str, path: &Path, stop: &Stop) -> Outcome {
    let pattern = glob_text(pattern);
    let full = if pattern.contains('/') { pattern } else { format!("**/{pattern}") };
    let matcher = match glob_matcher(&full, true) {
        Ok(matcher) => matcher,
        Err(e) => return Outcome::fail(e),
    };
    let base_len = clean(path).components().count();
    let mut hits = Vec::new();
    let mut note = None;
    for entry in walker(path) {
        match stop.halt() {
            Some(Halt::Cancelled) => return Outcome::fail(STOPPED),
            Some(Halt::OutOfTime) => {
                note = Some(out_of_time(hits.len(), "files"));
                break;
            }
            None => {}
        }
        let Ok(entry) = entry else { continue };
        if !entry.file_type().is_some_and(|t| t.is_file()) {
            continue;
        }
        let file = clean(entry.path());
        let from_base: PathBuf = file.components().skip(base_len).collect();
        if matcher.is_match(from_base.to_string_lossy().replace('\\', "/")) {
            if hits.len() == MAX_FIND_HITS {
                note = Some(format!("stopped at {MAX_FIND_HITS} files; narrow the pattern"));
                break;
            }
            hits.push(relative(root, &file));
        }
    }
    hits.sort();
    match (hits.is_empty(), note) {
        (true, None) => Outcome::ok("No files matched."),
        (true, Some(note)) => Outcome::fail(note),
        (false, None) => Outcome::ok(hits.join("\n")),
        (false, Some(note)) => Outcome::ok(format!("{}\n[{note}]", hits.join("\n"))),
    }
}

// ---------------------------------------------------------------------------------------------
// Running commands
// ---------------------------------------------------------------------------------------------

/// Shortens long output to its start and its end. `dropped` is how many bytes were already
/// left out of the middle while the output was collected.
fn clip(text: &str, dropped: u64) -> String {
    let count = text.chars().count();
    if count <= MAX_OUTPUT_CHARS {
        return if dropped == 0 {
            text.to_owned()
        } else {
            format!("{text}\n[... about {dropped} characters left out ...]")
        };
    }
    let head: String = text.chars().take(MAX_OUTPUT_CHARS * 3 / 8).collect();
    let tail: String = text.chars().skip(count - MAX_OUTPUT_CHARS * 5 / 8).collect();
    let left_out = (count - MAX_OUTPUT_CHARS) as u64 + dropped;
    let about = if dropped == 0 { "" } else { "about " };
    format!("{head}\n[... {about}{left_out} characters left out ...]\n{tail}")
}

/// What a command wrote to one of its streams: all of it while it is short, otherwise the
/// first and the last part, so that endless output cannot use up memory.
#[derive(Default)]
struct Capture {
    head: Vec<u8>,
    tail: VecDeque<u8>,
    total: u64,
}

impl Capture {
    fn push(&mut self, bytes: &[u8]) {
        self.total += bytes.len() as u64;
        let room = OUTPUT_HEAD_BYTES - self.head.len();
        let (first, rest) = bytes.split_at(room.min(bytes.len()));
        self.head.extend_from_slice(first);
        self.tail.extend(rest);
        if self.tail.len() > OUTPUT_TAIL_BYTES {
            self.tail.drain(..self.tail.len() - OUTPUT_TAIL_BYTES);
        }
    }

    fn dropped(&self) -> u64 {
        self.total - (self.head.len() + self.tail.len()) as u64
    }

    fn text(&self) -> String {
        let tail: Vec<u8> = self.tail.iter().copied().collect();
        if self.dropped() == 0 {
            return String::from_utf8_lossy(&[self.head.as_slice(), &tail].concat()).into_owned();
        }
        // The cut may have fallen inside a character on either side.
        let (head, tail) = (String::from_utf8_lossy(&self.head), String::from_utf8_lossy(&tail));
        format!("{}{}", head.trim_end_matches('\u{fffd}'), tail.trim_start_matches('\u{fffd}'))
    }
}

type Shared = Arc<Mutex<Capture>>;

fn locked(capture: &Shared) -> std::sync::MutexGuard<'_, Capture> {
    capture.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Copies a pipe into a shared buffer on its own thread, so that what has arrived can be used
/// even while a background process keeps the pipe open. Returns `None` if there is no pipe.
fn pump(
    pipe: Option<std::os::windows::io::OwnedHandle>,
    sink: &Shared,
    stop: &Arc<AtomicBool>,
) -> Option<std::thread::JoinHandle<()>> {
    let mut pipe = std::fs::File::from(pipe?);
    let (sink, stop) = (sink.clone(), stop.clone());
    std::thread::Builder::new()
        .name("command-output".into())
        .spawn(move || {
            let mut chunk = vec![0u8; 16 * 1024];
            while !stop.load(Ordering::Relaxed) {
                match pipe.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => locked(&sink).push(&chunk[..n]),
                }
            }
        })
        .ok()
}

async fn kill_tree(pid: u32) {
    let mut kill = tokio::process::Command::new("taskkill");
    kill.args(["/PID", &pid.to_string(), "/T", "/F"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .creation_flags(CREATE_NO_WINDOW);
    let _ = kill.status().await;
}

/// Written to the error stream by the script wrapper when the last statement succeeded but a
/// program run before it did not. Deliberately meaningless: PowerShell quotes the script in
/// some error messages, and the model should not read anything into it.
const EARLIER_FAILURE: &str = "#:x7q:#";

/// Splits off leading `using ...` statements and `#requires` lines (with any comment lines
/// among them), which PowerShell only accepts before every other statement.
fn split_directives(command: &str) -> (String, &str) {
    static USING: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)^using\s+(?:namespace|module|assembly)\s").expect("valid pattern"));
    let mut head = String::new();
    let mut rest = command;
    let mut found = false;
    loop {
        let here = rest.trim_start();
        let line = here.find('\n').map_or(here.len(), |at| at + 1);
        let take = if here.get(..9).is_some_and(|word| word.eq_ignore_ascii_case("#requires")) {
            found = true;
            line
        } else if here.starts_with('#') {
            line
        } else if USING.is_match(here) {
            found = true;
            here[..line].find(';').map_or(line, |at| at + 1)
        } else {
            break;
        };
        head.push_str(here[..take].trim_end());
        head.push('\n');
        rest = &here[take..];
    }
    if found { (head, rest) } else { (String::new(), command) }
}

/// Wraps a command for `powershell.exe -Command`.
///
/// The first line makes output UTF-8 and silences progress bars. It stands on its own line so
/// that error messages quote only the command.
///
/// The last line fixes the exit code. On its own, `-Command` exits with 1 whenever the last
/// statement failed and with 0 otherwise, so a program's real exit code (cargo's 101, say) is
/// lost, and a failed program followed by any successful statement reads as success. Here:
///
/// - if the last statement failed, the exit code is that of the last program run, or 1 when
///   that was zero or no program ran (a failing cmdlet, also one silenced with
///   `-ErrorAction SilentlyContinue`: PowerShell still counts it as failed);
/// - except that a program which exited with 0 has not failed just because it wrote to its
///   error stream under `2>&1`, which Windows PowerShell 5.1 reports as a failure
///   (`cargo build 2>&1` would otherwise fail every time);
/// - if the last statement succeeded but the last program run exited non-zero (`cargo test;
///   Write-Output done`, or `cargo test | Select-Object -Last 20`), the command still counts
///   as failed with that program's exit code, and a note says the last statement succeeded;
/// - `exit N` in the command and uncaught `throw` behave as PowerShell defines them (N and 1).
///
/// A cmdlet that fails before the last statement does not make the command fail; its error
/// message is in the output.
fn script_for(command: &str) -> String {
    const SETUP: &str =
        "[Console]::OutputEncoding = [System.Text.Encoding]::UTF8; $ProgressPreference = 'SilentlyContinue'";
    const FAILED: &str = "if ($LASTEXITCODE) { exit $LASTEXITCODE }; \
        if ($LASTEXITCODE -eq 0 -and $Error.Count -and \"$($Error[0].FullyQualifiedErrorId)\" -like 'NativeCommandError*') { exit 0 }; \
        exit 1";
    let (directives, rest) = split_directives(command);
    // The blank line keeps a command that ends with a line-continuation backtick from
    // swallowing the line after it.
    format!(
        "{directives}{SETUP}\n{rest}\n\nif (-not $?) {{ {FAILED} }}; if ($LASTEXITCODE) {{ [Console]::Error.WriteLine('{EARLIER_FAILURE}'); exit $LASTEXITCODE }}"
    )
}

async fn run_command(command: &str, cwd: &Path, timeout: Duration, cancel: &CancellationToken) -> Outcome {
    let script = script_for(command);
    let mut cmd = tokio::process::Command::new("powershell.exe");
    cmd.args(["-NoLogo", "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", &script])
        .current_dir(cwd)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .creation_flags(CREATE_NO_WINDOW);
    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(e) => return Outcome::fail(format!("could not start PowerShell: {e}")),
    };
    let pid = child.id();
    let (out, err) = (Shared::default(), Shared::default());
    let stop = Arc::new(AtomicBool::new(false));
    let readers = [
        pump(child.stdout.take().and_then(|pipe| pipe.into_owned_handle().ok()), &out, &stop),
        pump(child.stderr.take().and_then(|pipe| pipe.into_owned_handle().ok()), &err, &stop),
    ];

    enum End {
        Exited(Option<i32>),
        TimedOut,
        Cancelled,
    }
    let end = tokio::select! {
        status = child.wait() => End::Exited(status.ok().and_then(|s| s.code())),
        _ = tokio::time::sleep(timeout) => End::TimedOut,
        _ = cancel.cancelled() => End::Cancelled,
    };
    if !matches!(end, End::Exited(_)) {
        if let Some(pid) = pid {
            kill_tree(pid).await;
        }
        let _ = child.kill().await;
    }

    // Everything the command itself wrote is in the pipes by now and arrives within moments.
    // The pipes only stay open if a background process inherited them; do not wait for that
    // one to finish, only until nothing has arrived for a while.
    let arrived = || locked(&out).total + locked(&err).total;
    let started = Instant::now();
    let (mut seen, mut quiet_since) = (arrived(), Instant::now());
    let complete = loop {
        if readers.iter().all(|reader| reader.as_ref().is_none_or(|thread| thread.is_finished())) {
            break true;
        }
        let now = arrived();
        if now != seen {
            (seen, quiet_since) = (now, Instant::now());
        }
        if quiet_since.elapsed() >= PIPE_IDLE || started.elapsed() >= PIPE_GRACE {
            break false;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    stop.store(true, Ordering::Relaxed);
    let (out, err) = (std::mem::take(&mut *locked(&out)), std::mem::take(&mut *locked(&err)));

    let mut text = out.text().trim_end().to_owned();
    let err_text = err.text();
    let mut err_text = err_text.trim_end();
    let mut earlier_failure = false;
    if let Some(before) = err_text.strip_suffix(EARLIER_FAILURE) {
        earlier_failure = true;
        err_text = before.trim_end();
    }
    if !err_text.trim().is_empty() {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str("[stderr]\n");
        text.push_str(err_text);
    }
    let text = clip(&text, out.dropped() + err.dropped());

    let mut notes = Vec::new();
    if !complete {
        notes.push("[output may be incomplete: a background process kept the pipe open]".to_owned());
    }
    let ok = matches!(end, End::Exited(Some(0)));
    match end {
        End::Exited(Some(0)) => {}
        End::Exited(Some(code)) if earlier_failure => notes.push(format!(
            "[exit code {code}: a program in this command exited with {code}, although the last statement succeeded]"
        )),
        End::Exited(Some(code)) => notes.push(format!("[exit code {code}]")),
        End::Exited(None) => notes.push("[exit code unknown]".to_owned()),
        End::TimedOut => {
            notes.push(format!("[stopped after {} seconds without finishing]", timeout.as_secs()));
        }
        End::Cancelled => notes.push(format!("[{STOPPED}]")),
    }
    let mut parts = Vec::new();
    if !text.is_empty() {
        parts.push(text);
    } else if ok {
        parts.push("(no output; exit code 0)".to_owned());
    }
    parts.extend(notes);
    Outcome { ok, text: parts.join("\n"), diff: None }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder of its own under the temp folder, removed again when the test ends.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(tag: &str) -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let name = format!("rh-tools-{tag}-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
            let dir = std::env::temp_dir().join(name);
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }

        fn file(&self, name: &str, bytes: impl AsRef<[u8]>) -> PathBuf {
            let path = self.0.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, bytes).unwrap();
            path
        }

        /// Everything directly in the folder (or a folder below it), sorted.
        fn names(&self, sub: &str) -> Vec<String> {
            let mut names: Vec<String> = std::fs::read_dir(self.0.join(sub))
                .unwrap()
                .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            names.sort();
            names
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn no_stop() -> Stop {
        Stop::new(&CancellationToken::new())
    }

    /// Plans a call and applies it straight away, as full-access mode does.
    async fn call(cwd: &Path, name: &str, args: Value) -> Outcome {
        match plan(name, &args, cwd, 120) {
            Ok(planned) => apply(planned.action, cwd, &CancellationToken::new()).await,
            Err(e) => Outcome::fail(e),
        }
    }

    async fn run(command: &str, timeout_secs: u64, cancel: &CancellationToken) -> (Outcome, Duration) {
        let cwd = std::env::temp_dir();
        let planned = plan("run_command", &json!({ "command": command, "timeout_secs": timeout_secs }), &cwd, 120)
            .unwrap_or_else(|e| panic!("{command} was not planned: {e}"));
        let started = Instant::now();
        let outcome = apply(planned.action, &cwd, cancel).await;
        (outcome, started.elapsed())
    }

    fn utf16le(text: &str) -> Vec<u8> {
        encode(text, Encoding::Utf16Le)
    }

    // --- edits -------------------------------------------------------------------------------

    #[test]
    fn edit_needs_a_unique_match() {
        assert_eq!(apply_edit("a b a", "b", "c", false).unwrap(), "a c a");
        assert!(apply_edit("a b a", "a", "c", false).unwrap_err().contains("2 times"));
        assert_eq!(apply_edit("a b a", "a", "c", true).unwrap(), "c b c");
        assert!(apply_edit("abc", "x", "y", false).unwrap_err().contains("not found"));
        assert!(apply_edit("abc", "", "y", false).unwrap_err().contains("empty"));
        assert!(apply_edit("abc", "b", "b", false).unwrap_err().contains("the same"));
    }

    #[test]
    fn edit_counts_overlapping_matches() {
        assert_eq!(occurrences("aaa", "aa"), 2);
        assert_eq!(occurrences("ééé", "éé"), 2);
        assert_eq!(occurrences("abc", "d"), 0);
        assert!(apply_edit("aaa", "aa", "b", false).unwrap_err().contains("2 times"));
        assert_eq!(apply_edit("aaa", "aa", "b", true).unwrap(), "ba");
    }

    #[test]
    fn edit_tolerates_windows_line_endings() {
        let file = "fn a() {\r\n    1\r\n}\r\n";
        let edited = apply_edit(file, "fn a() {\n    1\n}", "fn a() {\n    2\n}", false).unwrap();
        assert_eq!(edited, "fn a() {\r\n    2\r\n}\r\n");
    }

    #[test]
    fn edit_keeps_the_files_line_endings() {
        // The old text matches as written, and the new text still gets Windows line endings.
        assert_eq!(
            apply_edit("a();\r\nb();\r\n", "a();", "a();\nx();", false).unwrap(),
            "a();\r\nx();\r\nb();\r\n"
        );
        assert_eq!(apply_edit("x\r\ny\r\nx\r\ny\r\n", "x\ny", "z\nw", true).unwrap(), "z\r\nw\r\nz\r\nw\r\n");
        // Windows line endings sent for a file that has none.
        assert_eq!(apply_edit("x\ny\n", "x\r\ny", "z\r\nw", false).unwrap(), "z\nw\n");
        assert_eq!(apply_edit("a\nb\n", "a", "a\r\nc", false).unwrap(), "a\nc\nb\n");
        // A file without line breaks has no style to keep.
        assert_eq!(apply_edit("ab", "b", "\r\nc", false).unwrap(), "a\r\nc");
        // An edit that only changes how a line ending is written changes nothing.
        assert!(apply_edit("a\r\nb\r\n", "a\r\nb", "a\nb", false).unwrap_err().contains("the same"));
    }

    // --- the command filter ------------------------------------------------------------------

    #[test]
    fn destructive_commands_are_caught() {
        for bad in [
            // Caught before the review.
            "format C: /q",
            "Remove-Item C:\\ -Recurse -Force",
            "rm -rf /",
            "del /s /q C:\\Windows",
            "Remove-Item -Recurse -Force $env:USERPROFILE",
            "rd /s /q ~",
            "diskpart",
            "shutdown /s /t 0",
            "reg delete HKLM\\Software /f",
            // Found by the review.
            "del /f /s /q C:\\*.*",
            "Remove-Item C:\\*.*",
            "Remove-Item C:\\*.* -Recurse",
            "Remove-Item C:\\Users\\123 -Recurse",
            "Remove-Item C:\\Users\\123 -Recurse -Force",
            "Remove-Item 'C:\\Users\\123\\' -Recurse -Force",
            "Remove-Item C:\\Users\\123\\Documents -Recurse",
            "Remove-Item C:\\Windows\\System32 -Recurse -Force",
            "Remove-Item $env:USERPROFILE\\Documents -Recurse -Force",
            "Remove-Item ${env:USERPROFILE} -Recurse -Force",
            "Remove-Item $env:SystemRoot -Recurse -Force",
            "Remove-Item \"$env:SystemDrive\\\" -Recurse -Force",
            "rd /s /q %USERPROFILE%",
            "rd /s /q %SystemDrive%\\",
            "Remove-Item ..\\..\\.. -Recurse -Force",
            "Get-ChildItem C:\\ | Remove-Item -Recurse -Force",
            "gci ~ -Recurse | ri -Force",
            "Remove-Item -Path:C:\\ -Recurse",
            "Remove-Item -Path C:\\ -Recurse -Force",
            "Remove-Item -LiteralPath 'C:\\' -Recurse -Force",
            "Remove-Item -Recurse -Force (Resolve-Path ~)",
            "Remove-Item -Recurse -Force C:\\Users",
            "rm -r -fo C:/",
            "cmd /c rd /s /q C:\\",
            "cmd /c \"rd /s /q C:\\\"",
            "cd src; rm -rf /",
            "powershell -Command \"Remove-Item C:\\ -Recurse\"",
            "[IO.Directory]::Delete('C:\\Users\\123',$true)",
            "[IO.Directory]::Delete('C:\\Users\\123', $true)",
            "[System.IO.Directory]::Delete(\"C:\\\", $true)",
            "robocopy C:\\empty C:\\Users\\123 /MIR",
            "reg delete \"HKLM\\Software\\Foo\" /f",
            "Remove-Item HKLM:\\SOFTWARE\\Microsoft -Recurse",
            "shutdown /f /s /t 0",
            "shutdown /t 0 /r",
            "dd if=/dev/zero of=/dev/sda",
            "powershell -EncodedCommand UgBlAG0AbwB2AGUA",
            "pwsh -enc AAA",
            "Stop-Computer -Force",
            "Format-Volume -DriveLetter D",
            "cipher /w:C:\\",
            // Further gaps closed while fixing the above.
            "Remove-Item `\n C:\\ -Recurse",
            "Rem`ove-Item C:\\ -Recurse",
            "Remove-Item \\\\?\\C:\\ -Recurse -Force",
            "Remove-Item $env:APPDATA -Recurse",
            "Remove-Item $env:LOCALAPPDATA\\* -Recurse",
            "Remove-Item ~\\.ssh -Recurse",
            "rm -rf ~/*",
            "rm -rf ..",
            "if ($true) { Remove-Item C:\\ -Recurse }",
            "iex \"Remove-Item C:\\ -Recurse\"",
            "cmd.exe /d /c rd /s /q D:\\",
            "gci C:\\ -Recurse | Where-Object Name -like x* | Remove-Item",
            "gci C:\\Users\\123 | % { Remove-Item $_.FullName -Recurse }",
            "reg delete HKCU\\Software /f",
            "Remove-Item HKCU:\\Software -Recurse",
            "C:\\Windows\\System32\\shutdown.exe -r -t 0",
            "shutdown /l",
            "powershell /e AAAA",
        ] {
            assert!(destructive_reason(bad).is_some(), "should block: {bad}");
        }
        for fine in [
            // Allowed before the review.
            "cargo test",
            "Remove-Item target -Recurse -Force",
            "rm -rf node_modules",
            "git status",
            "del build\\out.txt",
            "Get-ChildItem C:\\Users",
            "echo format string",
            // Wrongly blocked before the review.
            "dotnet format C:\\proj\\app.sln",
            "dotnet format C:\\Projects\\app\\app.sln",
            "Write-Host 'run: rd /s /q C:\\ to wipe'",
            "git commit -m \"del old files in /\"",
            "findstr /s \"rd\" C:\\",
            // Must stay allowed.
            "Remove-Item ..\\build -Recurse",
            "Remove-Item ..\\other-build -Recurse",
            "Remove-Item ..\\..\\old\\target -Recurse -Force",
            "clang-format -i C:\\src\\a.cpp",
            "git rm -r --cached .",
            "Remove-Item C:\\Projects\\RustHarness\\target -Recurse -Force",
            "rm -rf /tmp/foo",
            "Get-Process | Stop-Process -Name foo",
            "npx prettier --write .",
            "del /s /q *.tmp",
            "Remove-Item C:\\Users\\123\\AppData\\Local\\Temp\\x -Recurse",
            "Remove-Item C:\\Users\\123\\proj\\target -Recurse",
            "Remove-Item $env:TEMP\\foo -Recurse",
            "Remove-Item $env:USERPROFILE\\proj\\target -Recurse",
            "shutdown /a",
            "cargo run -- --output C:",
            "robocopy src dst /E",
            "robocopy src backup /MIR",
            "powershell -ExecutionPolicy Bypass -File x.ps1",
            "Get-ChildItem C:\\ | Select-Object Name",
            "Get-ChildItem C:\\Projects\\x\\target | Remove-Item -Recurse",
            "ls / | grep x",
            "reg delete HKCU\\Software\\MyTestApp /f",
            "Remove-ItemProperty HKCU:\\Software\\MyTestApp -Name x",
            "cargo build 2>&1 | Select-String error",
            "[IO.Directory]::Delete(\"$PWD\\tmp\", $true)",
            "git commit -s -m \"handle shutdown\" -s",
            "Write-Output before; cmd /c \"start /b ping -n 15 127.0.0.1 >nul\"; Write-Output after",
        ] {
            assert_eq!(destructive_reason(fine), None, "should allow: {fine}");
        }
        assert_eq!(destructive_reason("cipher /w:C:\\"), Some("it overwrites the free space of a drive"));
        assert_eq!(destructive_reason("bcdedit /set x y"), Some("it changes boot or recovery data"));
    }

    // --- arguments and paths -----------------------------------------------------------------

    #[test]
    fn numbers_may_be_written_as_floats_or_text() {
        let args = json!({ "a": 10, "b": 10.0, "c": "10", "d": " 10.0 ", "e": 10.5, "f": -3, "g": true, "h": 1e3 });
        assert_eq!(number_arg(&args, "a"), Some(10));
        assert_eq!(number_arg(&args, "b"), Some(10));
        assert_eq!(number_arg(&args, "c"), Some(10));
        assert_eq!(number_arg(&args, "d"), Some(10));
        assert_eq!(number_arg(&args, "e"), None);
        assert_eq!(number_arg(&args, "f"), None);
        assert_eq!(number_arg(&args, "g"), None);
        assert_eq!(number_arg(&args, "h"), Some(1000));
        assert_eq!(number_arg(&args, "missing"), None);
    }

    #[test]
    fn workspace_boundary() {
        let cwd = Path::new(r"C:\work\proj");
        let at = |raw: &str| resolve(cwd, raw).unwrap();
        assert!(inside(cwd, &at("src/main.rs")));
        assert!(inside(cwd, &at(r"C:\WORK\proj\a.txt")));
        assert!(inside(cwd, &at(".")));
        assert!(!inside(cwd, &at(r"..\other\a.txt")));
        assert!(!inside(cwd, &at(r"C:\work\proj2\a.txt")));
        assert!(!inside(cwd, &at(r"src\..\..\..\Windows\win.ini")));
        assert_eq!(shown(cwd, &at(r"src\main.rs")), "src/main.rs");
        assert_eq!(shown(cwd, &at(".")), ".");
        assert_eq!(shown(cwd, &at(r"..\x")), r"C:\work\x");
    }

    #[test]
    fn paths_are_resolved_the_way_windows_reads_them() {
        let cwd = Path::new(r"C:\work\proj");
        let at = |raw: &str| resolve(cwd, raw).unwrap();
        // A path from the root of the workspace's drive.
        assert_eq!(at(r"\Windows\x"), Path::new(r"C:\Windows\x"));
        assert_eq!(at("/Windows/x"), Path::new(r"C:\Windows\x"));
        // `..` cannot climb above the drive.
        assert_eq!(at(r"..\..\..\..\x"), Path::new(r"C:\x"));
        // The long-path prefix is only another spelling.
        assert_eq!(at(r"\\?\C:\work\proj\a.txt"), Path::new(r"C:\work\proj\a.txt"));
        assert!(inside(cwd, &at(r"\\?\C:\work\proj\a.txt")));
        assert!(!inside(cwd, &at(r"\\?\C:\work\proj\..\..\Windows")));
        assert!(inside(Path::new(r"\\?\C:\work\proj"), &at("a.txt")));
        assert_eq!(at(r"\\?\UNC\server\share\x"), Path::new(r"\\server\share\x"));
        // Drive-relative paths depend on a hidden per-drive folder, not on the workspace.
        for raw in ["C:foo", r"C:..\x", "D:", r"\\?\C:"] {
            assert!(resolve(cwd, raw).unwrap_err().contains("drive-relative"), "{raw}");
        }
        // Pipes and other devices are not files.
        for raw in [r"\\.\pipe\x", r"\\?\pipe\x", r"\\?\GLOBALROOT\Device\x", "//./pipe/x", r"\\.\PhysicalDrive0"] {
            assert!(resolve(cwd, raw).unwrap_err().contains("device path"), "{raw}");
        }
        // Windows drops trailing dots and spaces, so such a name is not the name it opens.
        for raw in [r"src\x.", r"src\.. \x", r"src\...\x", r"src \a.txt", r"C:\work\proj.\a.txt"] {
            assert!(resolve(cwd, raw).unwrap_err().contains("ends with a dot or a space"), "{raw:?}");
        }
        // Such a part that `..` removes again is harmless, and Windows reads it the same way.
        assert_eq!(at(r"C:\work\proj.\..\x"), Path::new(r"C:\work\x"));
        // Spaces around the whole argument are the model's, not part of the name.
        assert_eq!(at("  a.txt \n"), Path::new(r"C:\work\proj\a.txt"));
    }

    #[test]
    fn clean_keeps_parents_it_cannot_resolve() {
        assert_eq!(clean(Path::new(r"..\..\x")), Path::new(r"..\..\x"));
        assert_eq!(clean(Path::new(r"a\..\..\b")), Path::new(r"..\b"));
        assert_eq!(clean(Path::new(r"a\.\b\..\c")), Path::new(r"a\c"));
        assert_eq!(clean(Path::new(r"C:\..\..\x")), Path::new(r"C:\x"));
        assert_eq!(clean(Path::new(r"C:\a\b\..\..\..\x")), Path::new(r"C:\x"));
    }

    #[test]
    fn the_workspace_must_be_an_absolute_path() {
        for cwd in ["proj", r"..\proj", "", "C:proj"] {
            let error = plan("read_file", &json!({ "path": "a.txt" }), Path::new(cwd), 120).err().unwrap();
            assert!(error.contains("not an absolute path"), "{cwd:?}: {error}");
        }
        assert!(plan("update_plan", &json!({ "entries": [] }), Path::new("proj"), 120).is_ok());
    }

    // --- reading -----------------------------------------------------------------------------

    #[test]
    fn a_very_long_line_is_returned_in_part() {
        let dir = Scratch::new("longline");
        let one = dir.file("one.txt", "x".repeat(200_000));
        let outcome = read_file(&one, 1, 2000);
        assert!(outcome.ok, "{}", outcome.text);
        assert!(outcome.text.starts_with(&"x".repeat(MAX_LINE_BYTES)));
        assert!(!outcome.text.starts_with(&"x".repeat(MAX_LINE_BYTES + 1)));
        assert!(outcome.text.contains("[line cut here: 180000 more bytes]"), "{}", &outcome.text[MAX_LINE_BYTES..]);
        assert!(outcome.text.contains("1 long line(s) cut"));
        assert!(!outcome.text.contains("lines 1-0"));

        // The cut falls between characters, and the lines around a long one still come back.
        let mixed = dir.file("mixed.txt", format!("first\n{}\nlast\n", "é".repeat(MAX_LINE_BYTES)));
        let outcome = read_file(&mixed, 1, 2000);
        assert!(outcome.ok);
        assert!(outcome.text.starts_with("first\né"));
        assert!(outcome.text.contains("\nlast\n"));
        assert!(!outcome.text.contains('\u{fffd}'));
        assert!(outcome.text.contains(&format!("[line cut here: {MAX_LINE_BYTES} more bytes]")));

        // Many long lines: the read stops at its size limit and says where.
        let many = dir.file("many.txt", format!("{}\n", "y".repeat(30_000)).repeat(20));
        let outcome = read_file(&many, 3, 2000);
        assert!(outcome.ok);
        assert!(outcome.text.len() < MAX_READ_BYTES + 1000);
        assert!(outcome.text.contains("[lines 3-7 of 20; use offset and limit to read more]"), "{}", {
            &outcome.text[outcome.text.len() - 200..]
        });
    }

    #[test]
    fn read_file_pages_through_lines() {
        let dir = Scratch::new("lines");
        let file = dir.file("three.txt", "1\n2\n3\n");
        assert_eq!(read_file(&file, 1, 2000).text, "1\n2\n3\n");
        assert_eq!(read_file(&file, 2, 1).text, "2\n\n[lines 2-2 of 3; use offset and limit to read more]");
        assert_eq!(read_file(&file, 3, 5).text, "3\n\n[lines 3-3 of 3; use offset and limit to read more]");
        let beyond = read_file(&file, 4, 5);
        assert!(!beyond.ok && beyond.text.contains("only 3 lines"));
        assert_eq!(read_file(&dir.file("empty.txt", ""), 1, 10).text, "(the file is empty)");
    }

    #[test]
    fn utf16_and_marked_utf8_files_are_read_as_text() {
        let dir = Scratch::new("utf16");
        // What `cargo build > log.txt` leaves behind in Windows PowerShell.
        let le = dir.file("le.txt", utf16le("héllo ✓\r\nworld\r\n"));
        assert_eq!(read_file(&le, 1, 10).text, "héllo ✓\nworld\n");
        let be = dir.file("be.txt", encode("big ✓\n", Encoding::Utf16Be));
        assert_eq!(read_file(&be, 1, 10).text, "big ✓\n");
        let marked = dir.file("bom.txt", b"\xEF\xBB\xBFmarked\n");
        assert_eq!(read_file(&marked, 1, 10).text, "marked\n");
        // Text in another encoding is still shown, with the bad bytes replaced.
        let latin = dir.file("latin1.txt", b"caf\xE9\n");
        assert_eq!(read_file(&latin, 1, 10).text, "caf\u{fffd}\n");
        let binary = dir.file("data.bin", b"MZ\x00\x01\x02");
        let outcome = read_file(&binary, 1, 10);
        assert!(!outcome.ok && outcome.text.contains("binary"), "{}", outcome.text);
    }

    #[test]
    fn huge_files_folders_and_devices_are_refused_before_reading() {
        let dir = Scratch::new("huge");
        let big = dir.path().join("big.gguf");
        std::fs::File::create(&big).unwrap().set_len(MAX_FILE_BYTES + 1).unwrap();
        let outcome = read_file(&big, 1, 10);
        assert!(!outcome.ok);
        assert!(outcome.text.contains("is 10.0 MB") && outcome.text.contains("up to 10 MB"), "{}", outcome.text);
        let error = plan("edit_file", &json!({ "path": "big.gguf", "old_text": "a", "new_text": "b" }), dir.path(), 120)
            .err()
            .unwrap();
        assert!(error.contains("up to 10 MB"), "{error}");

        let outcome = read_file(dir.path(), 1, 10);
        assert!(!outcome.ok && outcome.text.contains("is a folder"), "{}", outcome.text);

        // The NUL device, however this version of Windows reads the name: no hang, no content.
        let started = Instant::now();
        assert!(!read_file(&dir.path().join("NUL"), 1, 10).ok);
        assert!(!read_file(Path::new("NUL"), 1, 10).ok);
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(!is_disk_file(&std::fs::File::open("NUL").unwrap()));
        assert!(is_disk_file(&std::fs::File::open(&big).unwrap()));
        assert_eq!(human(999), "999 bytes");
        assert_eq!(human(18 * 1024 * 1024 * 1024 + 300_000_000), "18.3 GB");
    }

    // --- changing files ----------------------------------------------------------------------

    #[tokio::test]
    async fn edit_refuses_text_it_cannot_write_back() {
        let dir = Scratch::new("lossy");
        let latin = dir.file("latin1.txt", b"caf\xE9 one\n");
        let outcome = call(dir.path(), "edit_file", json!({ "path": "latin1.txt", "old_text": "one", "new_text": "two" })).await;
        assert!(!outcome.ok);
        assert!(outcome.text.contains("not valid UTF-8 text; editing it would corrupt it"), "{}", outcome.text);
        assert_eq!(std::fs::read(&latin).unwrap(), b"caf\xE9 one\n");

        // An odd number of bytes cannot be UTF-16.
        let mut broken = utf16le("one\n");
        broken.push(0x41);
        let odd = dir.file("odd.txt", &broken);
        let outcome = call(dir.path(), "edit_file", json!({ "path": "odd.txt", "old_text": "one", "new_text": "two" })).await;
        assert!(!outcome.ok && outcome.text.contains("not valid UTF-16"), "{}", outcome.text);
        assert_eq!(std::fs::read(&odd).unwrap(), broken);

    }

    #[tokio::test]
    async fn write_refuses_to_replace_what_is_not_text() {
        let (inner, outer) = (Scratch::new("nottext"), Scratch::new("nottext-outer"));
        let ws = inner.path();
        let mut odd = utf16le("one\n");
        odd.push(0x41);
        let cases: [(&str, &[u8]); 3] =
            [("latin1.txt", b"caf\xE9 one\n"), ("data.bin", b"\x00\x01\x02\xFF"), ("odd.txt", &odd)];
        for (name, bytes) in cases {
            // In the workspace: refused while planning, so there is nothing to approve.
            let file = inner.file(name, bytes);
            let error = plan("write_file", &json!({ "path": name, "content": "plain text now\n" }), ws, 120).err().unwrap();
            assert!(error.contains("is not a text file") && error.contains("not overwritten"), "{name}: {error}");
            assert_eq!(std::fs::read(&file).unwrap(), bytes, "{name}");

            // Outside it: nothing about the file before approval, the same refusal after it.
            let file = outer.file(name, bytes);
            let args = json!({ "path": file.to_string_lossy(), "content": "plain text now\n" });
            let planned = plan("write_file", &args, ws, 120).unwrap();
            assert!(planned.outside_workspace && planned.needs_permission && planned.diff.is_none());
            let outcome = apply(planned.action, ws, &CancellationToken::new()).await;
            assert!(!outcome.ok && outcome.text.contains("is not a text file"), "{name}: {}", outcome.text);
            assert_eq!(std::fs::read(&file).unwrap(), bytes, "{name}");
        }

        // Text is replaced as before, whatever its encoding, and new files are created.
        let wide = inner.file("wide.txt", utf16le("old\r\n"));
        assert!(call(ws, "write_file", json!({ "path": "wide.txt", "content": "new ✓\n" })).await.ok);
        assert_eq!(std::fs::read(&wide).unwrap(), utf16le("new ✓\r\n"));
        assert!(call(ws, "write_file", json!({ "path": "fresh.txt", "content": "x\n" })).await.ok);
        assert_eq!(std::fs::read(ws.join("fresh.txt")).unwrap(), b"x\n");
    }

    #[tokio::test]
    async fn edits_and_writes_keep_line_endings_and_encoding() {
        let dir = Scratch::new("endings");
        let ws = dir.path();

        // Windows line endings and a UTF-8 byte order mark survive an edit...
        let marked = dir.file("marked.cs", b"\xEF\xBB\xBFa();\r\nb();\r\n");
        let outcome = call(ws, "edit_file", json!({ "path": "marked.cs", "old_text": "a();", "new_text": "a();\nx();" })).await;
        assert!(outcome.ok, "{}", outcome.text);
        assert_eq!(std::fs::read(&marked).unwrap(), b"\xEF\xBB\xBFa();\r\nx();\r\nb();\r\n");

        // ...and a whole-file write, and the approval prompt shows what will really be written.
        let planned = plan("write_file", &json!({ "path": "marked.cs", "content": "one\ntwo\n" }), ws, 120).unwrap();
        let diff = planned.diff.clone().unwrap();
        assert_eq!(diff.old.as_deref(), Some("a();\r\nx();\r\nb();\r\n"));
        assert_eq!(diff.new, "one\r\ntwo\r\n");
        let outcome = apply(planned.action, ws, &CancellationToken::new()).await;
        assert_eq!(outcome.text, "Replaced marked.cs (2 lines).");
        assert_eq!(std::fs::read(&marked).unwrap(), b"\xEF\xBB\xBFone\r\ntwo\r\n");

        // Plain line endings stay plain, and a new file is written as given.
        let plain = dir.file("plain.rs", "a\nb\n");
        assert!(call(ws, "write_file", json!({ "path": "plain.rs", "content": "c\nd\n" })).await.ok);
        assert_eq!(std::fs::read(&plain).unwrap(), b"c\nd\n");
        let outcome = call(ws, "write_file", json!({ "path": "new.bat", "content": "@echo off\r\n" })).await;
        assert_eq!(outcome.text, "Created new.bat (1 lines).");
        assert_eq!(std::fs::read(ws.join("new.bat")).unwrap(), b"@echo off\r\n");

        // A UTF-16 file is edited as text and written back as UTF-16.
        let wide = dir.file("wide.txt", utf16le("alpha ✓\r\nbeta\r\n"));
        let outcome = call(ws, "edit_file", json!({ "path": "wide.txt", "old_text": "beta", "new_text": "gamma\ndelta" })).await;
        assert!(outcome.ok, "{}", outcome.text);
        assert_eq!(std::fs::read(&wide).unwrap(), utf16le("alpha ✓\r\ngamma\r\ndelta\r\n"));
        assert_eq!(read_file(&wide, 1, 10).text, "alpha ✓\ngamma\ndelta\n");
    }

    #[tokio::test]
    async fn writes_replace_the_file_in_one_step() {
        let dir = Scratch::new("atomic");
        let ws = dir.path();

        // A new file in folders that do not exist yet.
        let outcome = call(ws, "write_file", json!({ "path": "deep/er/new.txt", "content": "hello\n" })).await;
        assert!(outcome.ok, "{}", outcome.text);
        assert_eq!(std::fs::read(ws.join("deep/er/new.txt")).unwrap(), b"hello\n");
        assert_eq!(dir.names("deep/er"), ["new.txt"]);

        // Replacing a file leaves nothing else behind.
        dir.file("a.txt", "one\n");
        assert!(call(ws, "edit_file", json!({ "path": "a.txt", "old_text": "one", "new_text": "two" })).await.ok);
        assert!(call(ws, "write_file", json!({ "path": "a.txt", "content": "three\n" })).await.ok);
        assert_eq!(std::fs::read(ws.join("a.txt")).unwrap(), b"three\n");
        assert_eq!(dir.names(""), ["a.txt", "deep"]);

        // A file that may not be written is left alone, and so is the folder.
        let locked = dir.file("locked.txt", "keep\n");
        let mut permissions = std::fs::metadata(&locked).unwrap().permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&locked, permissions.clone()).unwrap();
        let outcome = call(ws, "write_file", json!({ "path": "locked.txt", "content": "gone\n" })).await;
        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(false);
        std::fs::set_permissions(&locked, permissions).unwrap();
        assert!(!outcome.ok && outcome.text.contains("read-only"), "{}", outcome.text);
        assert_eq!(std::fs::read(&locked).unwrap(), b"keep\n");
        assert_eq!(dir.names(""), ["a.txt", "deep", "locked.txt"]);

        // Writing where a folder is.
        assert!(write_atomic(&ws.join("deep"), b"x").unwrap_err().contains("is a folder"));
        assert_eq!(dir.names(""), ["a.txt", "deep", "locked.txt"]);
    }

    #[tokio::test]
    async fn nothing_is_written_when_the_file_changed_meanwhile() {
        let dir = Scratch::new("stale");
        let ws = dir.path();
        let cancel = CancellationToken::new();

        let file = dir.file("a.txt", "one\n");
        let planned = plan("edit_file", &json!({ "path": "a.txt", "old_text": "one", "new_text": "two" }), ws, 120).unwrap();
        std::fs::write(&file, "one\nmore\n").unwrap();
        let outcome = apply(planned.action, ws, &cancel).await;
        assert!(!outcome.ok && outcome.text.contains("changed since it was read"), "{}", outcome.text);
        assert_eq!(std::fs::read(&file).unwrap(), b"one\nmore\n");

        // A file that appeared where a new one was to be created.
        let planned = plan("write_file", &json!({ "path": "b.txt", "content": "mine\n" }), ws, 120).unwrap();
        let other = dir.file("b.txt", "theirs\n");
        let outcome = apply(planned.action, ws, &cancel).await;
        assert!(!outcome.ok && outcome.text.contains("changed since it was read"), "{}", outcome.text);
        assert_eq!(std::fs::read(&other).unwrap(), b"theirs\n");

        // A file that was deleted.
        let planned = plan("write_file", &json!({ "path": "a.txt", "content": "new\n" }), ws, 120).unwrap();
        std::fs::remove_file(&file).unwrap();
        assert!(!apply(planned.action, ws, &cancel).await.ok);
        assert!(!file.exists());
    }

    // --- the workspace boundary --------------------------------------------------------------

    #[tokio::test]
    async fn edits_outside_the_workspace_reveal_nothing_before_approval() {
        let (inner, outer) = (Scratch::new("ws"), Scratch::new("outer"));
        let ws = inner.path();
        let cancel = CancellationToken::new();
        let secret = outer.file("secret.txt", "token=1\ntoken=2\n");
        let secret_arg = secret.to_string_lossy().into_owned();
        inner.file("mine.txt", "token=1\ntoken=2\n");

        // Inside the workspace a bad edit is refused at once, with the reason.
        for (args, reason) in [
            (json!({ "path": "mine.txt", "old_text": "nope", "new_text": "x" }), "not found"),
            (json!({ "path": "mine.txt", "old_text": "token", "new_text": "x" }), "2 times"),
            (json!({ "path": "gone.txt", "old_text": "a", "new_text": "x" }), "could not read"),
        ] {
            let error = plan("edit_file", &args, ws, 120).err().unwrap();
            assert!(error.contains(reason), "{error}");
        }

        // Outside it, every such edit plans alike: no diff, nothing about the file. The reason
        // only comes out when the edit is applied, which is after approval.
        for (old_text, path, reason) in [
            ("nope", secret_arg.clone(), "not found"),
            ("token", secret_arg.clone(), "2 times"),
            ("a", outer.path().join("gone.txt").to_string_lossy().into_owned(), "could not read"),
        ] {
            let args = json!({ "path": path, "old_text": old_text, "new_text": "x" });
            let planned = plan("edit_file", &args, ws, 120).unwrap();
            assert!(planned.outside_workspace && planned.needs_permission && planned.diff.is_none());
            assert_eq!(planned.title, format!("Edit {path}"));
            assert!(matches!(planned.action, Action::Edit { .. }));
            let outcome = apply(planned.action, ws, &cancel).await;
            assert!(!outcome.ok && outcome.text.contains(reason), "{}", outcome.text);
        }
        assert_eq!(std::fs::read(&secret).unwrap(), b"token=1\ntoken=2\n");
        // Mistakes in the arguments alone say nothing about the file and need no prompt.
        let args = json!({ "path": secret_arg, "old_text": "", "new_text": "x" });
        assert!(plan("edit_file", &args, ws, 120).is_err());

        // An edit that works is planned with its diff, to show in the prompt.
        let args = json!({ "path": secret_arg, "old_text": "token=2", "new_text": "token=3" });
        let planned = plan("edit_file", &args, ws, 120).unwrap();
        assert!(planned.outside_workspace && planned.needs_permission);
        assert_eq!(planned.diff.as_ref().unwrap().new, "token=1\ntoken=3\n");
        let outcome = apply(planned.action, ws, &cancel).await;
        assert!(outcome.ok && outcome.diff.is_none(), "{}", outcome.text);
        assert_eq!(std::fs::read(&secret).unwrap(), b"token=1\ntoken=3\n");

        // An edit that could not be planned but can be applied reports its diff afterwards.
        let late = outer.path().join("late.txt");
        let args = json!({ "path": late.to_string_lossy(), "old_text": "a", "new_text": "b" });
        let planned = plan("edit_file", &args, ws, 120).unwrap();
        std::fs::write(&late, "a\n").unwrap();
        let outcome = apply(planned.action, ws, &cancel).await;
        assert!(outcome.ok, "{}", outcome.text);
        let diff = outcome.diff.unwrap();
        assert_eq!((diff.old.as_deref(), diff.new.as_str()), (Some("a\n"), "b\n"));
        assert_eq!(std::fs::read(&late).unwrap(), b"b\n");

        // Whole-file writes: the same, with a folder in the way as the hidden reason.
        let args = json!({ "path": outer.path().to_string_lossy(), "content": "x" });
        let planned = plan("write_file", &args, ws, 120).unwrap();
        assert!(planned.outside_workspace && planned.diff.is_none());
        assert!(matches!(planned.action, Action::Overwrite { .. }));
        let outcome = apply(planned.action, ws, &cancel).await;
        assert!(!outcome.ok && outcome.text.contains("is a folder"), "{}", outcome.text);
        assert!(plan("write_file", &json!({ "path": ".", "content": "x" }), ws, 120).err().unwrap().contains("is a folder"));

        let fresh = outer.path().join("fresh.txt");
        let planned = plan("write_file", &json!({ "path": fresh.to_string_lossy(), "content": "new\n" }), ws, 120).unwrap();
        assert!(planned.outside_workspace && planned.diff.as_ref().unwrap().old.is_none());
        assert!(apply(planned.action, ws, &cancel).await.ok);
        assert_eq!(std::fs::read(&fresh).unwrap(), b"new\n");
    }

    #[test]
    fn every_tool_says_whether_its_path_is_outside_the_workspace() {
        let (inner, outer) = (Scratch::new("ws"), Scratch::new("outer"));
        let ws = inner.path();
        inner.file("a.txt", "a\n");
        outer.file("a.txt", "a\n");
        let there = outer.path().to_string_lossy().into_owned();
        let file_there = outer.path().join("a.txt").to_string_lossy().into_owned();
        let flags = |name: &str, args: Value| {
            let planned = plan(name, &args, ws, 120).unwrap_or_else(|e| panic!("{name}: {e}"));
            (planned.outside_workspace, planned.needs_permission)
        };
        assert_eq!(flags("read_file", json!({ "path": "a.txt" })), (false, false));
        assert_eq!(flags("read_file", json!({ "path": file_there })), (true, true));
        assert_eq!(flags("read_file", json!({ "path": "../x.txt" })), (true, true));
        assert_eq!(flags("list_dir", json!({})), (false, false));
        assert_eq!(flags("list_dir", json!({ "path": there })), (true, true));
        assert_eq!(flags("search_text", json!({ "pattern": "a" })), (false, false));
        assert_eq!(flags("search_text", json!({ "pattern": "a", "path": there })), (true, true));
        assert_eq!(flags("find_files", json!({ "pattern": "*" })), (false, false));
        assert_eq!(flags("find_files", json!({ "pattern": "*", "path": there })), (true, true));
        assert_eq!(flags("edit_file", json!({ "path": "a.txt", "old_text": "a", "new_text": "b" })), (false, true));
        assert_eq!(flags("edit_file", json!({ "path": file_there, "old_text": "a", "new_text": "b" })), (true, true));
        assert_eq!(flags("write_file", json!({ "path": "new.txt", "content": "x" })), (false, true));
        assert_eq!(flags("write_file", json!({ "path": file_there, "content": "x" })), (true, true));
        assert_eq!(flags("run_command", json!({ "command": "git status" })), (false, true));
        assert_eq!(flags("update_plan", json!({ "entries": [] })), (false, false));
        // Another spelling of a path in the workspace is still in the workspace.
        let spelled = format!(r"\\?\{}\a.txt", ws.display());
        assert_eq!(flags("read_file", json!({ "path": spelled })), (false, false));
        assert!(inside(ws, Path::new(&spelled)));
    }

    #[tokio::test]
    async fn a_junction_out_of_the_workspace_counts_as_outside() {
        let (inner, outer) = (Scratch::new("ws"), Scratch::new("outer"));
        let ws = inner.path();
        outer.file("secret.txt", "needle in the secret\n");
        inner.file("plain.txt", "needle in the open\n");
        let link = ws.join("link");
        let made = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(&link)
            .arg(outer.path())
            .output()
            .is_ok_and(|output| output.status.success());
        if !made || !link.join("secret.txt").exists() {
            eprintln!("skipped: could not create a junction here");
            return;
        }

        assert!(inside(ws, &ws.join("plain.txt")));
        assert!(!inside(ws, &link));
        assert!(!inside(ws, &link.join("secret.txt")));
        assert!(!inside(ws, &link.join("not-there-yet.txt")));
        assert!(!inside(ws, &link.join("sub").join("deeper.txt")));
        // The other way round: a path through the junction into the folder it names is inside.
        assert!(inside(outer.path(), &link.join("secret.txt")));

        let planned = plan("read_file", &json!({ "path": "link/secret.txt" }), ws, 120).unwrap();
        assert!(planned.outside_workspace && planned.needs_permission);
        assert!(planned.title.starts_with("Read link/secret.txt (links to "), "{}", planned.title);
        let planned = plan("list_dir", &json!({ "path": "link" }), ws, 120).unwrap();
        assert!(planned.outside_workspace && planned.needs_permission);
        let planned = plan("write_file", &json!({ "path": "link/new.txt", "content": "x" }), ws, 120).unwrap();
        assert!(planned.outside_workspace);
        // A bad edit through the junction gives nothing away either.
        let args = json!({ "path": "link/secret.txt", "old_text": "nope", "new_text": "x" });
        let planned = plan("edit_file", &args, ws, 120).unwrap();
        assert!(planned.outside_workspace && planned.diff.is_none());

        // A search of the workspace does not wander through the junction.
        let outcome = call(ws, "search_text", json!({ "pattern": "needle" })).await;
        assert_eq!(outcome.text, "plain.txt:1: needle in the open");
        let outcome = call(ws, "find_files", json!({ "pattern": "*.txt" })).await;
        assert_eq!(outcome.text, "plain.txt");

        // Remove the junction itself, so that cleaning up cannot reach through it.
        std::fs::remove_dir(&link).unwrap();
        assert!(outer.path().join("secret.txt").exists());
    }

    // --- searching ---------------------------------------------------------------------------

    #[tokio::test]
    async fn globs_ignore_case_like_windows_does() {
        let dir = Scratch::new("globs");
        let ws = dir.path();
        dir.file("README.md", "hi there\n");
        dir.file("src/Main.RS", "fn main() {}\n");
        for pattern in ["readme.md", "*.MD", "./README.md", ".\\README.md", "ReadMe.*"] {
            let outcome = call(ws, "find_files", json!({ "pattern": pattern })).await;
            assert_eq!(outcome.text, "README.md", "{pattern}");
        }
        assert_eq!(call(ws, "find_files", json!({ "pattern": "SRC/*.rs" })).await.text, "src/Main.RS");
        assert_eq!(call(ws, "find_files", json!({ "pattern": "src\\**\\main.rs" })).await.text, "src/Main.RS");
        assert_eq!(call(ws, "find_files", json!({ "pattern": "*.rs", "path": "src" })).await.text, "src/Main.RS");
        assert_eq!(call(ws, "find_files", json!({ "pattern": "*.toml" })).await.text, "No files matched.");

        for glob in ["*.MD", "readme.*", "./*.md"] {
            let outcome = call(ws, "search_text", json!({ "pattern": "hi", "glob": glob })).await;
            assert_eq!(outcome.text, "README.md:1: hi there", "{glob}");
        }
        let outcome = call(ws, "search_text", json!({ "pattern": "fn", "glob": "src/*.rs" })).await;
        assert_eq!(outcome.text, "src/Main.RS:1: fn main() {}");
        let outcome = call(ws, "search_text", json!({ "pattern": "HI", "case_sensitive": true })).await;
        assert_eq!(outcome.text, "No matches.");
    }

    #[tokio::test]
    async fn gitignore_applies_outside_git_repositories() {
        let dir = Scratch::new("ignore");
        let ws = dir.path();
        dir.file(".gitignore", "target/\n");
        dir.file("target/debug/out.txt", "needle\n");
        dir.file("src/lib.rs", "needle\n");
        // What Windows PowerShell's `>` writes can be searched too.
        dir.file("log.txt", utf16le("warning: needle\r\n"));
        assert!(!ws.join(".git").exists());
        let outcome = call(ws, "search_text", json!({ "pattern": "needle" })).await;
        assert_eq!(outcome.text, "log.txt:1: warning: needle\nsrc/lib.rs:1: needle");
        let outcome = call(ws, "find_files", json!({ "pattern": "*.*" })).await;
        assert_eq!(outcome.text, ".gitignore\nlog.txt\nsrc/lib.rs");
    }

    #[tokio::test]
    async fn disk_work_stops_when_told_to() {
        let dir = Scratch::new("stop");
        let ws = dir.path();
        for n in 0..20 {
            dir.file(&format!("f{n}.txt"), "needle\n");
        }
        let cancelled = CancellationToken::new();
        cancelled.cancel();
        let stop = Stop::new(&cancelled);
        assert_eq!(search_text(ws, "needle", ws, None, false, &stop).text, STOPPED);
        assert_eq!(find_files(ws, "*.txt", ws, &stop).text, STOPPED);
        assert_eq!(list_dir(ws, &stop).text, STOPPED);
        for (name, args) in [
            ("search_text", json!({ "pattern": "needle" })),
            ("find_files", json!({ "pattern": "*.txt" })),
            ("list_dir", json!({})),
            ("read_file", json!({ "path": "f0.txt" })),
        ] {
            let planned = plan(name, &args, ws, 120).unwrap();
            let outcome = apply(planned.action, ws, &cancelled).await;
            assert!(!outcome.ok && outcome.text == STOPPED, "{name}: {}", outcome.text);
        }

        // Out of time: what was found so far comes back with a note, and nothing found is an error.
        let late = Stop { cancel: CancellationToken::new(), deadline: Instant::now() };
        let outcome = search_text(ws, "needle", ws, None, false, &late);
        assert!(!outcome.ok && outcome.text.contains("stopped after 30 seconds with 0 matches"), "{}", outcome.text);
        let outcome = find_files(ws, "*.txt", ws, &late);
        assert!(!outcome.ok && outcome.text.contains("stopped after 30 seconds"), "{}", outcome.text);

        assert_eq!(search_text(ws, "needle", ws, None, false, &no_stop()).text.lines().count(), 20);
        assert_eq!(find_files(ws, "*.txt", ws, &no_stop()).text.lines().count(), 20);
    }

    // --- commands ----------------------------------------------------------------------------

    #[test]
    fn using_statements_stay_first_in_the_script() {
        assert_eq!(split_directives("Get-Date"), (String::new(), "Get-Date"));
        assert_eq!(split_directives("# note\nGet-Date"), (String::new(), "# note\nGet-Date"));
        assert_eq!(
            split_directives("using namespace System.Text\n[StringBuilder]::new()"),
            ("using namespace System.Text\n".to_owned(), "[StringBuilder]::new()")
        );
        assert_eq!(
            split_directives("# note\r\n#Requires -Version 5\r\nUsing Namespace A; using module B; $x = 1; using"),
            ("# note\n#Requires -Version 5\nUsing Namespace A;\nusing module B;\n".to_owned(), " $x = 1; using")
        );
        assert_eq!(split_directives("$using:x").0, "");
        let script = script_for("using namespace System.Text\ncargo test");
        let lines: Vec<&str> = script.lines().collect();
        assert_eq!(lines[0], "using namespace System.Text");
        assert!(lines[1].starts_with("[Console]::OutputEncoding"));
        assert_eq!(lines[2], "cargo test");
        assert_eq!(lines[3], "");
        assert!(lines[4].starts_with("if (-not $?)"));
        assert_eq!(lines.len(), 5);
    }

    #[test]
    fn output_is_kept_in_bounded_memory() {
        let mut capture = Capture::default();
        capture.push(b"hello ");
        capture.push("wörld".as_bytes());
        assert_eq!((capture.text().as_str(), capture.dropped()), ("hello wörld", 0));

        let mut capture = Capture::default();
        capture.push(b"START");
        for _ in 0..1000 {
            capture.push("é".repeat(1000).as_bytes());
        }
        capture.push(b"END");
        assert_eq!(capture.head.len(), OUTPUT_HEAD_BYTES);
        assert_eq!(capture.tail.len(), OUTPUT_TAIL_BYTES);
        assert_eq!(capture.total, 2_000_008);
        assert_eq!(capture.dropped(), 2_000_008 - (OUTPUT_HEAD_BYTES + OUTPUT_TAIL_BYTES) as u64);
        let text = capture.text();
        assert!(text.starts_with("STARTé") && text.ends_with("éEND") && !text.contains('\u{fffd}'));

        let clipped = clip(&text, capture.dropped());
        assert!(clipped.chars().count() < MAX_OUTPUT_CHARS + 100);
        assert!(clipped.starts_with("STARTé") && clipped.ends_with("éEND"));
        assert!(clipped.contains("characters left out ...]"));
        assert_eq!(clip("short", 0), "short");
        assert_eq!(clip(&"é".repeat(20_000), 0).chars().filter(|c| *c == 'é').count(), MAX_OUTPUT_CHARS);
    }

    #[tokio::test]
    async fn command_output_survives_a_background_process() {
        // The ping outlives the command and holds on to the output pipe for about 14 seconds.
        let command = "Write-Output before; cmd /c \"start /b ping -n 15 127.0.0.1 >nul\"; Write-Output after";
        let (outcome, took) = run(command, 60, &CancellationToken::new()).await;
        assert!(outcome.ok, "{}", outcome.text);
        assert!(outcome.text.starts_with("before\nafter") || outcome.text.starts_with("before\r\nafter"), "{}", outcome.text);
        assert!(outcome.text.contains("[output may be incomplete: a background process kept the pipe open]"), "{}", outcome.text);
        assert!(took < Duration::from_secs(8), "took {took:?}");

        // Without one, nothing is waited for and nothing is noted.
        let (outcome, _) = run("Write-Output plain", 60, &CancellationToken::new()).await;
        assert_eq!(outcome.text, "plain");
    }

    #[tokio::test]
    async fn command_exit_codes_come_through() {
        let cancel = CancellationToken::new();
        // A program's own exit code, not PowerShell's 1.
        let (outcome, _) = run("cmd /c exit 5", 60, &cancel).await;
        assert!(!outcome.ok);
        assert_eq!(outcome.text, "[exit code 5]");
        let (outcome, _) = run("exit 7", 60, &cancel).await;
        assert!(!outcome.ok);
        assert_eq!(outcome.text, "[exit code 7]");
        // A failing last cmdlet.
        let (outcome, _) = run("Get-Item nope-does-not-exist", 60, &cancel).await;
        assert!(!outcome.ok);
        assert!(outcome.text.contains("[stderr]") && outcome.text.ends_with("[exit code 1]"), "{}", outcome.text);
        let (outcome, _) = run("throw 'boom'", 60, &cancel).await;
        assert!(!outcome.ok && outcome.text.contains("boom") && outcome.text.ends_with("[exit code 1]"), "{}", outcome.text);
        // Success.
        let (outcome, _) = run("'b','a' | Sort-Object", 60, &cancel).await;
        assert!(outcome.ok);
        assert_eq!(outcome.text.replace("\r\n", "\n"), "a\nb");
        let (outcome, _) = run("cmd /c exit 0", 60, &cancel).await;
        assert!(outcome.ok);
        assert_eq!(outcome.text, "(no output; exit code 0)");
        let (outcome, _) = run("cmd /c exit 3; cmd /c exit 0", 60, &cancel).await;
        assert!(outcome.ok, "{}", outcome.text);
        // A program that failed, followed by a statement that worked: still a failure, with
        // the program's exit code and a note that says so.
        let (outcome, _) = run("cmd /c exit 5; Write-Output after", 60, &cancel).await;
        assert!(!outcome.ok);
        assert_eq!(
            outcome.text,
            "after\n[exit code 5: a program in this command exited with 5, although the last statement succeeded]"
        );
        let (outcome, _) = run("cmd /c \"echo out & exit 9\" | ForEach-Object { $_ }", 60, &cancel).await;
        assert!(!outcome.ok && outcome.text.starts_with("out") && outcome.text.contains("[exit code 9"), "{}", outcome.text);
        // A cmdlet that failed earlier does not fail the command; its message is in the output.
        let (outcome, _) = run("Get-Item nope-does-not-exist; Write-Output ok", 60, &cancel).await;
        assert!(outcome.ok && outcome.text.starts_with("ok") && outcome.text.contains("[stderr]"), "{}", outcome.text);
        // Writing to the error stream under `2>&1` is not a failure; the exit code decides.
        let (outcome, _) = run("cmd /c \"echo warn 1>&2\" 2>&1", 60, &cancel).await;
        assert!(outcome.ok && outcome.text.contains("warn"), "{}", outcome.text);
        let (outcome, _) = run("cmd /c \"echo warn 1>&2 & exit 3\" 2>&1", 60, &cancel).await;
        assert!(!outcome.ok && outcome.text.ends_with("[exit code 3]"), "{}", outcome.text);
        let (outcome, _) = run("cmd /c \"echo warn 1>&2\" 2>&1; Get-Item nope-does-not-exist", 60, &cancel).await;
        assert!(!outcome.ok && outcome.text.ends_with("[exit code 1]"), "{}", outcome.text);
    }

    #[tokio::test]
    async fn command_is_killed_at_its_time_limit() {
        let (outcome, took) = run("Write-Output started; Start-Sleep 60", 4, &CancellationToken::new()).await;
        assert!(!outcome.ok);
        assert_eq!(outcome.text, "started\n[stopped after 4 seconds without finishing]");
        assert!(took < Duration::from_secs(10), "took {took:?}");
    }

    #[tokio::test]
    async fn command_is_killed_when_the_user_stops_it() {
        let cancel = CancellationToken::new();
        let trigger = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(1500)).await;
            trigger.cancel();
        });
        let (outcome, took) = run("Start-Sleep 60", 120, &cancel).await;
        assert!(!outcome.ok);
        assert_eq!(outcome.text, "[stopped by the user]");
        assert!(took < Duration::from_secs(10), "took {took:?}");
    }

    #[tokio::test]
    async fn command_output_is_utf8() {
        let cancel = CancellationToken::new();
        let (outcome, _) = run("Write-Output 'héllo ✓'", 60, &cancel).await;
        assert!(outcome.ok);
        assert_eq!(outcome.text, "héllo ✓");
        let (outcome, _) = run("cmd /c echo héllo мир", 60, &cancel).await;
        assert_eq!(outcome.text, "héllo мир");
    }

    #[tokio::test]
    async fn command_may_start_with_using() {
        let cancel = CancellationToken::new();
        let (outcome, _) = run("using namespace System.Text\n[StringBuilder]::new('built').ToString()", 60, &cancel).await;
        assert!(outcome.ok, "{}", outcome.text);
        assert_eq!(outcome.text, "built");
        let (outcome, _) = run("#requires -Version 5\n# a comment\nWrite-Output fine", 60, &cancel).await;
        assert_eq!(outcome.text, "fine");
        // Several lines, the last one ending in a comment.
        let (outcome, _) = run("$a = 2\n$b = 3\n$a * $b # six", 60, &cancel).await;
        assert_eq!(outcome.text, "6");
    }

    #[tokio::test]
    async fn endless_command_output_is_cut_down() {
        let (outcome, _) = run("'x' * 3000000; 'THE END'", 60, &CancellationToken::new()).await;
        assert!(outcome.ok, "{}", &outcome.text[..200.min(outcome.text.len())]);
        assert!(outcome.text.chars().count() < MAX_OUTPUT_CHARS + 100);
        assert!(outcome.text.starts_with("xxxx") && outcome.text.ends_with("THE END"));
        assert!(outcome.text.contains("characters left out ...]"));
    }

    #[test]
    fn blocked_commands_are_not_planned() {
        let cwd = std::env::temp_dir();
        let error = plan("run_command", &json!({ "command": "Remove-Item C:\\ -Recurse -Force" }), &cwd, 120).err().unwrap();
        assert!(error.starts_with("Blocked:"), "{error}");
        assert!(plan("run_command", &json!({ "command": "  " }), &cwd, 120).is_err());
    }
}
