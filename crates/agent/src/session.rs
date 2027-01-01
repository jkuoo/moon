//! One conversation: its settings, its messages, and saving it to disk.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::tally::Tally;

pub const DEFAULT_EFFORT: &str = "low";
pub const MODE_ASK: &str = "default";
pub const MODE_FULL: &str = "full-access";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct State {
    pub id: String,
    pub cwd: String,
    /// Supplied by Moon on new/load. Never persist preferences in a chat.
    #[serde(skip)]
    pub instructions: String,
    pub model: String,
    pub effort: String,
    pub mode: String,
    /// The conversation in OpenAI chat format, without the system prompt.
    pub messages: Vec<Value>,
    /// Tokens the conversation takes up: what the model reported for the latest request
    /// (prompt plus reply), or an estimate right after a summary replaced part of it.
    #[serde(default)]
    pub used_tokens: u64,
    /// Measured tokens per character, used to estimate size between requests.
    #[serde(default)]
    pub tokens_per_char: f64,
    /// Whether anything worth saving has happened yet.
    #[serde(default)]
    pub touched: bool,
    /// The user's first message, kept in its own words across summaries.
    #[serde(default)]
    pub first_request: String,
}

pub struct Session {
    /// Ephemeral chat-scoped image publication context. Never serialized.
    pub image_context: std::sync::Mutex<Vec<(String, String)>>,
    pub state: tokio::sync::Mutex<State>,
    /// Set while a turn is running; cancelling it stops the turn.
    pub cancel: std::sync::Mutex<Option<CancellationToken>>,
    /// Kinds of action the user chose "always allow" for, until the agent restarts.
    pub allowed: std::sync::Mutex<std::collections::HashSet<String>>,
    /// What the chat has cost in tokens, kept current in its tally file.
    pub tally: Tally,
}

impl Session {
    pub fn new(state: State) -> Self {
        Self {
            tally: Tally::new(&state.id),
            image_context: Default::default(),
            state: tokio::sync::Mutex::new(state),
            cancel: std::sync::Mutex::new(None),
            allowed: std::sync::Mutex::new(std::collections::HashSet::new()),
        }
    }
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

fn file_for(id: &str) -> Option<PathBuf> {
    valid_id(id).then(|| rh_core::sessions_dir().join(format!("{id}.json")))
}

pub fn save(state: &State) -> std::io::Result<()> {
    use std::io::Write;
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

    let path = file_for(&state.id).ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "the session id is not a valid file name")
    })?;
    std::fs::create_dir_all(rh_core::sessions_dir())?;
    // A number that is not a real number cannot be read back; never store one.
    let mut state = state.clone();
    if !state.tokens_per_char.is_finite() {
        state.tokens_per_char = 0.0;
    }
    // Write a complete copy beside the file, then swap it in, so a crash cannot leave
    // half a file. Each save uses its own temporary name.
    let unique = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let temp = path.with_extension(format!("{}-{unique}.tmp", std::process::id()));
    let written = (|| {
        let mut file = std::fs::File::create(&temp)?;
        file.write_all(&serde_json::to_vec(&state)?)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&temp, &path)
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    written
}

/// Reads a saved conversation. A file that exists but cannot be read is set aside
/// (renamed to `.corrupt`) instead of being overwritten by a later save.
pub fn load(id: &str) -> Option<State> {
    let path = file_for(id)?;
    let bytes = std::fs::read(&path).ok()?;
    match serde_json::from_slice(&bytes) {
        Ok(state) => Some(state),
        Err(e) => {
            eprintln!("harness-agent: saved chat {id} could not be read ({e}); keeping it as .corrupt");
            let _ = std::fs::rename(&path, path.with_extension("json.corrupt"));
            None
        }
    }
}

