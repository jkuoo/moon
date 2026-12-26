//! Use exactly the same parsers, workspace checks and size limits as the IDE.

pub fn import(e: &mut crate::Engine, arg: &str) -> anyhow::Result<Option<String>> {
    let (provider, query) = arg.split_once(' ').unwrap_or((arg, ""));
    if provider.is_empty() {
        anyhow::bail!("Use /import claude, /import codex, /import devin or /import file PATH")
    }
    let local = provider != "file";
    let (mut doc, skipped) = if !local {
        (
            parse_file(Path::new(query.trim_matches('"'))).map_err(anyhow::Error::msg)?,
            0,
        )
    } else {
        let src = if provider == "devin" {
            None
        } else {
            Some(Source::parse(provider).map_err(anyhow::Error::msg)?)
        };
        let mut rows = if let Some(source) = src {
            history(&source.home().map_err(anyhow::Error::msg)?, source)
        } else {
            devin_rows().map_err(anyhow::Error::msg)?
        };
        rows.retain(|r| {
            format!("{} {}", crate::word(r, "title"), crate::word(r, "detail"))
                .to_lowercase()
                .contains(&query.to_lowercase())
        });
        if rows.is_empty() {
            anyhow::bail!("No matching local chats.")
        }
        for (i, r) in rows.iter().enumerate() {
            println!(
                "  {:>3}  {}  {}",
                i + 1,
                crate::short(crate::word(r, "title"), 65),
                crate::clean(crate::word(r, "detail"))
            );
        }
        let Some(choice) = crate::pick("Import one chat", rows.len())? else {
            return Ok(None);
        };
        let id = crate::word(&rows[choice], "id");
        if let Some(source) = src {
            read_selected(&source.home().map_err(anyhow::Error::msg)?, source, id)
                .map_err(anyhow::Error::msg)?
        } else {
            (devin_chat(&devin().map_err(anyhow::Error::msg)?, id)?, 0)
        }
    };
    let fresh = prepare_workspace(&mut doc, local).map_err(anyhow::Error::msg)?;
    let result = e.call("MoonTransfer", doc)?;
    if fresh {
        println!("Opened in a new workspace.")
    }
    if skipped > 0 {
        println!("Skipped {skipped} unreadable records.")
    }
    Ok(Some(
        result["id"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("No imported chat returned"))?
            .to_owned(),
    ))
}

pub fn export(e: &mut crate::Engine, id: &str, file: &str) -> anyhow::Result<()> {
    use std::io::Write;
    let path = Path::new(file.trim_matches('"'));
    let doc = e.call("MoonTransfer", json!({"export":id}))?;
    let text = match path.extension().and_then(|s| s.to_str()) {
        Some("md") => markdown(&doc),
        Some("json") => serde_json::to_string_pretty(&doc)?,
        _ => anyhow::bail!("Use a new .json or .md file"),
    };
    fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(path)?
        .write_all(text.as_bytes())?;
    println!("Saved {}", crate::clean(&path.display().to_string()));
    Ok(())
}

include!("../../../moon/moon_history.rs");
