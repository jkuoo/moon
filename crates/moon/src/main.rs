//! Thin terminal client. The desktop engine owns chats, providers and execution.
mod chat;
mod commands;
mod computer;
mod engine;
mod history;
mod lunar;
mod settings;
mod terminal;
use anyhow::{Context, Result, bail};
use engine::Engine;
use serde_json::{Value as V, json};
use std::{
    env,
    io::{self, IsTerminal, Write},
    sync::atomic::AtomicBool,
};

static INTERRUPT: AtomicBool = AtomicBool::new(false);
const HELP: &str = r#"Moon  ·  Terminal for Moon IDE

  moon                         Start a chat in the current directory
  moon "prompt"                Send one prompt to a new chat
  moon chats [filter]          List saved chats, including archived chats
  moon resume [id or title]    Pick a chat or reopen one directly
  moon providers               Show enabled providers and login state
  moon models [provider]       List available model IDs
  moon --model ID "prompt"     Use a specific provider/model
  moon usage                   Show local token counts
  moon settings                Show new-chat settings
  moon import SOURCE [filter]  Import one claude, codex or devin chat
  moon import file PATH        Import a transcript
  moon .                       Launch in this directory
  moon computer-use            Serve Windows MCP tools with per-action approval
  moon doctor                  Check the engine and provider logins
  moon update [installer]      Check GitHub or launch a local installer
  moon --preview [width]       Show the terminal layout with sample chats
  moon --help                  Print this guide

In a chat, type a message or use slash commands
  /new  /chats [filter]  /resume ID  /history [count]  /watch
  /providers  /models [provider]  /model [provider/model]  /settings
  /option [name value]  Show or change model options
  /plan on|off  /access supervised|edits  /effort LEVEL  /usage
  /queue MESSAGE  /stop  /answer LABEL  /import SOURCE  /export FILE
  /compact  /fork  /checkpoint  /rewind  /desktop  /status full|minimal|off
  /help  /exit     End a line with \ to continue on the next line."#;

