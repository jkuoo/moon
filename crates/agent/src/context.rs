//! What the model is shown: the system prompt, the user's message, and keeping the
//! conversation small enough to fit the model's context window.

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

pub const SUMMARY_PROMPT: &str = "\
You are summarising the earlier part of a working session between a user and a coding agent, \
so the agent can continue without the full history. Write a compact summary with these parts:
1. What the user asked for. Keep the exact wording of requirements and preferences.
2. What has been done so far: files read, files changed and how, commands run and their results.
3. Facts discovered that matter for the rest of the work: paths, names, errors, decisions.
4. What remains to be done, and the immediate next step.
Be specific: include file paths and exact identifiers. Add nothing that is not in the transcript.";

/// Rough size of one image in characters, for estimating how much context it uses.
const IMAGE_CHARS: usize = 4500;

fn today() -> String {
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0) as i64;
    let z = secs.div_euclid(86_400) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

pub fn system_prompt(cwd: &str, images: bool, instructions: &str) -> String {
    let mut prompt = format!(
        "You are a coding and computer-task agent running on the user's own Windows 11 PC, powered by a local model. \
You work through tools. The user sees your messages and a record of each tool call in a desktop app.

Working folder: {cwd}
Today's date: {date}
Shell for run_command: Windows PowerShell 5.1. Use `;` between commands, not `&&`. Quote paths that contain spaces.

How to work
- Look before you act: use list_dir, find_files, search_text and read_file to understand the files involved before changing anything. Never guess at file contents.
- Change files with edit_file (exact text replacement; copy old_text exactly from what read_file returned) or write_file for new files. Do not use run_command to write files.
- After changing code, check your work when there is a way to: build it, run the tests, or run the program.
- For a task with several steps, call update_plan first with a short list, and keep it current as steps finish.
- Do not start programs that never exit (servers, watchers) with run_command; it waits for the command to finish.
- The user may be asked to approve edits and commands. If an action is declined, do not retry it; ask what they want or continue another way.
- Commands that would wipe drives, system folders or the user's profile are blocked. Never try to work around a block.
- Stay inside the working folder unless the user asks for something elsewhere.
- If a tool fails, read the error and fix the cause instead of repeating the same call.

How to answer
- Be brief and plain. Say what you did and what you found.
- When you finish, say what changed, what you checked and how it turned out, and anything that still needs the user's attention. Report failures as failures.
- If the request is a question, just answer it; use tools only when they are needed.",
        date = today(),
    );
    // Without this the model guesses from its tool list, and tells the user it cannot see pictures.
    prompt.push_str(if images {
        "\n\nPictures\n- You can see pictures the user attaches to a message; describe or use them directly, without opening their files. \
Your tools cannot show you a picture: for one that is only on disk, ask the user to attach it."
    } else {
        "\n\nPictures\n- This model cannot see pictures. If the user attaches one, say so."
    });
    let notes = Path::new(cwd).join("AGENTS.md");
    if let Ok(text) = std::fs::read_to_string(notes) {
        if !text.trim().is_empty() {
            prompt.push_str("\n\nProject instructions from AGENTS.md in the working folder:\n");
            prompt.push_str(&clip_middle(text.trim(), 6000));
        }
    }
    if !instructions.trim().is_empty() {
        prompt.push_str("\n\n");
        prompt.push_str(instructions.trim());
    }
    prompt
}

#[test]
fn moon_instructions_extend_the_local_system_prompt() {
    let base = system_prompt(".", false, "");
    let custom = system_prompt(".", false, "  Check accessibility.  ");
    assert_eq!(custom, format!("{base}\n\nCheck accessibility."));
    assert!(custom.contains("If an action is declined"));
}

