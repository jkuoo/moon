use crate::{Context, Engine, INTERRUPT, Result, V, bail, clean, json, short, word};
use std::{
    env,
    io::{self, Write},
    sync::atomic::Ordering,
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

pub fn chats(e: &mut Engine, search: &str) -> Result<Vec<V>> {
    let mut rows = e.list("WatchChats", json!({}))?;
    let q = search.to_lowercase();
    rows.retain(|c| {
        ["title", "cwd", "id"]
            .iter()
            .any(|k| word(c, k).to_lowercase().contains(&q))
    });
    rows.sort_by(|a, b| last_time(b).cmp(last_time(a)));
    Ok(rows)
}

fn last_time(c: &V) -> &str {
    c["lastMessageAt"].as_str().unwrap_or(word(c, "createdAt"))
}
pub fn title(c: &V) -> String {
    let t = word(c, "title");
    if t.trim().is_empty() {
        "Untitled chat".into()
    } else {
        short(t, 64)
    }
}
pub fn show(rows: &[V]) {
    if rows.is_empty() {
        println!("No matching Moon chats.");
        return;
    }
    for (i, c) in rows.iter().enumerate() {
        let tag = if c["archived"] == true {
            " [archived]"
        } else if c["parentChatId"].is_string() {
            " [child]"
        } else {
            ""
        };
        println!(
            "  {:>2}  {}  {}  {}{}  ·  {}",
            i + 1,
            short(word(c, "id"), 8).trim_end_matches('…'),
            last_time(c).get(..10).unwrap_or(""),
            title(c),
            tag,
            clean(word(&c["config"], "harness"))
        );
    }
}
pub fn resolve<'a>(rows: &'a [V], q: &str) -> Result<&'a V> {
    if let Some(row) = rows.iter().find(|r| r["id"] == q) {
        return Ok(row);
    }
    if let Ok(n) = q.parse::<usize>()
        && n > 0
        && let Some(r) = rows.get(n - 1)
    {
        return Ok(r);
    }
    let mut matches = rows
        .iter()
        .filter(|r| word(r, "id").starts_with(q) || word(r, "title").eq_ignore_ascii_case(q));
    let c = matches.next().context("Chat not found. Try /chats.")?;
    if matches.next().is_some() {
        bail!("Ambiguous chat. Use a longer ID.")
    }
    Ok(c)
}
pub fn current(e: &mut Engine, id: &str) -> Result<V> {
    e.list("WatchChats", json!({}))?
        .into_iter()
        .find(|c| c["id"] == id)
        .context("Chat unavailable. Use /chats to refresh.")
}

pub fn create(e: &mut Engine, cfg: &V) -> Result<String> {
    let id = Uuid::new_v4().to_string();
    let cwd = env::current_dir()?;
    let device = e.call("LocalDevice", json!({}))?;
    let mut params =
        json!({"op":"createChat","chatId":id,"deviceId":device["deviceId"],"cwd":cwd,"config":cfg});
    for s in e.list("WatchSpaces", json!({}))? {
        if s["deviceId"] == device["deviceId"]
            && s["archived"] != true
            && std::path::Path::new(word(&s, "path")) == cwd
        {
            params["spaceId"] = s["id"].clone();
            break;
        }
    }
    e.call("Mutate", params)?;
    Ok(id)
}

