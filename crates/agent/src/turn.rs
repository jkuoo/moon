//! One turn: the user's message goes to the model, the model calls tools, and this
//! repeats until the model answers without asking for a tool.

use std::collections::{HashSet, VecDeque};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use rh_core::config::Config;
use rh_core::usage::{self, LastReply};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::App;
use crate::context;
use crate::llm::{self, Completion, Delta, LlmError, ToolCallReq};
use crate::rpc::RpcError;
use crate::session::{self, MODE_FULL, Session, State};
use crate::tally::Change;
use crate::tools;

const DECLINED: &str = "The user declined this action. Do not retry it. Ask what they would like instead, or continue another way.";
const STOPPED: &str = "[not run: stopped by the user]";
const UI_OUTPUT_CHARS: usize = 20_000;

/// Look for four repeats of a short cycle, including alternating tools. Keep
/// only fingerprints, independent of context compaction and tool call IDs.
#[derive(Default)]
struct Repetition {
    recent: VecDeque<u64>,
    warned: bool,
}

impl Repetition {
    fn observe(&mut self, calls: &[ToolCallReq]) -> bool {
        const PERIOD: usize = 4;
        const REPEATS: usize = 4;
        let mut hash = DefaultHasher::new();
        for call in calls {
            call.name.hash(&mut hash);
            match serde_json::from_str::<Value>(&call.arguments) {
                Ok(args) => args.hash(&mut hash),
                Err(_) => call.arguments.hash(&mut hash),
            }
        }
        if self.recent.len() == PERIOD * REPEATS {
            self.recent.pop_front();
        }
        self.recent.push_back(hash.finish());
        let n = self.recent.len();
        let repeating = (1..=PERIOD).any(|period| {
            n >= period * REPEATS
                && (n - period * REPEATS..n - period).all(|i| self.recent[i] == self.recent[i + period])
        });
        let notify = repeating && !self.warned;
        self.warned = repeating;
        notify
    }
}

/// Marks the chat as busy and returns the handle that stops it. This runs before the
/// turn's task is started, so a "stop" that arrives right behind the message is not lost.
pub fn reserve(app: &App, params: &Value) -> Result<(Arc<Session>, CancellationToken), RpcError> {
    let session = app.session(params)?;
    let token = CancellationToken::new();
    {
        let mut slot = session.cancel.lock().unwrap_or_else(|e| e.into_inner());
        if slot.is_some() {
            return Err(RpcError::invalid_params("This chat is still working on the previous message."));
        }
        *slot = Some(token.clone());
    }
    Ok((session, token))
}

/// Frees the chat for the next message however the turn ends.
struct ClearSlot<'a>(&'a Session);

impl Drop for ClearSlot<'_> {
    fn drop(&mut self) {
        *self.0.cancel.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

/// Marks the chat's tally as no longer working however the turn ends.
struct Working<'a>(&'a Session);

impl Drop for Working<'_> {
    fn drop(&mut self) {
        self.0.tally.change(Change { working: Some(false), ..Change::default() });
    }
}

/// Marks the chat's tally as working, and brings what it says about the chat up to
/// date. `context_used` is the size of the conversation as this turn starts.
fn begin_tally<'a>(session: &'a Session, st: &State, cfg: &Config, context_used: u64) -> Working<'a> {
    session.tally.change(Change {
        working: Some(true),
        title: Some(usage::title_from(&st.first_request)).filter(|title| !title.is_empty()),
        cwd: Some(st.cwd.clone()),
        model: Some(st.model.clone()),
        effort: Some(st.effort.clone()),
        context_used: Some(context_used),
        context_window: Some(cfg.provider.context_window),
        replies: Vec::new(),
    });
    Working(session)
}

/// The characters every request carries besides the conversation: the system prompt
/// and the descriptions of the tools.
fn overhead_chars(st: &State, cfg: &Config) -> usize {
    let system = context::system_prompt(&st.cwd, crate::accepts_images(cfg), &st.instructions);
    system.chars().count() + tools::definitions().to_string().chars().count()
}

pub async fn prompt(
    app: &Arc<App>,
    session: Arc<Session>,
    token: CancellationToken,
    params: &Value,
) -> Result<Value, RpcError> {
    let _clear = ClearSlot(&session);
    let result = run(app, &session, params, &token).await;
    // The answer tells the client the turn is over; the tally file should agree by then.
    session.tally.settle().await;
    result
}