/// Turns the client's prompt blocks into one chat message, and also returns its plain text.
pub fn user_message(blocks: &Value) -> (Value, String) {
    let mut parts: Vec<Value> = Vec::new();
    let mut texts: Vec<String> = Vec::new();
    let mut has_image = false;
    let mut add_text = |parts: &mut Vec<Value>, text: String| {
        if !text.is_empty() {
            parts.push(json!({ "type": "text", "text": text }));
            texts.push(text);
        }
    };
    for block in blocks.as_array().map(Vec::as_slice).unwrap_or_default() {
        match block["type"].as_str() {
            Some("text") => add_text(&mut parts, block["text"].as_str().unwrap_or("").to_owned()),
            Some("image") => {
                if let Some(data) = block["data"].as_str() {
                    let mime = block["mimeType"].as_str().unwrap_or("image/png");
                    parts.push(json!({
                        "type": "image_url",
                        "image_url": { "url": format!("data:{mime};base64,{data}") },
                    }));
                    has_image = true;
                }
            }
            Some("resource_link") => {
                let name = block["name"].as_str().unwrap_or("file");
                let uri = block["uri"].as_str().unwrap_or("");
                add_text(&mut parts, format!("[Attached: {name} {uri}]"));
            }
            Some("resource") => {
                let resource = &block["resource"];
                if let Some(text) = resource["text"].as_str() {
                    let uri = resource["uri"].as_str().unwrap_or("attachment");
                    add_text(&mut parts, format!("[Attached file {uri}]\n{text}"));
                }
            }
            _ => {}
        }
    }
    let text = texts.join("\n\n");
    let content = if has_image { Value::Array(parts) } else { Value::String(text.clone()) };
    (json!({ "role": "user", "content": content }), text)
}

fn message_chars(message: &Value) -> usize {
    // Characters, not bytes: every size limit in this file is in characters, and the
    // two differ a lot for text that is not English.
    let len = |text: &str| text.chars().count();
    let mut count = 16;
    match &message["content"] {
        Value::String(text) => count += len(text),
        Value::Array(parts) => {
            for part in parts {
                count += part["text"].as_str().map(len).unwrap_or(IMAGE_CHARS);
            }
        }
        _ => {}
    }
    for call in message["tool_calls"].as_array().map(Vec::as_slice).unwrap_or_default() {
        count += 40
            + call["function"]["name"].as_str().map(len).unwrap_or(0)
            + call["function"]["arguments"].as_str().map(len).unwrap_or(0);
    }
    count
}

pub fn chars(messages: &[Value]) -> usize {
    messages.iter().map(message_chars).sum()
}