pub fn session(e: &mut Engine, id: &str) -> Result<V> {
    Ok(e.list("WatchSessions", json!({}))?
        .into_iter()
        .find(|s| s["chatId"] == id)
        .unwrap_or(V::Null))
}
fn transcript(e: &mut Engine, id: &str, limit: usize) -> Result<Vec<V>> {
    let mut snapshot = e.call(
        "WatchDocMessages",
        json!({"chatId":id,"window":{"limit":limit}}),
    )?;
    serde_json::from_value(snapshot["reset"].take()).context("Moon did not return the chat history")
}
fn text(m: &V) -> String {
    let parts = m["parts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| match word(p, "kind") {
            "text" => p["text"].as_str(),
            "error" => p["message"].as_str(),
            _ => None,
        })
        .collect::<Vec<_>>();
    clean(&parts.join("\n"))
}
pub fn history(e: &mut Engine, id: &str, limit: usize) -> Result<()> {
    for m in transcript(e, id, limit)? {
        let t = text(&m);
        if !t.is_empty() {
            println!(
                "\n{}  {}",
                if m["role"] == "user" { "You" } else { "Moon" },
                t
            )
        }
    }
    Ok(())
}
fn pending(messages: &[V]) -> Option<&V> {
    messages.iter().rev().find(|m| m["role"] == "assistant")?["parts"]
        .as_array()?
        .iter()
        .rev()
        .find(|p| p["kind"] == "input" && p["resolved"] != true)
}
fn question(input: &V) {
    for q in input["questions"].as_array().into_iter().flatten() {
        for key in ["header", "question", "note"] {
            if let Some(s) = q[key].as_str() {
                println!("{}", clean(s))
            }
        }
        if let Some(options) = q["options"].as_array() {
            for opt in options {
                println!("  • {}", clean(opt.as_str().unwrap_or("")))
            }
        }
    }
    println!("Respond in Moon, or use /answer LABEL for a single choice.");
}
pub fn answer(e: &mut Engine, id: &str, choice: &str) -> Result<()> {
    let entries = transcript(e, id, 20)?;
    let input = pending(&entries).context("No pending question")?;
    question(input);
    let questions = input["questions"].as_array().context("Respond in Moon")?;
    if questions.len() != 1 || questions[0]["multiSelect"] == true {
        bail!("Respond to this form in Moon.")
    }
    let q = &questions[0];
    let label = q["options"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(V::as_str)
        .find(|s| s.eq_ignore_ascii_case(choice))
        .context("Choose one of the listed labels.")?;
    // Never carry an approval from a stale prompt over to a different request.
    if !crate::confirm(&format!("Respond with {}?", clean(label)))? {
        return Ok(());
    }
    let baseline = session(e, id)?;
    e.command(id,json!({"kind":"respondInput","requestId":input["requestId"],"answers":[{"questionId":q["id"],"labels":[label]}]}))?;
    follow(e, id, baseline, None)
}

pub fn send(e: &mut Engine, id: &str, prompt: &str, queue: bool) -> Result<()> {
    let c = current(e, id)?;
    if c["archived"] == true {
        bail!("Unarchive this chat in Moon before sending.")
    }
    let cfg = &c["config"];
    let before = session(e, id)?;
    if before["status"] == "awaitingInput" {
        bail!("This chat needs input. Type /watch to review the request before replying.")
    }
    if before["status"] == "working" {
        if !queue {
            bail!("This chat is running. Use /queue MESSAGE, /watch or /stop.")
        }
        e.call(
            "QueueMessage",
            json!({"chatId":id,"text":prompt,"holdForTurnEnd":true}),
        )?;
        println!("Queued in Moon.");
        return Ok(());
    }
    let msg = Uuid::new_v4().to_string();
    let mut req = json!({"prompt":prompt,"harness":cfg["harness"],"model":cfg["model"],"modelOptions":cfg["modelOptions"],
        "reasoning":cfg["reasoning"],"cwd":word(&c,"cwd"),"sandbox":"workspace-write","autoApprove":false,"resume":null});
    for key in ["access", "plan"] {
        if let Some(v) = cfg.get(key) {
            req[key] = v.clone()
        }
    }
    e.command(id, json!({"kind":"run","messageId":msg,"request":req}))?;
    follow(e, id, before, Some(&msg))
}

// Read a bounded tail of the authoritative transcript. No local conversation
// cache, no replay of prompts after transport errors, and no tool payload dumps.
pub fn follow(e: &mut Engine, id: &str, baseline: V, message: Option<&str>) -> Result<()> {
    let start = Instant::now();
    let mut printed = String::new();
    let mut active = false;
    let mut last_tool = String::new();
    INTERRUPT.store(false, Ordering::SeqCst);
    loop {
        if INTERRUPT.swap(false, Ordering::SeqCst) {
            println!("\nDetached. The chat continues in Moon. Use /stop to interrupt it.");
            return Ok(());
        }
        let live = session(e, id)?;
        let history = transcript(e, id, 12)?;
        let state = word(&live, "status");
        active |= state == "working" || (live != baseline && live != V::Null);
        let from = message
            .and_then(|mid| history.iter().position(|m| m["id"] == mid))
            .map(|i| i + 1);
        let start_at = from.unwrap_or_else(|| {
            history
                .iter()
                .rposition(|m| m["role"] == "user")
                .map_or(0, |i| i + 1)
        });
        let items = &history[start_at..];
        if active || from.is_some() || (message.is_none() && baseline.is_null()) {
            let mut reply = String::new();
            for m in items.iter().filter(|m| m["role"] == "assistant") {
                for p in m["parts"].as_array().into_iter().flatten() {
                    if p["kind"] == "tool"
                        && !p["resolved"].as_bool().unwrap_or(false)
                        && p["id"] != last_tool
                    {
                        last_tool = word(p, "id").to_owned();
                        eprintln!(
                            "  · {}",
                            short(p["call"]["name"].as_str().unwrap_or("Using a tool"), 60)
                        );
                    }
                }
                let t = text(m);
                if !t.is_empty() {
                    if !reply.is_empty() {
                        reply.push('\n')
                    }
                    reply.push_str(&t)
                }
            }
            if let Some(tail) = reply.strip_prefix(&printed) {
                print!("{tail}");
                io::stdout().flush()?;
            } else if !reply.is_empty() {
                print!("\n{reply}");
                io::stdout().flush()?;
            }
            printed = reply;
            if state == "awaitingInput" {
                println!();
                if let Some(input) = pending(&history) {
                    question(input)
                } else {
                    println!("Check Moon for a pending request.")
                }
                return Ok(());
            }
            let done = items.iter().any(|m| {
                m["role"] == "assistant" && matches!(word(m, "status"), "complete" | "aborted")
            });
            if state != "working" && (active || done || message.is_none() && baseline.is_null()) {
                println!();
                if state == "errored" {
                    bail!("The turn failed. Check the conversation in Moon.")
                }
                return Ok(());
            }
        }
        if !active && start.elapsed() > Duration::from_secs(25) {
            bail!("No new turn appeared. Check /history before retrying.")
        }
        thread::sleep(Duration::from_millis(320));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resume_rejects_ambiguous_titles_and_prefixes() {
        let chats = [
            json!({"id":"abc-1","title":"Build"}),
            json!({"id":"abc-2","title":"Build"}),
        ];
        assert!(resolve(&chats, "Build").is_err());
        assert!(resolve(&chats, "abc").is_err());
        assert_eq!(resolve(&chats, "2").unwrap()["id"], "abc-2");
        assert_eq!(resolve(&chats, "abc-1").unwrap()["id"], "abc-1");
    }

    #[test]
    fn terminal_excludes_private_reasoning_and_control_sequences() {
        let entry = json!({"parts":[{"kind":"reasoning","text":"internal"},{"kind":"text","text":"hello\u{1b}[2J"},{"kind":"tool","output":"unrelated"}]});
        assert_eq!(text(&entry), "hello[2J");
    }
}
