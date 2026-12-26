//! Explicit user commands. Never repeat a mutation after a dropped connection.
use super::*;
use std::process::Command;
impl Shell {
    pub fn fork(&mut self) -> Result<()> {
        let source = self.id()?.to_owned();
        let id = uuid::Uuid::new_v4().to_string();
        self.engine.call(
            "ForkSideChat",
            json!({"chatId":id,"sourceChatId":source,"standalone":true}),
        )?;
        self.open(id)
    }
    pub fn rewind(&mut self) -> Result<()> {
        let id = self.id()?.to_owned();
        let entries = chat::transcript(&mut self.engine, &id, 5000)?;
        let messages: Vec<_> = entries.iter().filter(|e| e["role"] == "user").collect();
        let labels: Vec<_> = messages
            .iter()
            .map(|m| short(&chat::text(m), 130))
            .collect();
        let Some(i) = terminal::choose("Rewind to before this prompt", &labels)? else {
            return Ok(());
        };
        let before = word(messages[i], "id");
        let preview = self.engine.call(
            "MoonRewind",
            json!({"chat":id,"before":before,"files":false}),
        )?;
        let ticket = preview["ticket"].as_str().context("No rewind preview")?;
        let paths = preview["names"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        println!(
            "Remove {} messages in this chat, including the selected prompt.",
            preview["count"]
        );
        for name in paths {
            println!("  {}", clean(name.as_str().unwrap_or_default()));
        }
        if let Some(reason) = preview["reason"].as_str() {
            println!("File restore unavailable. {}", clean(reason))
        }
        let files = !paths.is_empty()
            && preview["reason"].is_null()
            && confirm("Also revert the files above, including manual edits during these turns?")?;
        if confirm(if files {
            "Rewind chat AND files permanently?"
        } else {
            "Rewind this chat only?"
        })? {
            self.engine.call(
                "MoonRewind",
                json!({"chat":id,"before":before,"files":files,"confirm":ticket}),
            )?;
            self.open(id)?;
        }
        Ok(())
    }
    pub fn checkpoint(&mut self) -> Result<()> {
        let id = self.id()?.to_owned();
        if confirm(
            "Save eligible project files under Moon checkpoints? These may include private data.",
        )? {
            let r = self.engine.call("MoonCheckpoint", json!({"chat":id}))?;
            println!(
                "Saved {} files in {}",
                r["count"],
                clean(word(&r, "folder"))
            );
        }
        Ok(())
    }
    pub fn desktop(&self) -> Result<()> {
        let id = self.id()?;
        if !id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_-".contains(c))
        {
            bail!("Unsupported chat ID")
        }
        if env::var_os("ZERON_DATA_DIR").is_some() {
            bail!("Open this isolated profile directly.")
        }
        Command::new(engine::window()?)
            .arg(format!("moon://notification/{id}"))
            .spawn()?;
        Ok(())
    }
}

pub fn doctor() -> Result<()> {
    println!(
        "Moon CLI {}  ·  {}",
        env!("CARGO_PKG_VERSION"),
        env::current_exe()?.display()
    );
    println!("Desktop  {}", engine::window()?.display());
    let mut e = Engine::connect()?;
    e.call("EngineInfo", json!({}))?;
    println!("Local engine connected. Enabled providers and sign-in state");
    settings::providers(&mut e)?;
    println!(
        "{} visible chat records. No provider prompts sent.",
        chat::chats(&mut e, "")?.len()
    );
    Ok(())
}

pub fn update(path: Option<&String>) -> Result<()> {
    let Some(path) = path else {
        println!(
            "Moon CLI {}. This custom build has no automatic update feed. Run moon update PATH with a trusted local Moon installer.",
            env!("CARGO_PKG_VERSION")
        );
        return Ok(());
    };
    let path = std::path::Path::new(path).canonicalize()?;
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if !path.is_file() || !name.contains("moon") || !name.ends_with(".exe") || name == "moon.exe" {
        bail!("Choose a Moon setup executable.")
    }
    println!(
        "Check that this is a trusted installer. Moon cannot verify its publisher. Finish active turns and save your work first.\n{}",
        path.display()
    );
    if confirm("Launch the installer interactively?")? {
        Command::new(path).spawn()?;
    }
    Ok(())
}
