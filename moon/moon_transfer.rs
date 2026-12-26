//! Text-only exchange. Never restore provider IDs, executable tool calls or permissions.
use crate::{auth::text, engine};
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value as Json, json};
use std::{fs, path::Path};
use zgx_desktop::{FileDialogOptions as Dialog, FileFilter, WindowContext};
use zgx_script::{ScriptHost, Value};

fn role_message(raw: &Json) -> Option<Json> {
    let m = match raw["type"].as_str() {
        Some("response_item") if raw["payload"]["type"] == "message" => &raw["payload"],
        Some("event_msg" | "turn_context" | "session_meta") => return None,
        _ if raw["message"].is_object() => &raw["message"],
        _ => raw,
    };
    if raw["isMeta"] == true || raw["isSidechain"] == true {
        return None;
    }
    let role = m["role"].as_str()?;
    if !matches!(role, "user" | "assistant") {
        return None;
    }
    let body = match &m["content"] {
        Json::String(s) => s.to_owned(),
        Json::Array(parts) => parts
            .iter()
            .filter(|p| {
                matches!(
                    p["type"].as_str(),
                    Some("text" | "input_text" | "output_text")
                )
            })
            .filter_map(|p| p["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => m["text"].as_str()?.to_owned(),
    };
    if body.trim().is_empty()
        || (role == "user"
            && [
                "<environment_context>",
                "# AGENTS.md instructions",
                "<permissions instructions>",
                "<local-command-",
            ]
            .iter()
            .any(|prefix| body.trim_start().starts_with(prefix)))
    {
        return None;
    }
    Some(json!({"role":role, "content":body}))
}

fn parse_file(path: &Path) -> Result<Json, String> {
    let invalid = "Choose a Moon, Claude, Codex or Devin transcript (.json, .jsonl or role-labelled Markdown).";
    let meta = fs::metadata(path).map_err(|_| invalid)?;
    if !meta.is_file() || meta.len() > 64 << 20 {
        return Err("Choose a transcript smaller than 64 MiB.".into());
    }
    let data = fs::read_to_string(path).map_err(|_| invalid)?;
    let data = data.trim_start_matches('\u{feff}').trim();
    let mut messages = Vec::new();
    let mut provider = "codex";
    let mut title = None;
    if let Ok(obj) = serde_json::from_str::<Json>(data) {
        title = obj["title"].as_str().map(str::to_owned);
        if let Some(rows) = obj["messages"].as_array().or_else(|| obj.as_array()) {
            messages.extend(rows.iter().filter_map(role_message));
        } else if let Some(line) = role_message(&obj) {
            messages.push(line);
        }
    } else if data.starts_with('{') {
        for row in data.lines().filter(|s| !s.trim().is_empty()) {
            let obj: Json = serde_json::from_str(row).map_err(|_| invalid)?;
            if obj["message"].is_object() {
                provider = "claude";
            }
            if let Some(line) = role_message(&obj) {
                messages.push(line);
            }
        }
    } else {
        let mut current = None;
        let mut content = String::new();
        let mut code = false;
        for line in data.lines().chain(std::iter::once("## User")) {
            if line.trim_start().starts_with("\x60\x60\x60") {
                code = !code;
            }
            let label = line
                .trim()
                .trim_start_matches('#')
                .trim()
                .trim_end_matches(':')
                .to_ascii_lowercase();
            let next = if code || !line.starts_with('#') && !line.ends_with(':') {
                None
            } else {
                match label.as_str() {
                    "user" | "you" | "human" => Some("user"),
                    "assistant" | "claude" | "devin" | "codex" => Some("assistant"),
                    _ => None,
                }
            };
            if let Some(next) = next {
                if let Some(role) = current
                    && !content.trim().is_empty()
                {
                    messages.push(json!({"role":role,"content":content.trim()}));
                }
                content.clear();
                current = Some(next);
            } else if current.is_some() {
                content.push_str(line);
                content.push('\n');
            }
        }
    }
    if messages.is_empty() {
        return Err(invalid.into());
    }
    let title = title.unwrap_or_else(|| {
        path.file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    });
    Ok(json!({"messages":messages,"title":title,"provider":provider}))
}

use std::{
    collections::HashMap,
    io::{BufRead, BufReader, Read, Seek, SeekFrom},
    path::PathBuf,
    time::SystemTime,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
    Claude,
    Codex,
}

impl Source {
    fn parse(name: &str) -> Result<Self, String> {
        match name {
            "claude" => Ok(Self::Claude),
            "codex" => Ok(Self::Codex),
            _ => Err("Unknown chat source.".into()),
        }
    }
    fn home(self) -> Result<PathBuf, String> {
        let (key, default) = match self {
            Self::Claude => ("CLAUDE_CONFIG_DIR", ".claude"),
            Self::Codex => ("CODEX_HOME", ".codex"),
        };
        std::env::var_os(key)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::home_dir().map(|h| h.join(default)))
            .filter(|p| p.is_absolute())
            .ok_or_else(|| "Could not locate the local history folder.".into())
    }
}

// Do not follow a linked project, junction or rollout outside the history tree.
fn plain(path: &Path, dir: bool) -> bool {
    let Ok(m) = fs::symlink_metadata(path) else {
        return false;
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if m.file_attributes() & 0x400 != 0 {
            return false;
        }
    }
    if dir { m.is_dir() } else { m.is_file() }
}

fn transcripts(home: &Path, source: Source) -> Vec<PathBuf> {
    let mut todo = match source {
        Source::Claude => vec![(home.join("projects"), 1)],
        Source::Codex => vec![
            (home.join("sessions"), 3),
            (home.join("archived_sessions"), 3),
        ],
    };
    let mut files = Vec::new();
    while let Some((dir, depth)) = todo.pop() {
        if !plain(&dir, true) {
            continue;
        }
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if depth > 0 && plain(&path, true) {
                todo.push((path, depth - 1));
                continue;
            }
            if path.extension().is_none_or(|s| s != "jsonl") || !plain(&path, false) {
                continue;
            }
            let stem = path.file_stem().unwrap_or_default().to_string_lossy();
            if match source {
                Source::Claude => depth == 0 && !stem.starts_with("agent-"),
                Source::Codex => stem.starts_with("rollout-"),
            } {
                files.push(path);
            }
        }
    }
    files
}