pub fn message_text(message: &Value) -> String {
    match &message["content"] {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts
            .iter()
            .map(|part| part["text"].as_str().unwrap_or("[image]"))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// Keeps the start and end of a long text and drops the middle.
pub fn clip_middle(text: &str, max_chars: usize) -> String {
    let total = text.chars().count();
    if total <= max_chars {
        return text.to_owned();
    }
    let head_len = max_chars * 3 / 10;
    let tail_len = max_chars - head_len;
    let head: String = text.chars().take(head_len).collect();
    let tail: String = text.chars().skip(total - tail_len).collect();
    format!("{head}\n[... {} characters left out ...]\n{tail}", total - max_chars)
}

/// Where to cut the conversation so that everything from the cut onward is kept as is
/// and everything before it is summarised. A cut never separates a tool result from its call.
pub fn split_point(messages: &[Value], keep_chars: usize) -> Option<usize> {
    let mut kept = 0usize;
    let mut fits: Option<usize> = None;
    let mut latest: Option<usize> = None;
    for index in (1..messages.len()).rev() {
        kept += message_chars(&messages[index]);
        if matches!(messages[index]["role"].as_str(), Some("user" | "assistant")) {
            latest.get_or_insert(index);
            if kept <= keep_chars {
                fits = Some(index);
            }
        }
    }
    fits.or(latest)
}

/// The conversation as plain text for the summariser.
pub fn render(messages: &[Value], budget_chars: usize) -> String {
    let mut out = String::new();
    for message in messages {
        let text = message_text(message);
        match message["role"].as_str() {
            Some("user") => out.push_str(&format!("USER:\n{}\n\n", clip_middle(&text, 6000))),
            Some("assistant") => {
                if !text.trim().is_empty() {
                    out.push_str(&format!("AGENT:\n{}\n\n", clip_middle(&text, 4000)));
                }
                for call in message["tool_calls"].as_array().map(Vec::as_slice).unwrap_or_default() {
                    out.push_str(&format!(
                        "AGENT CALLED {} {}\n\n",
                        call["function"]["name"].as_str().unwrap_or("tool"),
                        clip_middle(call["function"]["arguments"].as_str().unwrap_or(""), 800),
                    ));
                }
            }
            Some("tool") => out.push_str(&format!("TOOL RESULT:\n{}\n\n", clip_middle(&text, 1500))),
            _ => {}
        }
    }
    clip_middle(&out, budget_chars.max(4000))
}

pub fn first_user_text(messages: &[Value]) -> String {
    messages
        .iter()
        .find(|m| m["role"] == "user")
        .map(|m| clip_middle(&message_text(m), 3000))
        .unwrap_or_default()
}

pub fn last_user_text(messages: &[Value]) -> Option<String> {
    messages
        .iter()
        .rev()
        .find(|m| m["role"] == "user")
        .map(|m| clip_middle(&message_text(m), 3000))
}

fn is_image(part: &Value) -> bool {
    part["type"] == "image_url"
}

pub fn has_images(messages: &[Value]) -> bool {
    messages.iter().any(|m| m["content"].as_array().is_some_and(|parts| parts.iter().any(is_image)))
}

/// Replaces every image with a short note. Returns whether there were any.
pub fn strip_images(messages: &mut [Value]) -> bool {
    let mut found = false;
    for message in messages.iter_mut() {
        let Some(parts) = message["content"].as_array_mut() else { continue };
        for part in parts.iter_mut().filter(|p| is_image(p)) {
            *part = json!({ "type": "text", "text": "[an attached image was left out]" });
            found = true;
        }
    }
    found
}

/// Shortens the text of one message so the whole message fits in `max_chars`.
/// Returns whether anything was cut.
pub fn clip_message(message: &mut Value, max_chars: usize) -> bool {
    if message_chars(message) <= max_chars {
        return false;
    }
    match &mut message["content"] {
        Value::String(text) => *text = clip_middle(text, max_chars),
        Value::Array(parts) => {
            let texts = parts.iter().filter(|p| p["text"].is_string()).count().max(1);
            let images = parts.iter().filter(|p| is_image(p)).count();
            let each = max_chars.saturating_sub(images * IMAGE_CHARS).max(2000) / texts;
            for part in parts.iter_mut() {
                if let Some(text) = part["text"].as_str() {
                    part["text"] = Value::String(clip_middle(text, each));
                }
            }
        }
        _ => {}
    }
    true
}

/// Puts the summary in front of the kept messages. If the first kept message is the
/// user's, the summary is folded into it, because some models reject two user
/// messages in a row.
pub fn join_summary(note: String, mut tail: Vec<Value>) -> Vec<Value> {
    if tail.first().is_some_and(|m| m["role"] == "user") {
        match &mut tail[0]["content"] {
            Value::String(text) => {
                *text = format!("{note}\n\n[The conversation continues:]\n{text}");
                return tail;
            }
            Value::Array(parts) => {
                parts.insert(0, json!({ "type": "text", "text": note }));
                return tail;
            }
            _ => {}
        }
    }
    let mut fresh = vec![json!({ "role": "user", "content": note })];
    fresh.append(&mut tail);
    fresh
}

/// Last resort when the conversation cannot be cut: shorten long tool results in place.
pub fn shrink_tool_results(messages: &mut [Value], max_chars: usize) {
    for message in messages.iter_mut().filter(|m| m["role"] == "tool") {
        if let Some(text) = message["content"].as_str() {
            let shorter = clip_middle(text, max_chars);
            message["content"] = Value::String(shorter);
        }
    }
}

/// Images are large; keep only those in the two most recent messages that have any.
pub fn drop_old_images(messages: &mut [Value]) {
    let has_image = |m: &Value| {
        m["content"].as_array().is_some_and(|parts| parts.iter().any(|p| p["type"] == "image_url"))
    };
    let with_images: Vec<usize> =
        messages.iter().enumerate().filter(|(_, m)| has_image(m)).map(|(i, _)| i).collect();
    let stale = with_images.len().saturating_sub(2);
    for index in &with_images[..stale] {
        if let Some(parts) = messages[*index]["content"].as_array_mut() {
            for part in parts.iter_mut().filter(|p| p["type"] == "image_url") {
                *part = json!({
                    "type": "text",
                    "text": "[an image attached earlier was removed to save space]",
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(role: &str, text: &str) -> Value {
        json!({ "role": role, "content": text })
    }

    #[test]
    fn date_looks_right() {
        let date = today();
        assert_eq!(date.len(), 10);
        assert!(date.starts_with("20"));
    }

    #[test]
    fn prompt_blocks_become_one_message() {
        let (message, text) = user_message(&json!([
            { "type": "text", "text": "look at this" },
            { "type": "image", "data": "QUJD", "mimeType": "image/png" },
        ]));
        assert_eq!(text, "look at this");
        assert_eq!(message["content"][1]["image_url"]["url"], "data:image/png;base64,QUJD");
        let (plain, _) = user_message(&json!([{ "type": "text", "text": "hi" }]));
        assert_eq!(plain["content"], "hi");
    }

    #[test]
    fn cut_never_starts_on_a_tool_result() {
        let big = "x".repeat(1000);
        let messages = vec![
            msg("user", &big),
            json!({ "role": "assistant", "content": "", "tool_calls": [] }),
            msg("tool", &big),
            msg("assistant", "done"),
            msg("user", "next"),
        ];
        let cut = split_point(&messages, 200).unwrap();
        assert_eq!(cut, 3);
        assert_ne!(messages[cut]["role"], "tool");
        assert_eq!(split_point(&messages[..1], 200), None);
    }

    #[test]
    fn old_images_are_replaced() {
        let image = || {
            json!({ "role": "user", "content": [
                { "type": "image_url", "image_url": { "url": "data:image/png;base64,AAAA" } }
            ] })
        };
        let mut messages = vec![image(), image(), image()];
        drop_old_images(&mut messages);
        assert_eq!(messages[0]["content"][0]["type"], "text");
        assert_eq!(messages[1]["content"][0]["type"], "image_url");
        assert_eq!(messages[2]["content"][0]["type"], "image_url");
    }

    #[test]
    fn summary_never_leaves_two_user_messages_in_a_row() {
        let joined = join_summary("SUMMARY".into(), vec![msg("user", "next"), msg("assistant", "ok")]);
        assert_eq!(joined.len(), 2);
        assert!(joined[0]["content"].as_str().unwrap().starts_with("SUMMARY"));
        assert!(joined[0]["content"].as_str().unwrap().ends_with("next"));
        let joined = join_summary("SUMMARY".into(), vec![msg("assistant", "ok")]);
        assert_eq!(joined.len(), 2);
        assert_eq!(joined[0]["role"], "user");
    }

    #[test]
    fn oversized_messages_are_cut_and_images_can_be_removed() {
        let mut big = msg("user", &"x".repeat(50_000));
        assert!(clip_message(&mut big, 10_000));
        assert!(message_chars(&big) < 10_200);
        assert!(!clip_message(&mut msg("user", "short"), 10_000));
        let mut messages = vec![json!({ "role": "user", "content": [
            { "type": "text", "text": "see" },
            { "type": "image_url", "image_url": { "url": "data:image/png;base64,AAAA" } }
        ] })];
        assert!(has_images(&messages));
        assert!(strip_images(&mut messages));
        assert!(!has_images(&messages));
        assert!(!strip_images(&mut messages));
    }

    #[test]
    fn sizes_are_counted_in_characters() {
        assert_eq!(message_chars(&msg("user", "мир")), 16 + 3);
    }

    #[test]
    fn clip_keeps_both_ends() {
        let clipped = clip_middle(&format!("START{}END", "m".repeat(500)), 100);
        assert!(clipped.starts_with("START"));
        assert!(clipped.ends_with("END"));
        assert!(clipped.contains("left out"));
    }
}