fn chunk(kind: &str, text: &str) -> Value {
    json!({ "sessionUpdate": kind, "content": { "type": "text", "text": text } })
}

fn text_block(text: &str) -> Value {
    json!({ "type": "content", "content": { "type": "text", "text": text } })
}

fn diff_block(diff: &tools::Diff) -> Value {
    let mut block = json!({ "type": "diff", "path": diff.path, "newText": diff.new });
    if let Some(old) = &diff.old {
        block["oldText"] = json!(old);
    }
    block
}

fn kind_of(tool: &str) -> &'static str {
    match tool {
        "read_file" | "list_dir" => "read",
        "search_text" | "find_files" => "search",
        "edit_file" | "write_file" => "edit",
        "run_command" => "execute",
        _ => "other",
    }
}

/// Why the conversation is being summarised.
#[derive(Clone, Copy, PartialEq)]
enum Compact {
    /// Routine check before a request; does nothing while there is room.
    IfNeeded,
    /// The model server refused the request as too long.
    Overflowed,
    /// The user ran the compact command.
    Everything,
}

struct Turn<'a> {
    app: &'a Arc<App>,
    session: &'a Arc<Session>,
    token: &'a CancellationToken,
    cfg: Config,
    st: State,
    input_tokens: u64,
    output_tokens: u64,
    /// Turned off when the model server rejects the reasoning level.
    send_effort: bool,
    /// Actions the user said no to during this turn; they are not asked about twice.
    declined: HashSet<String>,
}

#[path = "image.rs"]
pub(crate) mod image;

async fn run(
    app: &Arc<App>,
    session: &Arc<Session>,
    params: &Value,
    token: &CancellationToken,
) -> Result<Value, RpcError> {
    let image_model = rh_core::image::selected(&session.state.lock().await.model);
    let _lease = if image_model {
        rh_core::profiles::switching()
    } else {
        rh_core::profiles::inference()
    }.map_err(|e| RpcError::internal(e.to_string()))?;
    let cfg = Config::load()
        .map_err(|e| RpcError::internal(format!("The settings file could not be read: {e:#}")))?;
    let st = {
        let mut state = session.state.lock().await;
        // A local model change keeps the same ACP session and history.
        // Never forward an old session's alias to a new single-model server.
        if !image_model && cfg.provider.is_local() && !cfg.server.model_path.is_empty() && !cfg.provider.model.is_empty() {
            state.model = cfg.provider.model.clone();
            if !cfg.provider.reasoning_levels.contains(&state.effort) {
                state.effort = session::default_effort(&cfg.provider.reasoning_levels);
            }
        }
        state.clone()
    };
    let mut turn = Turn {
        app,
        session,
        token,
        cfg,
        st,
        input_tokens: 0,
        output_tokens: 0,
        send_effort: true,
        declined: HashSet::new(),
    };
    let (mut message, text) = context::user_message(params.get("prompt").unwrap_or(&Value::Null));
    if text.trim().is_empty() && !message["content"].is_array() {
        return Err(RpcError::invalid_params("The message was empty."));
    }

    let compacting = !image_model && text.trim() == "/compact";
    if !compacting {
        if turn.st.first_request.is_empty() {
            turn.st.first_request = context::clip_middle(&text, 3000);
        }
        // A message that could not fit the model's context even alone is shortened here,
        // because nothing later can make room for it.
        let limit = (turn.cfg.provider.context_window as f64 * 0.5 / turn.tokens_per_char()) as usize;
        if context::clip_message(&mut message, limit) {
            turn.update(chunk(
                "agent_message_chunk",
                "Your message was longer than the model can read at once, so its middle part was left out.\n\n",
            ));
        }
        context::drop_old_images(&mut turn.st.messages);
        turn.st.messages.push(message);
        turn.st.touched = true;
    }
    // The model counts the conversation only when it answers, which can take a while
    // and for a new chat leaves the tally at nothing until then. Until it does, the
    // tally shows the estimate that the summarising check goes by, which includes the
    // message that has just arrived, unless the model's last count is the larger one.
    let size_now = turn.st.used_tokens.max(turn.estimate(overhead_chars(&turn.st, &turn.cfg)));
    let _working = begin_tally(session, &turn.st, &turn.cfg, size_now);

    let outcome = if image_model && turn.cfg.provider.is_local() {
        turn.sync().await;
        image::run(&mut turn, text.trim()).await
    } else if compacting {
        turn.compact_command().await
    } else {
        turn.sync().await;
        turn.work().await
    };
    turn.sync().await;

    if turn.cfg.provider.is_local() && !turn.cfg.server.model_path.is_empty() {
        let note = match &outcome {
            Ok("max_turn_requests") => Some("The configured tool-round limit was reached. Set Tool rounds per message to 0 for unlimited rounds."),
            Ok("max_tokens") => Some("The model reached its output-token limit before it finished."),
            _ => None,
        };
        if let Some(text) = note { turn.update(chunk("agent_message_chunk", text)); }
    }
    let usage = json!({ "inputTokens": turn.input_tokens, "outputTokens": turn.output_tokens });
    match outcome {
        Ok(stop) => Ok(json!({ "stopReason": stop, "usage": usage })),
        Err(LlmError::Cancelled) => Ok(json!({ "stopReason": "cancelled", "usage": usage })),
        Err(error) => Err(RpcError::internal(error.to_string())),
    }
}