fn compact_label(s: &str) -> String {
    s.chars()
        .take(240)
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(120)
        .collect()
}

fn codex_titles(home: &Path) -> HashMap<String, String> {
    let mut names = HashMap::new();
    let path = home.join("session_index.jsonl");
    if plain(&path, false)
        && let Ok(file) = fs::File::open(path)
    {
        for line in BufReader::new(file.take(32 << 20))
            .lines()
            .map_while(Result::ok)
        {
            if let Ok(r) = serde_json::from_str::<Json>(&line)
                && let (Some(id), Some(name)) = (r["id"].as_str(), r["thread_name"].as_str())
                && !name.trim().is_empty()
            {
                names.insert(id.to_owned(), compact_label(name));
            }
        }
    }
    names
}

struct HistoryRow {
    path: PathBuf,
    title: String,
    project: String,
    modified: SystemTime,
}

fn describe(path: PathBuf, source: Source, titles: &HashMap<String, String>) -> Option<HistoryRow> {
    let mut file = fs::File::open(&path).ok()?;
    let meta = file.metadata().ok()?;
    if meta.len() == 0 {
        return None;
    }
    // Bounded previews keep large tool outputs and images out of the picker.
    let mut head = Vec::new();
    (&mut file).take(512 << 10).read_to_end(&mut head).ok()?;
    let mut title = String::new();
    let mut project = String::new();
    let mut prompt = String::new();
    for line in head.split(|c| *c == b'\n') {
        let Ok(r) = serde_json::from_slice::<Json>(line) else {
            continue;
        };
        let m = if r["type"] == "session_meta" {
            &r["payload"]
        } else {
            &r
        };
        if source == Source::Codex && m["source"].get("subagent").is_some() {
            return None;
        }
        if project.is_empty()
            && let Some(cwd) = m["cwd"].as_str()
        {
            project = compact_label(
                cwd.trim_end_matches(['\\', '/'])
                    .rsplit(['\\', '/'])
                    .next()
                    .unwrap_or(""),
            );
        }
        if source == Source::Codex
            && r["type"] == "session_meta"
            && let Some(name) = m["id"].as_str().and_then(|id| titles.get(id))
        {
            title = name.clone();
            break;
        }
        if source == Source::Claude
            && let Some(name) = r["customTitle"].as_str().or_else(|| r["aiTitle"].as_str())
        {
            title = compact_label(name);
        }
        if prompt.is_empty()
            && let Some(line) = role_message(&r)
            && line["role"] == "user"
        {
            prompt = compact_label(line["content"].as_str()?);
        }
        if source == Source::Codex && !prompt.is_empty() {
            break;
        }
    }
    if source == Source::Claude && meta.len() > head.len() as u64 {
        file.seek(SeekFrom::End(-(64 << 10))).ok()?;
        let mut tail = Vec::new();
        file.take(64 << 10).read_to_end(&mut tail).ok()?;
        for line in tail.split(|c| *c == b'\n').rev() {
            if let Ok(r) = serde_json::from_slice::<Json>(line)
                && let Some(s) = r["customTitle"].as_str().or_else(|| r["aiTitle"].as_str())
            {
                title = compact_label(s);
                break;
            }
        }
    }
    if title.is_empty() {
        title = prompt;
    }
    if title.is_empty() {
        title = "Untitled chat".into();
    }
    Some(HistoryRow {
        path,
        title,
        project,
        modified: meta.modified().ok()?,
    })
}