fn word<'a>(v: &'a V, key: &str) -> &'a str {
    v[key].as_str().unwrap_or("")
}
fn clean(s: &str) -> String {
    s.chars()
        .filter(|&c| {
            c == '\n'
                || c == '\t'
                || (!c.is_control() && !matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
        })
        .collect()
}
fn short(s: &str, n: usize) -> String {
    let s = clean(s).split_whitespace().collect::<Vec<_>>().join(" ");
    let mut iter = s.chars();
    let mut result: String = iter.by_ref().take(n).collect();
    if iter.next().is_some() {
        result.push('…')
    }
    result
}
fn line(prompt: &str) -> Result<Option<String>> {
    print!("{prompt}");
    io::stdout().flush()?;
    let mut s = String::new();
    if io::stdin().read_line(&mut s)? == 0 {
        return Ok(None);
    }
    Ok(Some(s.trim_end_matches(['\r', '\n']).into()))
}
fn confirm(q: &str) -> Result<bool> {
    if !io::stdin().is_terminal() {
        bail!("Confirm this action interactively in Moon.")
    }
    Ok(line(&format!("{q} [y/N] "))?.is_some_and(|s| s.eq_ignore_ascii_case("y")))
}
fn pick(label: &str, len: usize) -> Result<Option<usize>> {
    let Some(s) = line(&format!("{label}  1–{len}  (Enter to cancel)  › "))? else {
        return Ok(None);
    };
    if s.trim().is_empty() {
        return Ok(None);
    }
    let i = s
        .trim()
        .parse::<usize>()
        .ok()
        .filter(|n| *n > 0 && *n <= len)
        .context("Choose a number in the list")?;
    Ok(Some(i - 1))
}
fn usage(e: &mut Engine) -> Result<()> {
    let u = e.call("MoonUsage", json!({}))?;
    let i = u["input"].as_u64().unwrap_or(0);
    let o = u["output"].as_u64().unwrap_or(0);
    println!(
        "Moon  ·  {} tokens  ·  {i} input  ·  {o} output",
        i.saturating_add(o)
    );
    for row in u["models"].as_array().into_iter().flatten() {
        println!(
            "  {}/{}  ·  {} in  {} out",
            clean(word(row, "provider")),
            clean(word(row, "model")),
            row["input"],
            row["output"]
        );
    }
    Ok(())
}

struct Shell {
    engine: Engine,
    id: Option<String>,
    config: V,
    listed: Vec<V>,
}
impl Shell {
    fn id(&self) -> Result<&str> {
        self.id
            .as_deref()
            .context("Resume a chat or send the first message to start one.")
    }
    fn refresh(&mut self) -> Result<()> {
        if let Some(id) = &self.id {
            self.config = chat::current(&mut self.engine, id)?["config"].clone();
        }
        Ok(())
    }
    fn open(&mut self, id: String) -> Result<()> {
        let c = chat::current(&mut self.engine, &id)?;
        self.id = Some(id.clone());
        self.config = c["config"].clone();
        println!(
            "\n{}  ·  {}\n{}",
            chat::title(&c),
            settings::label(&self.config),
            clean(word(&c, "cwd"))
        );
        chat::history(&mut self.engine, &id, 8)?;
        if let Ok(live) = chat::session(&mut self.engine, &id) {
            match word(&live, "status") {
                "working" => println!("Active in Moon. Use /watch to follow the reply."),
                "awaitingInput" => {
                    println!("Waiting for input. Use /watch to review the question.")
                }
                _ => {}
            }
        }
        Ok(())
    }
    fn list(&mut self, q: &str, choose: bool) -> Result<()> {
        self.listed = chat::chats(&mut self.engine, q)?;
        if !choose {
            chat::show(&self.listed);
        }
        let labels: Vec<_> = self
            .listed
            .iter()
            .map(|c| {
                format!(
                    "{}  ·  {}  ·  {} {}",
                    chat::title(c),
                    word(&c["config"], "harness"),
                    word(c, "cwd"),
                    if c["archived"] == true {
                        "[archived]"
                    } else {
                        ""
                    }
                )
            })
            .collect();
        if choose && let Some(i) = terminal::choose("Resume chat", &labels)? {
            self.open(word(&self.listed[i], "id").into())?;
        }
        Ok(())
    }
    fn resume(&mut self, q: &str) -> Result<()> {
        if q.is_empty() {
            return self.list("", true);
        }
        if self.listed.is_empty() || q.parse::<usize>().is_err() {
            self.listed = chat::chats(&mut self.engine, "")?
        }
        let id = word(chat::resolve(&self.listed, q)?, "id").to_owned();
        self.open(id)
    }
    fn change(&mut self, cmd: &str, arg: &str) -> Result<()> {
        self.refresh()?;
        let mut c = self.config.clone();
        match cmd {
            "model" => {
                let spec = if arg.contains('/') {
                    arg.to_owned()
                } else {
                    let rows = settings::model_ids(&mut self.engine, arg)?;
                    let Some(i) = terminal::choose("Select model", &rows)? else {
                        return Ok(());
                    };
                    rows[i].clone()
                };
                settings::select(&mut self.engine, &mut c, &spec)?;
            }
            "plan" => {
                c["plan"] = match arg {
                    "on" => json!(true),
                    "off" => json!(false),
                    _ => bail!("Use /plan on or /plan off"),
                }
            }
            "access" => {
                c["access"] = match arg {
                    "supervised" => json!("supervised"),
                    "edits" => {
                        if !confirm("Allow automatic file edits in this chat?")? {
                            return Ok(());
                        }
                        json!("auto-accept-edits")
                    }
                    _ => bail!("Use /access supervised or /access edits"),
                }
            }
            "option" => {
                if !settings::option(&mut self.engine, &mut c, arg)? {
                    return Ok(());
                }
            }
            "effort" => {
                if arg == "default" {
                    c["reasoning"] = V::Null
                } else {
                    let models = self
                        .engine
                        .list("ListModels", json!({"harness":c["harness"]}))?;
                    let model = models
                        .iter()
                        .find(|m| m["id"] == c["model"])
                        .context("Select a model first")?;
                    let levels = &model["reasoningLevels"];
                    if !levels
                        .as_array()
                        .is_some_and(|a| a.iter().any(|x| x == arg || x["id"] == arg))
                    {
                        bail!(
                            "Choose default or an available effort level from {}",
                            clean(&levels.to_string())
                        )
                    }
                    c["reasoning"] = json!(arg);
                }
            }
            _ => unreachable!(),
        }
        if let Some(id) = &self.id {
            if matches!(
                word(&chat::session(&mut self.engine, id)?, "status"),
                "working" | "awaitingInput"
            ) {
                bail!("Wait for the current turn before changing its settings.")
            }
            self.engine.call(
                "Mutate",
                json!({"op":"setChatConfig","chatId":id,"config":c}),
            )?;
        }
        self.config = c;
        eprintln!("{}", settings::label(&self.config));
        Ok(())
    }
    fn send(&mut self, prompt: &str, queue: bool) -> Result<()> {
        if prompt.trim().is_empty() {
            bail!("Enter a message.")
        }
        self.refresh()?;
        let provider = word(&self.config, "harness");
        if provider.is_empty() {
            bail!("Use /model to choose a provider first.")
        }
        if !settings::available(&mut self.engine)?
            .iter()
            .any(|p| p["id"] == provider)
        {
            bail!("Provider unavailable. Use /model or connect it in Moon.")
        }
        if self.id.is_none() {
            let id = chat::create(&mut self.engine, &self.config)?;
            eprintln!(
                "Moon  ·  {}  ·  resume {}",
                settings::label(&self.config),
                id
            );
            self.id = Some(id);
        }
        let id = self.id()?.to_owned();
        chat::send(&mut self.engine, &id, prompt, queue)
    }
    fn command(&mut self, s: &str) -> Result<()> {
        let (cmd, arg) = split(s);
        match cmd {
            "new" => {
                self.config = settings::new(&mut self.engine)?;
                self.id = None;
                println!("New chat  ·  {}", settings::label(&self.config))
            }
            "resume" => self.resume(arg)?,
            "chats" => self.list(arg, true)?,
            "providers" => settings::providers(&mut self.engine)?,
            "models" => {
                settings::models(&mut self.engine, arg)?;
            }
            "model" | "option" | "plan" | "access" | "effort" => self.change(cmd, arg)?,
            "settings" => {
                self.refresh()?;
                let cwd = if let Some(id) = &self.id {
                    chat::current(&mut self.engine, id)?["cwd"]
                        .as_str()
                        .map(str::to_owned)
                } else {
                    None
                };
                settings::print(&self.config, cwd.as_deref());
            }
            "usage" => usage(&mut self.engine)?,
            "fork" => self.fork()?,
            "rewind" => self.rewind()?,
            "checkpoint" => self.checkpoint()?,
            "desktop" => self.desktop()?,
            "status" => terminal::set_status(arg)?,
            "compact" => {
                self.id()?;
                if !matches!(word(&self.config, "harness"), "claude-code" | "pi") {
                    bail!(
                        "Native /compact is available on Claude Code and Pi. This provider handles its own context."
                    )
                }
                self.send("/compact", false)?;
            }
            "queue" => self.send(arg, true)?,
            "history" => {
                let id = self.id()?.to_string();
                chat::history(
                    &mut self.engine,
                    &id,
                    if arg.is_empty() {
                        30
                    } else {
                        arg.parse::<usize>()?.clamp(1, 5000)
                    },
                )?;
            }
            "watch" => {
                let id = self.id()?.to_string();
                chat::follow(&mut self.engine, &id, V::Null, None)?;
            }
            "stop" => {
                let id = self.id()?.to_string();
                self.engine.command(&id, json!({"kind":"interrupt"}))?;
                println!("Stop requested.")
            }
            "answer" => {
                let id = self.id()?.to_string();
                chat::answer(&mut self.engine, &id, arg)?;
            }
            "import" => {
                if let Some(id) = history::import(&mut self.engine, arg)? {
                    self.open(id)?
                }
            }
            "export" => {
                let id = self.id()?.to_string();
                history::export(&mut self.engine, &id, arg)?;
            }
            "help" | "?" => println!("{HELP}"),
            _ => bail!("Unknown command /{cmd}. Type /help."),
        }
        Ok(())
    }
    fn interactive(&mut self) -> Result<()> {
        if self.id.is_none() {
            self.listed = chat::chats(&mut self.engine, "")?;
            self.listed
                .retain(|c| c["archived"] != true && c["parentChatId"].is_null());
        }
        let mut intro = self.id.is_none();
        let mut history = Vec::new();
        loop {
            if self.id.is_some() {
                self.refresh()?
            }
            let Some(mut s) = terminal::prompt(
                &self.config,
                &history,
                intro.then_some(self.listed.as_slice()),
            )?
            else {
                break;
            };
            intro = false;
            while s.ends_with('\\') && !s.ends_with("\\\\") {
                s.pop();
                s.push('\n');
                let Some(next) = line("… ")? else {
                    return Ok(());
                };
                s.push_str(&next)
            }
            if s.trim().is_empty() {
                continue;
            }
            if matches!(s.trim(), "/quit" | "/exit") {
                break;
            }
            if history.len() == 100 {
                history.remove(0);
            }
            history.push(s.clone());
            let r = if let Some(cmd) = s.strip_prefix('/') {
                self.command(cmd)
            } else {
                self.send(&s, false)
            };
            if let Err(err) = r {
                eprintln!("{}", clean(&format!("{err:#}")))
            }
        }
        Ok(())
    }
}
fn split(s: &str) -> (&str, &str) {
    s.trim()
        .split_once(char::is_whitespace)
        .map(|(a, b)| (a, b.trim()))
        .unwrap_or((s.trim(), ""))
}
fn run() -> Result<()> {
    let mut args = env::args().skip(1).collect::<Vec<_>>();
    match args.first().map(String::as_str) {
        Some(".") if args.len() == 1 => args.clear(),
        Some("computer-use") => return computer::serve(),
        Some("doctor") => return commands::doctor(),
        Some("update") => return commands::update(args.get(1)),
        _ => {}
    }
    if matches!(
        args.first().map(String::as_str),
        Some("--help" | "-h" | "help")
    ) {
        println!("{HELP}");
        return Ok(());
    }
    if matches!(args.first().map(String::as_str), Some("--version" | "-V")) {
        println!("moon {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    if args.first().is_some_and(|a| a == "--preview") {
        terminal::preview(
            args.get(1).map(|v| v.parse()).transpose()?.unwrap_or(72),
            args.get(2).map(|v| v.parse()).transpose()?.unwrap_or(0.0),
        );
        return Ok(());
    }
    let model = if args.first().is_some_and(|s| s == "--model") {
        if args.len() < 2 {
            bail!("Use --model provider/model")
        }
        args.remove(0);
        Some(args.remove(0))
    } else {
        None
    };
    let mut engine = Engine::connect()?;
    let config = if matches!(
        args.first().map(String::as_str),
        Some("chats" | "usage" | "providers" | "models" | "resume")
    ) {
        V::Null
    } else {
        settings::new(&mut engine)?
    };
    let mut shell = Shell {
        engine,
        id: None,
        config,
        listed: vec![],
    };
    let cmd = args.first().map(String::as_str).unwrap_or("");
    let rest = args.get(1..).unwrap_or_default().join(" ");
    match cmd {
        "chats" => return shell.list(&rest, false),
        "providers" | "models" | "usage" | "settings" => return shell.command(&args.join(" ")),
        "resume" | "import" => shell.command(&args.join(" "))?,
        s if s.starts_with('-') => bail!("Unknown option. Use moon --help."),
        _ => {}
    }
    if shell.id.is_none() && cmd == "resume" {
        shell.config = settings::new(&mut shell.engine)?;
    }
    if let Some(spec) = model {
        shell.change("model", &spec)?
    }
    if !matches!(cmd, "" | "resume" | "import") {
        return shell.send(&args.join(" "), false);
    }
    ctrlc::set_handler(|| INTERRUPT.store(true, std::sync::atomic::Ordering::SeqCst))?;
    shell.interactive()
}

fn main() {
    if let Err(error) = run() {
        eprintln!("Moon  ·  {}", clean(&format!("{error:#}")));
        std::process::exit(1)
    }
}