impl Turn<'_> {
    fn update(&self, update: Value) {
        self.app.update(&self.st.id, update);
    }

    /// Picks up settings the user changed mid-turn.
    async fn refresh(&mut self) {
        let shared = self.session.state.lock().await;
        self.st.model = shared.model.clone();
        self.st.effort = shared.effort.clone();
        self.st.mode = shared.mode.clone();
        self.st.cwd = shared.cwd.clone();
    }

    /// Publishes this turn's progress to the session and saves it to disk. Settings are
    /// read and the progress written under one lock, so a change made by the user in
    /// between cannot be overwritten.
    async fn sync(&mut self) {
        let snapshot = {
            let mut shared = self.session.state.lock().await;
            self.st.model = shared.model.clone();
            self.st.effort = shared.effort.clone();
            self.st.mode = shared.mode.clone();
            self.st.cwd = shared.cwd.clone();
            *shared = self.st.clone();
            shared.clone()
        };
        match tokio::task::spawn_blocking(move || session::save(&snapshot)).await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => eprintln!("harness-agent: could not save the session: {e}"),
            Err(e) => eprintln!("harness-agent: saving the session crashed: {e}"),
        }
    }

    /// Adds one answered model request to the chat's tally.
    fn count_reply(&self, reply: &Completion) {
        let last = LastReply {
            input_tokens: reply.prompt_tokens.unwrap_or(0),
            output_tokens: reply.completion_tokens.unwrap_or(0),
            prompt_per_second: reply.prompt_per_second,
            output_per_second: reply.output_per_second,
            at_ms: usage::now_ms(),
        };
        self.session.tally.change(Change { replies: vec![(last, usage::today())], ..Change::default() });
    }

    /// Notes how many tokens the conversation takes up now, for the client's meter and
    /// the chat's tally alike.
    fn set_used(&mut self, tokens: u64) {
        self.st.used_tokens = tokens;
        self.update(json!({
            "sessionUpdate": "usage_update",
            "used": tokens,
            "size": self.cfg.provider.context_window,
        }));
        self.session.tally.change(Change { context_used: Some(tokens), ..Change::default() });
    }

    fn tokens_per_char(&self) -> f64 {
        let measured = self.st.tokens_per_char;
        if measured.is_finite() && measured > 0.0 { measured } else { 0.3 }
    }

    fn estimate(&self, overhead_chars: usize) -> u64 {
        ((overhead_chars + context::chars(&self.st.messages)) as f64 * self.tokens_per_char()) as u64
    }

    async fn work(&mut self) -> Result<&'static str, LlmError> {
        self.ensure_server().await?;
        let tool_defs = tools::definitions();
        let tool_chars = tool_defs.to_string().chars().count();
        let limit = self.cfg.agent.max_tool_rounds;
        let mut rounds = 0u32;
        let mut repetition = Repetition::default();
        let mut reconnects = 0;
        loop {
            if self.token.is_cancelled() {
                return Err(LlmError::Cancelled);
            }
            if limit != 0 && rounds >= limit {
                return Ok("max_turn_requests");
            }
            self.refresh().await;
            let system = context::system_prompt(&self.st.cwd, crate::accepts_images(&self.cfg), &self.st.instructions);
            let overhead = system.chars().count() + tool_chars;
            self.compact(overhead, Compact::IfNeeded).await?;
            let completion = match self.ask(&system, &tool_defs, overhead).await {
                Err(LlmError::ContextOverflow(_)) => {
                    self.compact(overhead, Compact::Overflowed).await?;
                    self.ask(&system, &tool_defs, overhead).await?
                }
                Err(LlmError::Unreachable(_)) if reconnects < 2 && self.cfg.provider.is_local()
                    && self.cfg.server.autostart && !self.cfg.server.model_path.is_empty() => {
                    reconnects += 1;
                    self.update(chunk("agent_message_chunk", "\n\nLocal server interrupted. Reconnecting…\n\n"));
                    self.sync().await;
                    tokio::select! {
                        _ = self.token.cancelled() => return Err(LlmError::Cancelled),
                        _ = tokio::time::sleep(Duration::from_secs(reconnects)) => {}
                    }
                    self.ensure_server().await?;
                    continue;
                }
                other => other?,
            };

            // Arguments that are not valid JSON would make the server reject the whole
            // conversation on the next request, so they are stored as an empty object.
            let calls: Vec<Value> = completion
                .tool_calls
                .iter()
                .map(|call| {
                    let valid = serde_json::from_str::<Value>(&call.arguments).is_ok_and(|v| v.is_object());
                    json!({
                        "id": call.id,
                        "type": "function",
                        "function": {
                            "name": call.name,
                            "arguments": if valid { call.arguments.as_str() } else { "{}" },
                        },
                    })
                })
                .collect();
            let mut assistant = json!({ "role": "assistant", "content": completion.content });
            if !calls.is_empty() {
                assistant["tool_calls"] = Value::Array(calls);
            }
            self.st.messages.push(assistant);

            if completion.tool_calls.is_empty() {
                // Local profiles resume a truncated answer. Re-enter
                // through cancellation and compaction without spending a round.
                if completion.finish_reason == "length"
                    && self.cfg.provider.is_local()
                    && (!self.cfg.server.model_path.is_empty() || matches!(self.st.model.as_str(), "qwen4-35b-a3b-compact" | "Qwen4-IQ2_XS" | "Qwen4-Q2_K_XL"))
                    && !completion.content.trim().is_empty()
                {
                    self.st.messages.push(json!({
                        "role": "user",
                        "content": "Continue directly from the cutoff. Do not repeat previous text. Finish the original request."
                    }));
                    continue;
                }
                return Ok(if completion.finish_reason == "length" { "max_tokens" } else { "end_turn" });
            }
            if limit != 0 {
                rounds += 1;
            }
            if repetition.observe(&completion.tool_calls) && !self.token.is_cancelled() {
                // Visible in the chat, never injected into the model's history.
                self.update(chunk(
                    "agent_message_chunk",
                    "\n\n**Repeated tool calls detected.** The local agent may be looping. Press Stop if it isn't making progress.\n\n",
                ));
            }
            for (index, call) in completion.tool_calls.iter().enumerate() {
                if self.token.is_cancelled() {
                    // Every tool call needs a result, or the saved conversation is invalid.
                    for skipped in &completion.tool_calls[index..] {
                        self.push_result(skipped, STOPPED);
                    }
                    return Err(LlmError::Cancelled);
                }
                let result = self.run_tool(call).await;
                self.push_result(call, &result);
            }
            self.sync().await;
        }
    }

    /// Records a tool's result for the model. One result may use at most a quarter of
    /// the context window, so a single large file cannot crowd out everything else.
    fn push_result(&mut self, call: &ToolCallReq, text: &str) {
        let window = self.cfg.provider.context_window as f64;
        let limit = ((window * 0.25 / self.tokens_per_char()) as usize).max(2000);
        let text = context::clip_middle(text, limit);
        self.st.messages.push(json!({ "role": "tool", "tool_call_id": call.id, "content": text }));
    }

    /// Sends one chat request, working around two things a model server may refuse:
    /// a reasoning level its template does not know, and images it cannot read.
    async fn chat(
        &mut self,
        mut body: Value,
        effort: &str,
        on_delta: &mut (dyn FnMut(Delta<'_>) + Send),
    ) -> Result<Completion, LlmError> {
        if let Some(value) = llm::effort_to_send(&self.cfg.provider, effort).filter(|_| self.send_effort) {
            body["reasoning_effort"] = json!(value);
        }
        let http = &self.app.http;
        let provider = &self.cfg.provider;
        let mut result = llm::stream_chat(http, provider, body.clone(), self.token, on_delta).await;

        if matches!(&result, Err(LlmError::Other(m)) if m.contains("reasoning_effort")) {
            self.send_effort = false;
            if let Some(fields) = body.as_object_mut() {
                fields.remove("reasoning_effort");
            }
            result = llm::stream_chat(http, provider, body.clone(), self.token, on_delta).await;
        }

        let refused_image = matches!(&result, Err(LlmError::Other(m)) if {
            let m = m.to_ascii_lowercase();
            m.contains("image") || m.contains("mmproj") || m.contains("multimodal")
        });
        if refused_image {
            let in_request = body["messages"].as_array_mut().is_some_and(|m| context::strip_images(m));
            if in_request {
                // Take them out of the saved conversation too, or every later message fails.
                context::strip_images(&mut self.st.messages);
                self.app.update(
                    &self.st.id,
                    chunk(
                        "agent_message_chunk",
                        "The model server could not read the attached image, so it was left out.\n\n",
                    ),
                );
                result = llm::stream_chat(http, provider, body, self.token, on_delta).await;
            }
        }

        // Each retry above follows a refusal, so at most one request here got an answer.
        if let Ok(reply) = &result {
            self.input_tokens += reply.prompt_tokens.unwrap_or(0);
            self.output_tokens += reply.completion_tokens.unwrap_or(0);
            self.count_reply(reply);
        }
        result
    }

    /// One request to the model, streaming its reply to the client as it arrives.
    async fn ask(&mut self, system: &str, tool_defs: &Value, overhead: usize) -> Result<Completion, LlmError> {
        let window = self.cfg.provider.context_window;
        let room = window.saturating_sub(self.estimate(overhead) + 512);
        let max_tokens = self.cfg.provider.max_output_tokens.min(room.max(1024));
        let mut messages = vec![json!({ "role": "system", "content": system })];
        messages.extend(self.st.messages.iter().cloned());
        let body = json!({
            "model": self.st.model,
            "messages": messages,
            "tools": tool_defs,
            "max_tokens": max_tokens,
        });

        let mut partial = String::new();
        let app = self.app.clone();
        let id = self.st.id.clone();
        let mut on_delta = |delta: Delta<'_>| match delta {
            Delta::Text(text) => {
                partial.push_str(text);
                app.update(&id, chunk("agent_message_chunk", text));
            }
            Delta::Reasoning(text) => app.update(&id, chunk("agent_thought_chunk", text)),
        };
        let effort = self.st.effort.clone();
        let result = self.chat(body, &effort, &mut on_delta).await;

        match result {
            Ok(completion) => {
                if let Some(prompt_tokens) = completion.prompt_tokens {
                    // Learn how many tokens a character costs for this model. Images are
                    // left out because their cost has nothing to do with their text size.
                    let sent_chars = overhead + context::chars(&self.st.messages);
                    if sent_chars > 2000 && !context::has_images(&self.st.messages) {
                        self.st.tokens_per_char =
                            (prompt_tokens as f64 / sent_chars as f64).clamp(0.12, 0.8);
                    }
                    self.set_used(prompt_tokens + completion.completion_tokens.unwrap_or(0));
                }
                Ok(completion)
            }
            Err(LlmError::Unreachable(error)) => {
                if !partial.trim().is_empty() {
                    self.st.messages.push(json!({"role":"assistant","content":partial}));
                    self.st.messages.push(json!({"role":"user","content":"The server disconnected. Continue from the cutoff without repeating completed work."}));
                }
                Err(LlmError::Unreachable(error))
            }
            Err(LlmError::Cancelled) => {
                // Keep what the user already saw, so the conversation still reads correctly.
                if !partial.trim().is_empty() {
                    self.st.messages.push(json!({ "role": "assistant", "content": partial }));
                }
                Err(LlmError::Cancelled)
            }
            Err(error) => Err(error),
        }
    }

    /// Makes sure the model server answers; starts the local one if the user allows that.
    async fn ensure_server(&mut self) -> Result<(), LlmError> {
        if llm::is_reachable(&self.app.http, &self.cfg.provider).await {
            return Ok(());
        }
        let base_url = self.cfg.provider.base_url.clone();
        if !self.cfg.server.autostart {
            return Err(LlmError::Unreachable(format!(
                "The model server at {base_url} could not be reached. Start it from the Local model page, or check the base URL in the settings."
            )));
        }
        self.update(chunk(
            "agent_thought_chunk",
            "Starting the local model server. The model takes about half a minute to load.\n",
        ));
        let cfg = self.cfg.clone();
        let started = tokio::task::spawn_blocking(move || rh_core::server::start(&cfg)).await;
        let pid = match started {
            Ok(Ok(rh_core::server::Started::New(pid) | rh_core::server::Started::AlreadyRunning(pid))) => pid,
            Ok(Err(e)) => {
                return Err(LlmError::Unreachable(format!("The model server could not be started: {e:#}")));
            }
            Err(e) => return Err(LlmError::Other(format!("Starting the model server crashed: {e}"))),
        };
        let deadline = Instant::now() + Duration::from_secs(240);
        loop {
            tokio::select! {
                _ = self.token.cancelled() => return Err(LlmError::Cancelled),
                _ = tokio::time::sleep(Duration::from_millis(1500)) => {}
            }
            if llm::is_reachable(&self.app.http, &self.cfg.provider).await {
                return Ok(());
            }
            let cfg = self.cfg.clone();
            let alive = tokio::task::spawn_blocking(move || rh_core::server::is_running(&cfg,pid))
                .await
                .unwrap_or(true);
            if !alive {
                return Err(LlmError::Unreachable(format!(
                    "The model server stopped while loading. The end of its log:\n{}",
                    rh_core::server::log_tail(12)
                )));
            }
            if Instant::now() > deadline {
                return Err(LlmError::Unreachable(format!(
                    "A model server is running but did not answer at {base_url} within 4 minutes. Check that the base URL and the server's port in the settings match."
                )));
            }
        }
    }

    /// Summarises the older part of the conversation when it is close to filling the
    /// model's context window (or always, when `force` is set). Returns whether it did.
    async fn compact(&mut self, overhead: usize, why: Compact) -> Result<bool, LlmError> {
        let force = why != Compact::IfNeeded;
        if why == Compact::Overflowed {
            // The server says it does not fit although the estimate said it would,
            // so the estimate is too low for this conversation. Raise it.
            self.st.tokens_per_char = (self.tokens_per_char() * 1.5).min(0.8);
        }
        let window = self.cfg.provider.context_window as f64;
        // Leave room for a full-length reply as well as honouring the chosen percentage.
        let by_percent = window * f64::from(self.cfg.agent.compact_at_percent.clamp(30, 95)) / 100.0;
        let by_reply = window - self.cfg.provider.max_output_tokens as f64 - 1024.0;
        let limit = by_percent.min(by_reply).max(window * 0.3);
        if !force && (self.estimate(overhead) as f64) <= limit {
            return Ok(false);
        }
        let per_char = self.tokens_per_char();
        let cut = match why {
            // The user asked for it: summarise the whole conversation.
            Compact::Everything => (self.st.messages.len() >= 2).then_some(self.st.messages.len()),
            Compact::Overflowed => context::split_point(&self.st.messages, (window * 0.15 / per_char) as usize),
            Compact::IfNeeded => context::split_point(&self.st.messages, (window * 0.30 / per_char) as usize),
        };
        let Some(cut) = cut else {
            context::shrink_tool_results(&mut self.st.messages, 2000);
            return Ok(false);
        };
        self.update(chunk(
            "agent_thought_chunk",
            "Summarising the earlier part of this conversation to free up space.\n",
        ));

        // The summarising request must itself fit: transcript + instructions + reply.
        let head = &self.st.messages[..cut];
        let transcript_tokens = (window - 2500.0 - 1500.0).min(window * 0.55).max(2000.0);
        let transcript = context::render(head, (transcript_tokens / per_char) as usize);
        let first_request = if self.st.first_request.is_empty() {
            context::first_user_text(head)
        } else {
            self.st.first_request.clone()
        };
        // If the request being worked on falls in the part that is summarised, keep its words.
        let tail_has_request = self.st.messages[cut..].iter().any(|m| m["role"] == "user");
        let current_request = if tail_has_request || why == Compact::Everything {
            None
        } else {
            context::last_user_text(head)
        };
        // Used only if the model cannot write a summary: a shortened record beats losing it all.
        let fallback = context::clip_middle(&transcript, (window * 0.12 / per_char) as usize);

        let body = json!({
            "model": self.st.model,
            "messages": [
                { "role": "system", "content": context::SUMMARY_PROMPT },
                { "role": "user", "content": transcript },
            ],
            "max_tokens": 2500,
        });
        let mut quiet = |_: Delta<'_>| {};
        // The lowest level the settings offer: a summary needs no long thinking.
        let lowest = self.cfg.provider.reasoning_levels.first().cloned().unwrap_or_default();
        let summary = match self.chat(body, &lowest, &mut quiet).await {
            Ok(reply) if !reply.content.trim().is_empty() => reply.content,
            Err(LlmError::Cancelled) => return Err(LlmError::Cancelled),
            _ => format!(
                "(A summary could not be written. This is a shortened record of the earlier conversation.)\n{fallback}"
            ),
        };

        let mut note = format!(
            "[The conversation grew too long, so its earlier part was replaced by this summary.]\n\n{}\n\n[The first request in this conversation was:]\n{}",
            summary.trim(),
            first_request,
        );
        if let Some(request) = current_request {
            note.push_str(&format!("\n\n[The request being worked on now is:]\n{request}"));
        }
        let tail: Vec<Value> = self.st.messages.drain(cut..).collect();
        let nothing_kept = tail.is_empty();
        self.st.messages = context::join_summary(note, tail);
        if nothing_kept {
            // Keeps the turns alternating when the user's next message arrives.
            self.st.messages.push(json!({
                "role": "assistant",
                "content": "Understood. I will continue from this summary.",
            }));
        }
        if force || (self.estimate(overhead) as f64) > window * 0.9 {
            context::shrink_tool_results(&mut self.st.messages, 2000);
        }
        // The model's last count was of the longer conversation; until its next reply
        // the estimate is the better number.
        self.set_used(self.estimate(overhead));
        self.sync().await;
        Ok(true)
    }

    async fn compact_command(&mut self) -> Result<&'static str, LlmError> {
        self.ensure_server().await?;
        // Counted in, so the size noted after the summary is that of the next request.
        let overhead = overhead_chars(&self.st, &self.cfg);
        let done = self.compact(overhead, Compact::Everything).await?;
        let note = if done {
            "The earlier conversation has been summarised."
        } else {
            "There is not enough earlier conversation to summarise yet."
        };
        self.update(chunk("agent_message_chunk", note));
        Ok("end_turn")
    }

    fn finish_call(&self, call: &ToolCallReq, status: &str, text: &str) {
        self.update(json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": call.id,
            "status": status,
            "content": [text_block(text)],
        }));
    }

    fn show_failed(&self, call: &ToolCallReq, args: &Value, message: &str) {
        self.update(json!({
            "sessionUpdate": "tool_call",
            "toolCallId": call.id,
            "title": call.name,
            "kind": kind_of(&call.name),
            "status": "pending",
            "rawInput": args,
        }));
        self.finish_call(call, "failed", message);
    }

    /// Runs one tool call, asking the user first when needed. Returns the text for the model.
    async fn run_tool(&mut self, call: &ToolCallReq) -> String {
        let args = match serde_json::from_str::<Value>(&call.arguments) {
            Ok(value) if value.is_object() => value,
            _ => {
                let message = "The tool arguments were not valid JSON. Send them again as one JSON object.";
                self.show_failed(call, &Value::Null, message);
                return format!("Error: {message}");
            }
        };
        let cwd = PathBuf::from(&self.st.cwd);
        let planned = match tools::plan(&call.name, &args, &cwd, self.cfg.agent.command_timeout_secs) {
            Ok(planned) => planned,
            Err(message) => {
                if call.name != "update_plan" {
                    self.show_failed(call, &args, &message);
                }
                return format!("Error: {message}");
            }
        };

        if let tools::Action::Plan { entries } = &planned.action {
            let entries: Vec<Value> = entries
                .iter()
                .filter_map(|entry| {
                    let status = match entry["status"].as_str() {
                        Some("in_progress") => "in_progress",
                        Some("completed") => "completed",
                        _ => "pending",
                    };
                    Some(json!({
                        "content": entry["content"].as_str()?,
                        "priority": "medium",
                        "status": status,
                    }))
                })
                .collect();
            self.update(json!({ "sessionUpdate": "plan", "entries": entries }));
            return "Plan updated.".to_owned();
        }

        let diff = planned.diff.as_ref().map(diff_block);
        let describe = |kind: &str, title: &str| {
            let mut tool_call = json!({
                "toolCallId": call.id,
                "title": title,
                "kind": kind,
                "status": "pending",
                "rawInput": planned.raw_input,
            });
            if let Some(path) = &planned.location {
                tool_call["locations"] = json!([{ "path": path }]);
            }
            if let Some(diff) = &diff {
                tool_call["content"] = json!([diff]);
            }
            tool_call
        };
        let mut announce = describe(planned.kind, &planned.title);
        announce["sessionUpdate"] = json!("tool_call");
        self.update(announce);

        self.refresh().await;
        // Full access stops the questions, except for changing files outside the project
        // folder. "Always allow" for edits inside the folder does not cover those either.
        let outside_change = planned.outside_workspace && planned.kind == "edit";
        let allow_key =
            if outside_change { format!("{}-outside", planned.ask_kind) } else { planned.ask_kind.to_owned() };
        let must_ask = planned.needs_permission
            && (self.st.mode != MODE_FULL || outside_change)
            && !self.session.allowed.lock().unwrap().contains(&allow_key);
        // What the user would be saying yes or no to: this kind of action with these inputs.
        let subject = format!("{}|{}", planned.ask_kind, planned.raw_input).to_lowercase();
        if must_ask && self.declined.contains(&subject) {
            self.finish_call(call, "failed", "Declined earlier in this request.");
            return format!(
                "The user already declined this during this request. It was not asked again and was not done. {DECLINED}"
            );
        }
        if must_ask {
            let title = if planned.ask_kind == "other" || outside_change {
                format!("{} (outside the project folder)", planned.title)
            } else {
                planned.title.clone()
            };
            let request = self.app.rpc.request(
                "session/request_permission",
                json!({
                    "sessionId": self.st.id,
                    "toolCall": describe(planned.ask_kind, &title),
                    "options": [
                        { "optionId": "allow_once", "name": "Allow", "kind": "allow_once" },
                        { "optionId": "allow_always", "name": "Always allow", "kind": "allow_always" },
                        { "optionId": "reject_once", "name": "Deny", "kind": "reject_once" },
                    ],
                }),
            );
            // Stopping the turn while the question is open is not the same as saying no.
            let answer = tokio::select! {
                _ = self.token.cancelled() => {
                    self.finish_call(call, "failed", "Stopped.");
                    return STOPPED.to_owned();
                }
                answer = request => answer,
            };
            let Ok(answer) = answer else {
                self.finish_call(call, "failed", "The approval request failed.");
                return "Error: the approval request could not be completed, so the action was not run.".to_owned();
            };
            let chosen = (answer["outcome"]["outcome"] == "selected")
                .then(|| answer["outcome"]["optionId"].as_str())
                .flatten();
            match chosen {
                Some("allow_once") => {}
                Some("allow_always") => {
                    self.session.allowed.lock().unwrap().insert(allow_key);
                }
                _ if self.token.is_cancelled() => {
                    self.finish_call(call, "failed", "Stopped.");
                    return STOPPED.to_owned();
                }
                _ => {
                    self.declined.insert(subject);
                    self.finish_call(call, "failed", "Declined.");
                    return DECLINED.to_owned();
                }
            }
        }

        self.update(json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": call.id,
            "status": "in_progress",
        }));
        let kind = planned.kind;
        let outcome = tools::apply(planned.action, &cwd, self.token).await;
        let mut content = Vec::new();
        if outcome.ok {
            // A change outside the project folder is only worked out once approved.
            content.extend(diff.or_else(|| outcome.diff.as_ref().map(diff_block)));
        }
        let shown: String = if outcome.text.chars().count() > UI_OUTPUT_CHARS {
            let head: String = outcome.text.chars().take(UI_OUTPUT_CHARS).collect();
            format!("{head}\n[output shortened]")
        } else {
            outcome.text.clone()
        };
        content.push(text_block(&shown));
        self.update(json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": call.id,
            "status": if outcome.ok { "completed" } else { "failed" },
            "content": content,
        }));
        if outcome.ok || kind == "execute" { outcome.text } else { format!("Error: {}", outcome.text) }
    }
}