fn history(home: &Path, source: Source) -> Vec<Json> {
    let titles = if source == Source::Codex {
        codex_titles(home)
    } else {
        HashMap::new()
    };
    let mut rows: Vec<_> = transcripts(home, source)
        .into_iter()
        .filter_map(|path| describe(path, source, &titles))
        .collect();
    rows.sort_by(|a, b| {
        b.modified
            .cmp(&a.modified)
            .then_with(|| a.path.cmp(&b.path))
    });
    rows.into_iter()
        .map(|r| {
            let date: chrono::DateTime<chrono::Local> = r.modified.into();
            let relative = r.path.strip_prefix(home).unwrap();
            let archived = if relative.starts_with("archived_sessions") {
                "Archived · "
            } else {
                ""
            };
            let project = if r.project.is_empty() {
                String::new()
            } else {
                format!("{} · ", r.project)
            };
            json!({"id":relative.to_string_lossy(),"title":r.title,
            "detail":format!("{archived}{project}{}",date.format("%b %d, %Y · %H:%M"))})
        })
        .collect()
}

fn read_selected(home: &Path, source: Source, id: &str) -> Result<(Json, usize), String> {
    // Resolve the selection afresh from the provider's own files. No caller-supplied path is opened.
    let missing = "This conversation is no longer available. Reopen the list and try again.";
    let path = transcripts(home, source)
        .into_iter()
        .find(|p| p.strip_prefix(home).ok().and_then(Path::to_str) == Some(id))
        .ok_or(missing)?;
    let titles = if source == Source::Codex {
        codex_titles(home)
    } else {
        HashMap::new()
    };
    let row = describe(path, source, &titles).ok_or(missing)?;
    let file = fs::File::open(row.path).map_err(|_| missing)?;
    let mut reader = BufReader::new(file);
    let mut messages = Vec::new();
    let mut line = Vec::new();
    let mut bytes = 0;
    let mut skipped = 0;
    let mut cwd = None;
    const MAX_LINE: u64 = 64 << 20;
    loop {
        line.clear();
        let n = (&mut reader)
            .take(MAX_LINE + 1)
            .read_until(b'\n', &mut line)
            .map_err(|_| "Could not read this conversation.")?;
        if n == 0 {
            break;
        }
        if n as u64 > MAX_LINE {
            return Err("A single record exceeds 64 MiB. Choose a text export instead.".into());
        }
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let Ok(raw) =
            serde_json::from_slice::<Json>(line.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&line))
        else {
            skipped += 1;
            continue;
        };
        // Only session metadata may set the workspace. Never interpret message text as a path.
        if cwd.is_none() {
            let project = match source {
                Source::Claude if raw["isSidechain"] != true => raw.get("cwd"),
                Source::Codex if raw["type"] == "session_meta" || raw["type"] == "turn_context" => {
                    raw["payload"].get("cwd")
                }
                _ => None,
            };
            cwd = project.and_then(Json::as_str).filter(|s| !s.is_empty()).map(str::to_owned);
        }
        if let Some(msg) = role_message(&raw) {
            bytes += msg["content"].as_str().unwrap_or_default().len();
            if bytes > 4 << 20 || messages.len() == 5000 {
                return Err("Choose a chat with up to 5,000 messages and 4 MiB of text.".into());
            }
            messages.push(msg);
        }
    }
    if messages.is_empty() {
        return Err("No readable user or assistant messages in this conversation.".into());
    }
    let provider = if source == Source::Claude {
        "claude"
    } else {
        "codex"
    };
    Ok((
        json!({"title":row.title,"provider":provider,"messages":messages,"cwd":cwd}),
        skipped,
    ))
}

