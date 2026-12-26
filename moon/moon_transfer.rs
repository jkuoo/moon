//! Text-only exchange. Never restore provider IDs, executable tool calls or permissions.
use crate::{auth::text, engine};
use zgx_desktop::{FileDialogOptions as Dialog, FileFilter, WindowContext};
use zgx_script::{ScriptHost, Value};

include!("moon_history.rs");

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
            let rows = devin_rows()?;
            Value::from_json(&json!(rows).to_string()).ok_or_else(|| "Could not display Devin chats.".to_owned())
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
            let fresh = prepare_workspace(&mut doc, field("provider").is_some() || field("devin").is_some())?;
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
