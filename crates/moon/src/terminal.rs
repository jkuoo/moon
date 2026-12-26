//! Inline prompt. Keep scrollback intact. History lives only for this process.
use crate::{Result, V, chat, clean, json, word};
use crossterm::{
    cursor::{MoveToColumn, MoveUp},
    event::{
        self, DisableBracketedPaste, EnableBracketedPaste, Event, KeyCode as Key, KeyEventKind,
        KeyModifiers as Mod,
    },
    execute, queue,
    terminal::{self, Clear, ClearType},
};
use std::{
    env,
    io::{self, IsTerminal, Write},
};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

const ACCENT: &str = "38;5;141";
const DIM: &str = "38;5;245";

fn color(text: &str, code: &str) -> String {
    if colors() {
        format!("\x1b[{code}m{text}\x1b[0m")
    } else {
        text.to_string()
    }
}
fn width() -> usize {
    (terminal::size().map(|(w, _)| w as usize).unwrap_or(80))
        .saturating_sub(2)
        .clamp(16, 104)
}
fn clip(s: &str, n: usize) -> String {
    if s.width() <= n {
        return s.to_owned();
    }
    if n == 0 {
        return String::new();
    }
    let mut left = n - 1;
    let mut output = String::new();
    for c in s.chars() {
        let w = c.width().unwrap_or(0);
        if w > left {
            break;
        }
        output.push(c);
        left -= w;
    }
    output.push('…');
    output
}
fn pair(left: &str, right: &str, w: usize) -> String {
    let r = clip(right, w / 2);
    let l = clip(left, w.saturating_sub(r.width() + 2));
    format!(
        "{l}{}{r}",
        " ".repeat(w.saturating_sub(l.width() + r.width()))
    )
}
fn provider(id: &str) -> &str {
    match id {
        "claude-code" => "Claude Code",
        "codex" => "Codex",
        "devin" => "Devin",
        "acp.own.local-model" => "Local",
        other => other,
    }
}
fn status(c: &V, w: usize) -> String {
    let mut fields = vec![provider(word(c, "harness"))];
    if fields[0].is_empty() {
        return clip("Choose a model with /model", w);
    }
    if let Some(m) = c["model"].as_str() {
        fields.push(m)
    }
    if let Some(level) = c["reasoning"].as_str() {
        fields.push(level)
    }
    if c["plan"] == true {
        fields.push("Plan")
    }
    let access = match word(c, "access") {
        "supervised" => "Supervised",
        "auto-accept-edits" => "Accept edits",
        "auto" => "Auto",
        _ => "Full access",
    };
    pair(&clean(&fields.join(" · ")), access, w)
}
fn directory() -> String {
    let mut path = env::current_dir().unwrap_or_default().display().to_string();
    if let Ok(home) = env::var("USERPROFILE")
        && let Some(tail) = path.strip_prefix(&home)
    {
        path = format!("~{tail}");
    }
    clean(&path)
}

fn colors() -> bool {
    (io::stdout().is_terminal() || env::var_os("CLICOLOR_FORCE").is_some())
        && env::var_os("NO_COLOR").is_none()
}

fn screen(w: usize, h: usize, dir: &str, rows: &[V], t: f32) -> Vec<String> {
    let mut lines = vec![String::new(); h];
    if h < 2 {
        return lines;
    }
    let brand = if w >= 42 {
        concat!("Moon  v", env!("CARGO_PKG_VERSION"))
    } else {
        "Moon"
    };
    lines[0] = color(&pair(brand, dir, w), ACCENT);
    let recent = if h >= 16 { rows.len().min(3) } else { 0 };
    let foot = h.saturating_sub(if recent > 0 { recent + 4 } else { 2 });
    if recent > 0 {
        lines[foot] = color("Recent chats", DIM);
        for (n, c) in rows.iter().take(recent).enumerate() {
            let left = format!("  {}   {}", n + 1, chat::title(c));
            let name = clean(provider(word(&c["config"], "harness")));
            lines[foot + n + 1] = pair(&left, &name, w)
        }
    }
    if h >= 4 {
        let keys = if w > 54 && recent > 0 {
            "/resume 1    /chats    /model    /usage    /help"
        } else {
            "/chats   /model   /help"
        };
        lines[h - 2] = color(&clip(keys, w), DIM);
    }
    let size = foot.saturating_sub(3).min(w.saturating_sub(12) / 2).min(16);
    if size >= 4 {
        let pad = " ".repeat((w - size * 2 - 12) / 2);
        for (n, line) in crate::lunar::render(size, t, colors())
            .into_iter()
            .enumerate()
        {
            lines[1 + (foot - 1 - size) / 2 + n] = format!("{pad}{line}")
        }
    }
    lines
}