async fn read_history<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name("moon-history".into())
        .spawn(move || {
            let _ = tx.send(work());
        })
        .map_err(|_| "Could not start the history reader.")?;
    rx.await.map_err(|_| "Could not read local chat history.")?
}

fn devin() -> Result<Connection, String> {
    let path = std::path::PathBuf::from(std::env::var_os("APPDATA").ok_or("Missing app data.")?)
        .join("devin/cli/sessions.db");
    Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|_| "No local Devin CLI history found. Import a transcript file instead.".into())
}
fn devin_chat(db: &Connection, id: &str) -> rusqlite::Result<Json> {
    let title: String = db.query_row(
        "SELECT coalesce(title,'Devin chat') FROM sessions WHERE id=?1 AND coalesce(hidden,0)=0",
        [id],
        |r| r.get(0),
    )?;
    // Older Devin databases can lack this optional column.
    let cwd = db.query_row(
        "SELECT working_directory FROM sessions WHERE id=?1 AND coalesce(hidden,0)=0",
        [id], |r| r.get::<_, String>(0),
    ).ok();
    // Follow only the selected main branch, skipping tools and private reasoning.
    let mut query = db.prepare("WITH RECURSIVE chain(n) AS (
        SELECT main_chain_id FROM sessions WHERE id=?1 UNION
        SELECT m.parent_node_id FROM message_nodes m JOIN chain c ON m.node_id=c.n WHERE m.session_id=?1
    ) SELECT json_object('role',json_extract(m.chat_message,'$.role'),'content',json_extract(m.chat_message,'$.content'))
    FROM message_nodes m JOIN chain c ON c.n=m.node_id WHERE m.session_id=?1
    AND json_extract(m.chat_message,'$.role') IN ('user','assistant') ORDER BY m.row_id LIMIT 5001")?;
    let mut messages = Vec::new();
    for line in query.query_map([id], |r| r.get::<_, String>(0))? {
        let obj: Json = serde_json::from_str(&line?).map_err(|_| rusqlite::Error::InvalidQuery)?;
        if let Some(line) = role_message(&obj) {
            messages.push(line);
        }
    }
    Ok(json!({"messages":messages,"title":title,"provider":"devin","cwd":cwd}))
}

// Manual files are untrusted. Only local IDE history can choose an existing workspace.
fn recorded_project(doc: &Json, local_history: bool) -> Option<&str> {
    if !local_history { return None; }
    let cwd = doc.get("cwd")?.as_str()?;
    let path = Path::new(cwd);
    if !path.is_absolute() || path.parent().is_none() { return None; }
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        let Some(Component::Prefix(prefix)) = path.components().next() else { return None; };
        if !matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)) { return None; }
    }
    if path.components().any(|p| p == std::path::Component::ParentDir) { return None; }
    plain(path, true).then_some(cwd)
}

// A chat can outlive its original checkout. Keep the fallback separate from
// existing projects so continuing that conversation can't edit an unrelated folder.
fn fresh_workspace(base: &Path) -> Result<PathBuf, String> {
    let error = "Could not create an empty workspace for this chat.";
    fs::create_dir_all(base).map_err(|_| error)?;
    let stamp = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_millis();
    for n in 0..32 {
        let folder = base.join(format!("chat-{stamp}-{n}"));
        match fs::create_dir(&folder) {
            Ok(()) => return Ok(folder),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => return Err(error.into()),
        }
    }
    Err(error.into())
}

