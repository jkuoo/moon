//! Inline prompt. Keep scrollback intact. History lives only for this process.
use crate::{Result, V, chat, clean, json, word};
use crossterm::{
    cursor::{Hide, MoveTo, MoveToColumn, MoveUp},
    event::{
        self, DisableBracketedPaste, EnableBracketedPaste, Event, KeyCode as Key, KeyEventKind,
        KeyModifiers as Mod,
    },
    execute, queue,
    terminal::{self, BeginSynchronizedUpdate, Clear, ClearType, EndSynchronizedUpdate},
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
    let style = preference();
    if style == "off" {
        return String::new();
    }
    if style == "minimal" {
        return clip(
            &clean(c["model"].as_str().unwrap_or(provider(word(c, "harness")))),
            w,
        );
    }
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

fn moon_size(w: usize, foot: usize) -> usize {
    foot.saturating_sub(2).min(w.saturating_sub(12) / 2).min(40)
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
    let combined = w >= 42 && recent > 0;
    let foot = h.saturating_sub(recent + if combined || recent == 0 { 1 } else { 2 });
    let keys = if w >= 64 && recent > 0 {
        "/resume 1    /chats    /model    /usage    /help"
    } else {
        "/chats   /model   /help"
    };
    if recent > 0 {
        let heading = if combined {
            format!("Recent chats{:>pad$}", keys, pad = w - 12)
        } else {
            "Recent chats".to_string()
        };
        lines[foot] = color(&heading, DIM);
        for (n, c) in rows.iter().take(recent).enumerate() {
            let left = format!("  {}   {}", n + 1, chat::title(c));
            let name = clean(provider(word(&c["config"], "harness")));
            lines[foot + n + 1] = pair(&left, &name, w)
        }
    }
    if h >= 4 && !combined {
        lines[h - 1] = color(&clip(keys, w), DIM);
    }
    let size = moon_size(w, foot);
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

// Keep the hardware cursor hidden on the welcome screen. A stationary caret
// in the prompt avoids flashing the cursor along the left edge of the art.
fn with_caret(text: &str, pos: usize) -> String {
    let mut chars = text.chars();
    let left: String = chars.by_ref().take(pos).collect();
    let cursor = chars.next().unwrap_or(' ');
    format!("{left}\x1b[7m{cursor}\x1b[27m{}", chars.as_str())
}

#[derive(Default)]
struct Welcome {
    size: (u16, u16),
    lines: Vec<String>,
}

impl Welcome {
    // Every animated row has a fixed width including blank dots. Overwrite it
    // in place, without erasing it first or touching the editor during a tick.
    fn update(&mut self, size: (u16, u16), x: u16, lines: Vec<String>) -> io::Result<Vec<u8>> {
        let resized = self.size != size;
        if !resized && self.lines == lines {
            return Ok(Vec::new());
        }
        let mut frame = Vec::new();
        queue!(frame, BeginSynchronizedUpdate, Hide)?;
        if resized {
            queue!(frame, Clear(ClearType::All))?;
        }
        for (i, line) in lines.iter().enumerate() {
            if !line.is_empty() && (resized || self.lines.get(i) != Some(line)) {
                let trimmed = line.trim_start_matches(' ');
                let skip = line.len() - trimmed.len();
                // Leading spaces inside the moon can change as stars pulse.
                // Always include them, skipping only the shared outer padding.
                let prev = self
                    .lines
                    .get(i)
                    .map_or(0, |s| s.len() - s.trim_start_matches(' ').len());
                let skip = if resized { skip } else { skip.min(prev) };
                queue!(frame, MoveTo(x + skip as u16, i as u16 + 1))?;
                frame.extend_from_slice(&line.as_bytes()[skip..]);
            }
        }
        queue!(frame, EndSynchronizedUpdate)?;
        self.lines = lines;
        self.size = size;
        Ok(frame)
    }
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
            crate::lunar::release();
            let _ = execute!(
                out,
                event::DisableFocusChange,
                terminal::LeaveAlternateScreen
            );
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
    let mut focused = true;
    let animated = splash && env::var_os("MOON_NO_ANIMATION").is_none();
    if splash {
        execute!(
            out,
            terminal::EnterAlternateScreen,
            Hide,
            event::EnableFocusChange
        )?;
    } else {
        write!(out, "\r\n\r\n\r\n\r\n")?;
        queue!(out, MoveUp(3))?;
    }
    let mut welcome = Welcome::default();
    let mut buf = Vec::<char>::new();
    let mut pos = 0;
    let mut at = history.len();
    let mut draft = Vec::new();
    let mut exit = false;
    loop {
        let (tw, th) = terminal::size().unwrap_or((80, 24));
        if splash && (tw < 10 || th < 7) {
            welcome = Welcome::default();
            if let Event::Key(k) = event::read()?
                && k.modifiers.contains(Mod::CONTROL)
                && matches!(k.code, Key::Char('c' | 'd'))
            {
                exit = true;
                break;
            }
            continue;
        }
        let w = if splash {
            tw.saturating_sub(4).clamp(6, 120) as usize
        } else {
            width()
        };
        let x = tw.saturating_sub(w as u16) / 2;
        let y = th.saturating_sub(5);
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
        let mut rendered = if buf.is_empty() {
            clip("Ask Moon anything…", w - 2)
        } else {
            let value: String = buf[start..]
                .iter()
                .take(w)
                .map(|&c| if c == '\n' { '↵' } else { c })
                .collect();
            clip(&value, w - 2)
        };
        let padding = (w - 2).saturating_sub(rendered.width());
        if splash {
            rendered.push_str(&" ".repeat(padding));
            rendered = with_caret(&rendered, pos - start);
        }
        if buf.is_empty() {
            rendered = color(&rendered, DIM);
        }
        if splash {
            let t = if animated {
                clock.elapsed().as_secs_f32()
            } else {
                0.0
            };
            let mut lines = screen(w, (y - 1) as usize, &dir, home.unwrap(), t);
            lines.extend([
                rule.clone(),
                format!("{} {rendered}", color("›", ACCENT)),
                rule,
                color(&status(config, w), DIM),
            ]);
            let frame = welcome.update((tw, th), x, lines)?;
            if !frame.is_empty() {
                out.write_all(&frame)?;
                out.flush()?;
            }
            if animated && focused && !event::poll(std::time::Duration::from_millis(66))? {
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
            Event::FocusLost => focused = false,
            Event::FocusGained => focused = true,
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

    #[test]
    fn larger_moon_fits_with_and_without_recent_chats() {
        let chats = vec![json!({"title":"Sample"}); 3];
        for (w, h) in [(24, 7), (38, 18), (42, 18), (64, 18), (86, 24), (120, 55)] {
            for count in 0..=3 {
                let lines = screen(w, h, "demo", &chats[..count], 0.);
                assert_eq!(lines.len(), h);
                let art = lines
                    .iter()
                    .filter(|l| l.chars().any(|c| ('\u{2800}'..='\u{28ff}').contains(&c)))
                    .count();
                assert!(art >= 4);
                assert!(art * 2 + 12 <= w);
                if (w, h) == (86, 24) {
                    assert!(art >= 18);
                }
                if h > 40 {
                    assert_eq!(art, 40);
                }
                for line in lines {
                    let mut escaped = false;
                    let text: String = line
                        .chars()
                        .filter(|&c| {
                            if escaped {
                                escaped = c != 'm';
                                false
                            } else {
                                escaped = c == '\x1b';
                                !escaped
                            }
                        })
                        .collect();
                    assert!(text.width() <= w);
                }
            }
        }
    }

    #[test]
    fn animation_only_overwrites_changed_rows_with_cursor_hidden() {
        let mut home = Welcome::default();
        let draw = |art: &str| vec!["Moon".into(), art.into(), "Editor".into()];
        let first = home.update((80, 24), 2, draw("    *")).unwrap();
        assert!(!first.is_empty());
        assert!(home.update((80, 24), 2, draw("    *")).unwrap().is_empty());
        let delta = String::from_utf8(home.update((80, 24), 2, draw("     ")).unwrap()).unwrap();
        assert!(delta.starts_with("\x1b[?2026h\x1b[?25l"));
        assert!(delta.ends_with(" \x1b[?2026l"));
        for unwanted in [
            "\x1b[?25h",
            "\x1b[2J",
            "\x1b[K",
            "Editor",
            "Moon",
            "\r",
            "\n",
        ] {
            assert!(!delta.contains(unwanted));
        }
        let resize = String::from_utf8(home.update((70, 22), 2, draw("     ")).unwrap()).unwrap();
        assert!(resize.contains("Editor"));
    }

    #[test]
    fn drawn_caret_preserves_prompt_text() {
        assert_eq!(with_caret("試x  ", 1), "試\x1b[7mx\x1b[27m  ");
        assert_eq!(with_caret("abc ", 3), "abc\x1b[7m \x1b[27m");
    }
}

pub fn fuzzy(text: &str, query: &str) -> Option<usize> {
    let query = query.to_lowercase();
    let text = text.to_lowercase();
    if let Some(pos) = text.find(&query) {
        return Some(pos);
    }
    let mut q = query.chars().peekable();
    let mut score = 1000;
    for (i, c) in text.chars().enumerate() {
        if Some(&c) == q.peek() {
            q.next();
            score += i;
        }
        if q.peek().is_none() {
            return Some(score);
        }
    }
    None
}

pub fn choose(title: &str, labels: &[String]) -> Result<Option<usize>> {
    if labels.is_empty() {
        return Ok(None);
    }
    if !io::stdin().is_terminal()
        || !io::stdout().is_terminal()
        || env::var_os("MOON_PLAIN").is_some()
    {
        for (i, l) in labels.iter().enumerate() {
            println!("  {}  {}", i + 1, crate::short(l, 120))
        }
        return crate::pick(title, labels.len());
    }
    let mut out = io::stdout();
    terminal::enable_raw_mode()?;
    let _raw = Raw { home: true };
    execute!(
        out,
        terminal::EnterAlternateScreen,
        Hide,
        EnableBracketedPaste
    )?;
    let mut q = String::new();
    let mut row = 0usize;
    loop {
        let (w, h) = terminal::size().unwrap_or((80, 24));
        let w = w.saturating_sub(3) as usize;
        let page = h.saturating_sub(5).max(1) as usize;
        let mut matches: Vec<_> = labels
            .iter()
            .enumerate()
            .filter_map(|(i, text)| fuzzy(text, &q).map(|s| (s, i)))
            .collect();
        matches.sort_unstable();
        row = row.min(matches.len().saturating_sub(1));
        let mut frame = Vec::new();
        queue!(
            frame,
            BeginSynchronizedUpdate,
            Clear(ClearType::All),
            MoveTo(1, 0)
        )?;
        write!(
            frame,
            "{}",
            color(&clip(&format!("{title}  ›  {q}"), w), ACCENT)
        )?;
        let first = row.saturating_sub(page - 1);
        for (n, &(_, i)) in matches.iter().skip(first).take(page).enumerate() {
            queue!(frame, MoveTo(1, n as u16 + 2))?;
            let text = clip(&crate::short(&labels[i], w), w.saturating_sub(2));
            if first + n == row {
                write!(frame, "{}", color(&format!("› {text}"), ACCENT))?
            } else {
                write!(frame, "  {text}")?
            }
        }
        queue!(frame, MoveTo(1, h.saturating_sub(2)))?;
        write!(
            frame,
            "{}",
            clip(
                &format!(
                    "{} matches  ·  Type to filter   ↑↓ select   Enter open   Esc cancel",
                    matches.len()
                ),
                w
            )
        )?;
        queue!(frame, EndSynchronizedUpdate)?;
        out.write_all(&frame)?;
        out.flush()?;
        match event::read()? {
            Event::Key(k) if k.kind != KeyEventKind::Release => match k.code {
                Key::Esc => return Ok(None),
                Key::Char('c') if k.modifiers.contains(Mod::CONTROL) => return Ok(None),
                Key::Enter if !matches.is_empty() => return Ok(Some(matches[row].1)),
                Key::Up => row = row.saturating_sub(1),
                Key::Down => row += 1,
                Key::PageUp => row = row.saturating_sub(page),
                Key::PageDown => row += page,
                Key::Backspace => {
                    q.pop();
                    row = 0
                }
                Key::Char(c) if !c.is_control() => {
                    q.push(c);
                    row = 0
                }
                _ => {}
            },
            Event::Paste(s) => {
                q.push_str(&crate::short(&s, 150));
                row = 0
            }
            _ => {}
        }
    }
}

pub fn preference() -> String {
    mode().lock().unwrap().clone()
}
fn mode() -> &'static std::sync::Mutex<String> {
    static MODE: std::sync::OnceLock<std::sync::Mutex<String>> = std::sync::OnceLock::new();
    MODE.get_or_init(|| {
        std::sync::Mutex::new(
            crate::engine::data()
                .ok()
                .and_then(|d| std::fs::read_to_string(d.join("cli-status.txt")).ok())
                .filter(|s| matches!(s.as_str(), "minimal" | "off"))
                .unwrap_or_else(|| "full".to_owned()),
        )
    })
}
pub fn set_status(value: &str) -> Result<()> {
    if !matches!(value, "full" | "minimal" | "off") {
        anyhow::bail!("Choose /status full, minimal or off")
    }
    std::fs::write(crate::engine::data()?.join("cli-status.txt"), value)?;
    *mode().lock().unwrap() = value.into();
    Ok(())
}

#[test]
fn fuzzy_search_matches_in_order() {
    assert!(fuzzy("Fix sidebar spacing", "fxsp").is_some());
    assert!(fuzzy("Fix sidebar spacing", "SpacIng") < fuzzy("Fix sidebar spacing", "fxsp"));
    assert!(fuzzy("abc", "acb").is_none());
}