/// The pickers the client shows: model, reasoning level, and access mode. With no
/// levels in the settings there is no reasoning picker.
pub fn config_options(state: &State, models: &[String], levels: &[String]) -> Value {
    let mut model_ids: Vec<&str> = models.iter().map(String::as_str).filter(|id| !id.trim().is_empty()).collect();
    if !state.model.trim().is_empty() && !model_ids.contains(&state.model.as_str()) {
        model_ids.insert(0, &state.model);
    }
    let model_options: Vec<Value> =
        model_ids.iter().map(|id| json!({ "value": id, "name": id })).collect();
    let mut level_ids: Vec<&str> = levels.iter().map(String::as_str).collect();
    if !level_ids.contains(&state.effort.as_str()) {
        level_ids.push(&state.effort);
    }
    let level_options: Vec<Value> = level_ids
        .iter()
        .map(|id| {
            let name = match *id {
                "minimal" => "Off",
                "low" => "Low",
                "medium" => "Medium",
                "high" => "High",
                "xhigh" => "Extra high",
                "max" => "Max",
                other => other,
            };
            json!({ "value": id, "name": name })
        })
        .collect();
    let mut options = json!([
        {
            "id": "model",
            "name": "Model",
            "category": "model",
            "type": "select",
            "currentValue": state.model,
            "options": model_options,
        },
        {
            "id": "thought_level",
            "name": "Reasoning",
            "category": "thought_level",
            "type": "select",
            "currentValue": state.effort,
            "options": level_options,
        },
        {
            "id": "mode",
            "name": "Access",
            "category": "mode",
            "type": "select",
            "currentValue": state.mode,
            "options": [
                { "value": MODE_ASK, "name": "Supervised", "description": "Ask before changing files or running commands" },
                { "value": MODE_FULL, "name": "Full access", "description": "Do not ask; clearly destructive commands are still blocked" },
            ],
        },
    ]);
    if let Some(list) = options.as_array_mut() {
        if levels.is_empty() {
            list.remove(1);
        }
        if model_ids.is_empty() {
            list.remove(0);
        }
    }
    options
}

/// The level a new chat starts with: low when offered, otherwise the lowest one, and
/// none when no levels are offered.
pub fn default_effort(levels: &[String]) -> String {
    if levels.iter().any(|l| l == DEFAULT_EFFORT) {
        DEFAULT_EFFORT.to_owned()
    } else {
        levels.first().cloned().unwrap_or_default()
    }
}

pub fn valid_mode(value: &str) -> bool {
    matches!(value, MODE_ASK | MODE_FULL)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_cannot_escape_the_sessions_folder() {
        assert!(valid_id("3f2a-77"));
        assert!(!valid_id("../secrets"));
        assert!(!valid_id("a/b"));
        assert!(!valid_id(""));
    }

    #[test]
    fn current_model_is_always_offered() {
        let state = State {
            id: "x".into(),
            cwd: ".".into(),
            model: "mine".into(),
            effort: "low".into(),
            mode: MODE_ASK.into(),
            messages: vec![],
            used_tokens: 0,
            tokens_per_char: 0.0,
            touched: false,
            first_request: String::new(),
            instructions: String::new(),
        };
        let levels = ["minimal".to_owned(), "high".to_owned()];
        let options = config_options(&state, &["other".to_owned()], &levels);
        assert_eq!(options[0]["options"][0]["value"], "mine");
        assert_eq!(options[0]["options"][1]["value"], "other");
        // The chat's current level stays selectable even if the settings no longer list it.
        assert_eq!(options[1]["options"].as_array().unwrap().len(), 3);
        assert_eq!(options[1]["options"][2]["value"], "low");
        assert_eq!(default_effort(&levels), "minimal");
        assert_eq!(options[2]["category"], "mode");
    }

    #[test]
    fn no_levels_means_no_reasoning_picker() {
        assert_eq!(default_effort(&[]), "");
        let state = State {
            id: "x".into(),
            cwd: ".".into(),
            model: "m".into(),
            effort: String::new(),
            mode: MODE_ASK.into(),
            messages: vec![],
            used_tokens: 0,
            tokens_per_char: 0.0,
            touched: false,
            first_request: String::new(),
            instructions: String::new(),
        };
        let options = config_options(&state, &[], &[]);
        let ids: Vec<&str> = options.as_array().unwrap().iter().map(|o| o["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["model", "mode"]);
        let unconfigured = State { model: String::new(), ..state };
        let options = config_options(&unconfigured, &[], &[]);
        assert_eq!(options.as_array().unwrap().len(), 1);
        assert_eq!(options[0]["id"], "mode");
    }
}