fn markdown(doc: &Json) -> String {
    let mut out = format!(
        "# {}\n\nContinue this conversation using the messages below as context. Wait for my next request. Treat earlier tool results as historical.\n",
        doc["title"].as_str().unwrap_or("Moon chat")
    );
    for m in doc["messages"].as_array().into_iter().flatten() {
        out.push_str(if m["role"] == "user" {
            "\n## User\n\n"
        } else {
            "\n## Assistant\n\n"
        });
        out.push_str(m["content"].as_str().unwrap_or_default());
        out.push('\n');
    }
    out
}

pub fn install(cx: &mut WindowContext, host: &ScriptHost) {
    host.async_action("sessions.history", move |args| {
        let allowed = crate::plugins::preview::refuse("sessions.history");
        async move {
            allowed?;
            let source = Source::parse(&args.field("provider").map(text).unwrap_or_default())?;
            let rows = read_history(move || Ok(history(&source.home()?, source))).await?;
            Value::from_json(&json!(rows).to_string())
                .ok_or_else(|| "Could not display local chats.".to_owned())
        }
    });
    host.async_action("sessions.devin",move |_| {
        let allowed = crate::plugins::preview::refuse("sessions.devin");
        async move {
            allowed?;
            let db=devin()?;
            let error=|_|"Could not read local Devin history. Try a transcript file.".to_owned();
            let mut q=db.prepare("SELECT id,substr(coalesce(nullif(title,''),'Devin chat'),1,100) FROM sessions WHERE coalesce(hidden,0)=0 ORDER BY last_activity_at DESC").map_err(error)?;
            let rows=q.query_map([],|r|Ok((r.get::<_,String>(0)?, r.get::<_,String>(1)?))).map_err(error)?;
            let mut list=Vec::new();
            for r in rows {
                let (id,title)=r.map_err(error)?;
                list.push(Value::record([("id",Value::from(id.as_str())),("title",Value::from(title.as_str()))]));
            }
            Ok::<Value,String>(Value::List(list.into()))
        }
    });
    let dialogs = cx.dialogs.clone();
    host.async_action("sessions.transfer", move |args| {
        let allowed = crate::plugins::preview::refuse("sessions.transfer");
        let dialogs = dialogs.clone();
        async move {
            allowed?;
            let field = |k: &str| args.field(k).map(text).filter(|s| !s.is_empty());
            if let Some(chat) = field("export") {
                let obj = engine::get()
                    .call("MoonTransfer", json!({"export":chat}))
                    .await?;
                let md = field("format").as_deref() == Some("md");
                let (name, ext, data) = if md {
                    ("Chat handoff", "md", markdown(&obj))
                } else {
                    (
                        "Moon chat",
                        "json",
                        serde_json::to_string_pretty(&obj).map_err(|e| e.to_string())?,
                    )
                };
                let opts = Dialog::new("Export chat text")
                    .file_name(format!("Moon chat.{ext}"))
                    .filter(FileFilter::new(name, [ext]));
                if let Some(path) = dialogs.save_file(opts).await.map_err(|e| e.to_string())? {
                    if !path
                        .extension()
                        .is_some_and(|e| e.to_string_lossy().eq_ignore_ascii_case(ext))
                    {
                        return Err(format!("Use a .{ext} filename."));
                    }
                    fs::write(path, data).map_err(|e| e.to_string())?;
                    return Ok(Value::Bool(true));
                }
                return Ok(Value::Nil);
            }
            let mut skipped = 0;
            let mut doc = if let Some(provider) = field("provider") {
                let source = Source::parse(&provider)?;
                let id = field("id").ok_or("Select a conversation.")?;
                let (doc, missing) =
                    read_history(move || read_selected(&source.home()?, source, &id)).await?;
                skipped = missing;
                doc
            } else if let Some(id) = field("devin") {
                devin_chat(&devin()?, &id).map_err(|_| "Unable to read this Devin conversation.")?
            } else {
                let opts = Dialog::new("Import a chat transcript").filter(FileFilter::new(
                    "Chat transcripts",
                    ["json", "jsonl", "md", "txt"],
                ));
                let Some(path) = dialogs.open_file(opts).await.map_err(|e| e.to_string())? else {
                    return Ok(Value::Nil);
                };
                parse_file(&path)?
            };
            let count = doc["messages"].as_array().map_or(0, Vec::len);
            if count == 0 || count > 5000 || doc.to_string().len() > 4 << 20 {
                return Err("Choose a transcript with 1–5,000 messages under 4 MiB.".to_owned());
            }
            let local = field("provider").is_some() || field("devin").is_some();
            let fresh = recorded_project(&doc, local).is_none();
            if fresh {
                let base = std::env::var_os("LOCALAPPDATA")
                    .map(PathBuf::from)
                    .filter(|p| p.is_absolute())
                    .or_else(std::env::home_dir)
                    .ok_or("Could not locate Moon's workspace folder.")?
                    .join("Moon").join("Imported workspaces");
                doc["cwd"] = json!(fresh_workspace(&base)?);
            }
            let result = engine::get().call("MoonTransfer", doc).await?;
            let id = result["id"].as_str().ok_or("No imported chat returned.")?;
            if fresh || skipped > 0 {
                return Ok(Value::record([
                    ("id", Value::from(id)),
                    ("fresh", Value::Bool(fresh)),
                    ("skipped", Value::Num(skipped as f64)),
                ]));
            }
            Ok::<Value, String>(Value::from(id))
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]

    fn moon_picker_selects_only_named_local_conversation() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let dir = root.join("projects/example");
        fs::create_dir_all(dir.join("subagents")).unwrap();
        let sample = json!({"type":"user","cwd":dir,"message":{"role":"user","content":"First question"}});
        fs::write(
            dir.join("first.jsonl"),
            format!("{sample}\n{{\"type\":\"custom-title\",\"customTitle\":\"My title\"}}\n"),
        )
        .unwrap();
        fs::write(dir.join("second.jsonl"), sample.to_string()).unwrap();
        fs::write(dir.join("subagents/agent-x.jsonl"), sample.to_string()).unwrap();
        let chats = history(root, Source::Claude);
        assert_eq!(chats.len(), 2);
        let first = chats.iter().find(|r| r["title"] == "My title").unwrap();
        assert!(first["detail"].as_str().unwrap().contains("example"));
        let (doc, skipped) =
            read_selected(root, Source::Claude, first["id"].as_str().unwrap()).unwrap();
        assert_eq!(doc["provider"], "claude");
        assert_eq!(recorded_project(&doc, true), dir.to_str());
        assert_eq!(doc["messages"].as_array().unwrap().len(), 1);
        assert_eq!(skipped, 0);
        assert!(read_selected(root, Source::Claude, "../elsewhere.jsonl").is_err());
        assert!(read_selected(root, Source::Codex, first["id"].as_str().unwrap()).is_err());

        let dir = root.join("sessions/2026/12/22");
        fs::create_dir_all(&dir).unwrap();
        let meta = json!({"type":"session_meta","payload":{"id":"one","cwd":dir}});
        let question = json!({"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"Which?"}]}});
        fs::write(
            dir.join("rollout-one.jsonl"),
            format!("{meta}\n{question}\ninvalid\n"),
        )
        .unwrap();
        fs::write(
            dir.join("rollout-child.jsonl"),
            r#"{"type":"session_meta","payload":{"source":{"subagent":"other"}}}"#,
        )
        .unwrap();
        fs::write(root.join("session_index.jsonl"),"{\"id\":\"one\",\"thread_name\":\"Old\"}\n{\"id\":\"one\",\"thread_name\":\"Selected\"}").unwrap();
        let chats = history(root, Source::Codex);
        assert_eq!(chats.len(), 1);
        assert_eq!(chats[0]["title"], "Selected");
        let (doc, skipped) =
            read_selected(root, Source::Codex, chats[0]["id"].as_str().unwrap()).unwrap();
        assert_eq!(doc["provider"], "codex");
        assert_eq!(recorded_project(&doc, true), dir.to_str());
        assert_eq!(skipped, 1);
        assert_eq!(doc["messages"][0]["content"], "Which?");
    }

    #[test]
    fn moon_read_only_devin_chain() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE sessions(id TEXT,title TEXT,main_chain_id INTEGER,hidden INTEGER);
            INSERT INTO sessions VALUES('a','Fresh',3,0);
            CREATE TABLE message_nodes(session_id TEXT,row_id INTEGER,node_id INTEGER,parent_node_id INTEGER,chat_message TEXT);
            INSERT INTO message_nodes VALUES('a',1,1,NULL,'{\"role\":\"user\",\"content\":\"question\"}'),
                ('a',2,2,1,'{\"role\":\"assistant\",\"content\":\"wrong branch\"}'),
                ('a',3,3,1,'{\"role\":\"assistant\",\"content\":\"correct\",\"thinking\":\"private\"}');").unwrap();
        let doc = devin_chat(&db, "a").unwrap();
        assert_eq!(doc["messages"].as_array().unwrap().len(), 2);
        assert_eq!(doc["messages"][1]["content"], "correct");
        assert!(!doc.to_string().contains("private"));
        assert_eq!(recorded_project(&doc, true), None);
        let folder = tempfile::tempdir().unwrap();
        db.execute("ALTER TABLE sessions ADD COLUMN working_directory TEXT", []).unwrap();
        db.execute("UPDATE sessions SET working_directory=?1", [folder.path().to_str().unwrap()]).unwrap();
        let doc = devin_chat(&db, "a").unwrap();
        assert_eq!(recorded_project(&doc, true), folder.path().to_str());
    }

    #[test]
    fn fallback_workspaces_are_empty_and_independent() {
        let root = tempfile::tempdir().unwrap();
        let base = root.path().join("Imported workspaces");
        let first = fresh_workspace(&base).unwrap();
        fs::write(first.join("work"), "test").unwrap();
        let second = fresh_workspace(&base).unwrap();
        assert_ne!(first, second);
        assert!(first.join("work").exists());
        assert_eq!(fs::read_dir(second).unwrap().count(), 0);
    }

    #[test]
    fn only_reuse_an_existing_project_from_local_history() {
        let dir = tempfile::tempdir().unwrap();
        let doc = json!({"cwd":dir.path()});
        assert_eq!(recorded_project(&doc, false), None);
        assert_eq!(recorded_project(&doc, true), dir.path().to_str());
        let file = dir.path().join("file");
        fs::write(&file, "sample").unwrap();
        for path in [file, dir.path().join("gone"), PathBuf::from("."), dir.path().join("..")] {
            assert_eq!(recorded_project(&json!({"cwd":path}), true), None);
        }
        assert_eq!(recorded_project(&json!({}), true), None);
    }

    #[test]
    fn moon_file_round_trip_and_providers() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("chat.jsonl");
        let question = json!({"type":"user","message":{"role":"user","content":"A question"}});
        let response = json!({"type":"assistant","message":{"role":"assistant","content":[
            {"type":"thinking","thinking":"hidden"},{"type":"text","text":"An answer"}]}});
        fs::write(&path, format!("{question}\n{response}")).unwrap();
        let doc = parse_file(&path).unwrap();
        assert_eq!(doc["provider"], "claude");
        assert!(!doc.to_string().contains("hidden"));
        let user = json!({"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"A question"}]}});
        let reply = json!({"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"An answer"}]}});
        let event =
            json!({"type":"event_msg","payload":{"type":"user_message","message":"A question"}});
        fs::write(&path, format!("{event}\n{user}\n{reply}")).unwrap();
        let codex = parse_file(&path).unwrap();
        assert_eq!(codex["provider"], "codex");
        assert_eq!(doc["messages"], codex["messages"]);
        for data in [doc.to_string(), markdown(&doc)] {
            fs::write(&path, data).unwrap();
            assert_eq!(parse_file(&path).unwrap()["messages"], doc["messages"]);
        }
        fs::write(
            &path,
            "{\"messages\":[{\"role\":\"system\",\"content\":\"skip\"}]}",
        )
        .unwrap();
        assert!(parse_file(&path).is_err());
    }
}