pub fn preview(w: usize, t: f32) {
    let w = w.clamp(16, 160);
    let rows = [
        ("Fix the sidebar spacing", "claude-code"),
        ("Add keyboard shortcuts", "codex"),
        ("Review the build", "devin"),
    ]
    .map(|(t, h)| json!({"title":t,"config":{"harness":h}}));
    for line in screen(w, 24, "~/Projects/demo", &rows, t) {
        println!("{line}")
    }
    println!(
        "{}\n{} {}\n{}\n{}",
        color(&"─".repeat(w), DIM),
        color("›", ACCENT),
        color(&clip("Ask Moon anything…", w - 2), DIM),
        color(&"─".repeat(w), DIM),
        color(
            &status(
                &json!({"harness":"claude-code","model":"claude-opus-4-8","reasoning":"high","access":"supervised"}),
                w
            ),
            ACCENT
        )
    );
}

struct Raw {
    home: bool,
}
impl Drop for Raw {
    fn drop(&mut self) {
        let mut out = io::stdout();
        if self.home {
            let _ = execute!(out, terminal::LeaveAlternateScreen);
        }
        let _ = execute!(out, crossterm::cursor::Show, DisableBracketedPaste);
        let _ = terminal::disable_raw_mode();
    }
}

pub fn prompt(config: &V, history: &[String], home: Option<&[V]>) -> Result<Option<String>> {
    let interactive = io::stdin().is_terminal()
        && io::stdout().is_terminal()
        && env::var_os("MOON_PLAIN").is_none();
    let (tw, th) = terminal::size().unwrap_or((80, 24));
    let splash = home.is_some() && interactive && th >= 13 && tw >= 28;
    let dir = directory();
    if let Some(rows) = home
        && !splash
    {
        println!("Moon  ·  {dir}\n{}", super::settings::label(config));
        chat::show(&rows[..rows.len().min(5)]);
        println!("/chats   /model   /usage   /help");
    }
    if !interactive || tw < 20 || th < 6 {
        return crate::line("\n› ");
    }
    let mut out = io::stdout();
    terminal::enable_raw_mode()?;
    let raw = Raw { home: splash };
    execute!(out, EnableBracketedPaste)?;
    let clock = std::time::Instant::now();
    let animated = splash && env::var_os("MOON_NO_ANIMATION").is_none();
    if splash {
        execute!(out, terminal::EnterAlternateScreen, Clear(ClearType::All))?;
    } else {
        write!(out, "\r\n\r\n\r\n\r\n")?;
        queue!(out, MoveUp(3))?;
    }
    let mut previous = Vec::<String>::new();
    let mut last_size = (0, 0);
    let mut buf = Vec::<char>::new();
    let mut pos = 0;
    let mut at = history.len();
    let mut draft = Vec::new();
    let mut exit = false;
    loop {
        let (tw, th) = terminal::size().unwrap_or((80, 24));
        let w = if splash {
            tw.saturating_sub(4).clamp(6, 120) as usize
        } else {
            width()
        };
        let x = tw.saturating_sub(w as u16) / 2;
        let y = th.saturating_sub(5);
        if splash {
            if last_size != (tw, th) {
                previous.clear();
                last_size = (tw, th);
                queue!(out, Clear(ClearType::All))?;
            }
            let t = if animated {
                clock.elapsed().as_secs_f32()
            } else {
                0.0
            };
            let lines = screen(w, y.saturating_sub(1) as usize, &dir, home.unwrap(), t);
            for (n, line) in lines.iter().enumerate() {
                if previous.get(n) != Some(line) {
                    queue!(
                        out,
                        crossterm::cursor::MoveTo(x, n as u16 + 1),
                        Clear(ClearType::UntilNewLine)
                    )?;
                    write!(out, "{line}")?;
                }
            }
            previous = lines;
        }

        let rule = color(&"─".repeat(w), DIM);
        let mut start = pos;
        let mut col = 0;
        while start > 0 {
            let n = buf[start - 1].width().unwrap_or(0).max(1);
            if col + n > w - 4 {
                break;
            }
            start -= 1;
            col += n
        }
        let rendered = if buf.is_empty() {
            color(&clip("Ask Moon anything…", w - 2), DIM)
        } else {
            let value: String = buf[start..]
                .iter()
                .take(w)
                .map(|&c| if c == '\n' { '↵' } else { c })
                .collect();
            clip(&value, w - 2)
        };
        if splash {
            for (offset, s) in [
                rule.clone(),
                format!("{} {rendered}", color("›", ACCENT)),
                rule,
                color(&status(config, w), DIM),
            ]
            .iter()
            .enumerate()
            {
                queue!(
                    out,
                    crossterm::cursor::MoveTo(x, y + offset as u16),
                    Clear(ClearType::UntilNewLine)
                )?;
                write!(out, "{s}")?;
            }
            execute!(out, crossterm::cursor::MoveTo(x + col as u16 + 2, y + 1))?;
            if animated && !event::poll(std::time::Duration::from_millis(100))? {
                continue;
            }
        } else {
            queue!(out, MoveToColumn(0), Clear(ClearType::FromCursorDown))?;
            write!(
                out,
                "{rule}\r\n{} {rendered}\r\n{rule}\r\n{}",
                color("›", ACCENT),
                color(&status(config, w), DIM)
            )?;
            execute!(out, MoveUp(2), MoveToColumn((col + 2) as u16))?;
        }
        let ev = event::read()?;
        if !splash {
            queue!(out, MoveUp(1), MoveToColumn(0))?;
        }
        match ev {
            Event::Paste(s) => {
                let paste = clean(&s).replace('\t', "    ");
                buf.splice(pos..pos, paste.chars());
                pos += paste.chars().count()
            }
            Event::Key(k) if k.kind != KeyEventKind::Release => {
                let ctrl = k.modifiers.contains(Mod::CONTROL);
                match k.code {
                    Key::Char('c' | 'd') if ctrl && buf.is_empty() => {
                        exit = true;
                        break;
                    }
                    Key::Char('c' | 'u') if ctrl => {
                        buf.clear();
                        pos = 0
                    }
                    Key::Esc => {
                        buf.clear();
                        pos = 0
                    }
                    Key::Enter if k.modifiers.intersects(Mod::SHIFT | Mod::ALT) => {
                        buf.insert(pos, '\n');
                        pos += 1
                    }
                    Key::Enter => break,
                    Key::Left => pos = pos.saturating_sub(1),
                    Key::Right => pos = (pos + 1).min(buf.len()),
                    Key::Home => pos = 0,
                    Key::End => pos = buf.len(),
                    Key::Backspace if pos > 0 => {
                        pos -= 1;
                        buf.remove(pos);
                    }
                    Key::Delete if pos < buf.len() => {
                        buf.remove(pos);
                    }
                    Key::Up | Key::Down => {
                        if at == history.len() {
                            draft = buf.clone()
                        }
                        at = if k.code == Key::Up {
                            at.saturating_sub(1)
                        } else {
                            (at + 1).min(history.len())
                        };
                        buf = if at == history.len() {
                            draft.clone()
                        } else {
                            history[at].chars().collect()
                        };
                        pos = buf.len()
                    }
                    Key::Char(c) if !ctrl && !c.is_control() => {
                        buf.insert(pos, c);
                        pos += 1
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
    if !splash {
        execute!(out, Clear(ClearType::FromCursorDown))?;
    }
    drop(raw);
    let s: String = buf.into_iter().collect();
    if !exit {
        write!(
            out,
            "{} {}\r\n",
            color("›", ACCENT),
            s.replace('\n', "\r\n")
        )?
    }
    Ok((!exit).then_some(s))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rows_fit_terminal() {
        for width in [16, 24, 40, 64, 80, 104] {
            let s = pair("  2   Moon 日本語 long chat title", "Claude Code", width);
            assert_eq!(s.width(), width);
            assert!(s.ends_with(&clip("Claude Code", width / 2)));
        }
    }
}
