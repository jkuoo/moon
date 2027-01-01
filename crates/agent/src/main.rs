//! `harness-agent`: a coding agent that talks straight to an OpenAI-compatible model
//! server and is driven by a desktop app over the Agent Client Protocol (JSON-RPC on stdio).

mod context;
mod llm;
mod rpc;
mod session;
mod tally;
mod tools;
mod turn;

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::FutureExt;

use rh_core::config::Config;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use rpc::{Rpc, RpcError};
use session::{Session, State};

pub struct App {
    pub rpc: Rpc,
    pub http: reqwest::Client,
    pub sessions: Mutex<HashMap<String, Arc<Session>>>,
    /// Model names the server offered last time we asked.
    pub models: Mutex<Vec<String>>,
    /// Requests currently being answered.
    pub busy: AtomicUsize,
}

impl App {
    pub fn session(&self, params: &Value) -> Result<Arc<Session>, RpcError> {
        let id = params
            .get("sessionId")
            .and_then(Value::as_str)
            .ok_or_else(|| RpcError::invalid_params("sessionId is missing"))?;
        self.sessions
            .lock()
            .unwrap()
            .get(id)
            .cloned()
            .ok_or_else(|| RpcError::new(-32002, "session not found"))
    }

    pub fn update(&self, session_id: &str, update: Value) {
        self.rpc.notify("session/update", json!({ "sessionId": session_id, "update": update }));
    }
}

#[tokio::main]
async fn main() {
    let (rpc, mut outgoing) = Rpc::new();
    let app = Arc::new(App {
        rpc,
        http: llm::http_client(),
        sessions: Mutex::new(HashMap::new()),
        models: Mutex::new(Vec::new()),
        busy: AtomicUsize::new(0),
    });

    // One task owns stdout so messages never interleave. An empty line is the signal
    // that nothing more will be sent.
    let writer = tokio::spawn(async move {
        let mut stdout = tokio::io::stdout();
        while let Some(mut line) = outgoing.recv().await {
            if line.is_empty() {
                break;
            }
            line.push('\n');
            if stdout.write_all(line.as_bytes()).await.is_err() {
                break;
            }
            let _ = stdout.flush().await;
        }
        let _ = stdout.flush().await;
    });

    let mut stdin = BufReader::new(tokio::io::stdin());
    let mut raw = Vec::new();
    loop {
        raw.clear();
        match stdin.read_until(b'\n', &mut raw).await {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let text = String::from_utf8_lossy(&raw);
        let text = text.trim().trim_start_matches('\u{feff}');
        if text.is_empty() {
            continue;
        }
        let Ok(message) = serde_json::from_str::<Value>(text) else {
            eprintln!("harness-agent: ignored a line that is not JSON");
            continue;
        };
        let Some(method) = message.get("method").and_then(Value::as_str).map(str::to_owned) else {
            app.rpc.resolve(&message);
            continue;
        };
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        match message.get("id").filter(|id| !id.is_null()).cloned() {
            Some(id) => {
                // A chat is marked busy here, before its task starts, so that a "stop"
                // on the very next line finds something to stop.
                let reserved = (method == "session/prompt").then(|| turn::reserve(&app, &params));
                let app = app.clone();
                app.busy.fetch_add(1, Ordering::SeqCst);
                tokio::spawn(async move {
                    serve(app.clone(), id, method, params, reserved).await;
                    app.busy.fetch_sub(1, Ordering::SeqCst);
                });
            }
            None => notification(&app, &method, &params),
        }
    }

    // The client closed our input: stop any running work and leave.
    for session in app.sessions.lock().unwrap().values() {
        if let Some(token) = session.cancel.lock().unwrap().as_ref() {
            token.cancel();
        }
    }
    app.rpc.close();
    // Let requests that are still being answered finish (and save), within reason.
    let deadline = Instant::now() + Duration::from_secs(5);
    while app.busy.load(Ordering::SeqCst) > 0 && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    // Make sure everything queued for the client has been written before leaving.
    app.rpc.end();
    let _ = tokio::time::timeout(Duration::from_secs(1), writer).await;
    std::process::exit(0);
}

fn notification(app: &App, method: &str, params: &Value) {
    if method == "session/cancel" {
        if let Ok(session) = app.session(params) {
            if let Some(token) = session.cancel.lock().unwrap().as_ref() {
                token.cancel();
            }
        }
    }
}

type Reserved = Result<(Arc<Session>, tokio_util::sync::CancellationToken), RpcError>;

async fn serve(app: Arc<App>, id: Value, method: String, params: Value, reserved: Option<Reserved>) {
    // A crash while handling one request must still produce an answer, or the app waits forever.
    let handled = std::panic::AssertUnwindSafe(dispatch(&app, &method, &params, reserved))
        .catch_unwind()
        .await
        .unwrap_or_else(|_| {
            Err(RpcError::internal("The agent hit an internal error while handling this request."))
        });
    match handled {
        Ok(result) => {
            // The app only keeps the command list if it arrives before the answer
            // to the request that opened the chat.
            if matches!(method.as_str(), "session/new" | "session/load" | "session/resume") {
                if let Some(session_id) = result.get("sessionId").and_then(Value::as_str) {
                    app.update(
                        session_id,
                        json!({
                            "sessionUpdate": "available_commands_update",
                            "availableCommands": [{
                                "name": "compact",
                                "description": "Summarise the earlier conversation to free up space",
                            }],
                        }),
                    );
                }
            }
            app.rpc.respond(&id, result);
        }
        Err(error) => app.rpc.respond_error(&id, &error),
    }
}

/// Whether the app and the model are told that images can be attached: yes for a remote provider,
/// and for the local server only when it is given an image-input file.
fn accepts_images(cfg: &Config) -> bool {
    !cfg.provider.is_local() || !cfg.server.mmproj_path.trim().is_empty()
}

async fn dispatch(
    app: &Arc<App>,
    method: &str,
    params: &Value,
    reserved: Option<Reserved>,
) -> Result<Value, RpcError> {
    match method {
        "initialize" => Ok(json!({
            "protocolVersion": 1,
            "agentInfo": {
                "name": "harness-agent",
                "title": "Local model",
                "version": env!("CARGO_PKG_VERSION"),
            },
            "agentCapabilities": {
                "loadSession": true,
                "promptCapabilities": { "image": accepts_images(&Config::load().unwrap_or_default()), "audio": false, "embeddedContext": true },
                "mcpCapabilities": { "http": false, "sse": false },
            },
            "authMethods": [],
        })),
        "authenticate" => Ok(json!({})),
        "session/new" => new_session(app, params).await,
        "session/load" | "session/resume" => load_session(app, params).await,
        "session/set_config_option" => {
            let config_id = params
                .get("configId")
                .and_then(Value::as_str)
                .ok_or_else(|| RpcError::invalid_params("configId is missing"))?;
            set_option(app, params, config_id, params.get("value")).await
        }
        "session/set_model" => {
            set_option(app, params, "model", params.get("modelId")).await?;
            Ok(json!({}))
        }
        "session/set_mode" => {
            set_option(app, params, "mode", params.get("modeId")).await?;
            Ok(json!({}))
        }
        "session/prompt" => {
            let (session, token) = match reserved {
                Some(reserved) => reserved?,
                None => turn::reserve(app, params)?,
            };
            turn::prompt(app, session, token, params).await
        }
        _ => Err(RpcError::new(-32601, format!("unsupported method: {method}"))),
    }
}

/// Reasoning levels from the settings file, read fresh so a change applies at once.
fn levels() -> Vec<String> {
    Config::load().unwrap_or_default().provider.reasoning_levels
}

fn folder(params: &Value) -> Option<String> {
    params.get("cwd").and_then(Value::as_str).filter(|c| !c.trim().is_empty()).map(str::to_owned)
}

fn moon_instructions(params: &Value) -> String {
    params.pointer("/_meta/moonInstructions").and_then(Value::as_str).unwrap_or_default().to_owned()
}

async fn new_session(app: &Arc<App>, params: &Value) -> Result<Value, RpcError> {
    // A broken settings file must not make the agent look missing to the app;
    // the error is reported when the user sends a message instead.
    let cfg = Config::load().unwrap_or_else(|e| {
        eprintln!("harness-agent: using default settings: {e:#}");
        Config::default()
    });
    let mut models = llm::list_models(&app.http, &cfg.provider).await;
    let image_loaded = if cfg.provider.is_local() && rh_core::image::home().is_some() {
        if !models.iter().any(|m| rh_core::image::selected(m)) {
            models.push(rh_core::image::NAME.to_owned());
        }
        matches!(tokio::task::spawn_blocking(rh_core::image::status).await,
            Ok(Some(s)) if matches!(s.as_str(), "Loaded" | "Generating"))
    } else { false };
    *app.models.lock().unwrap() = models.clone();
    let cwd = folder(params).unwrap_or_else(|| {
        std::env::current_dir().map(|d| d.to_string_lossy().into_owned()).unwrap_or_else(|_| ".".into())
    });
    let state = State {
        id: uuid::Uuid::new_v4().to_string(),
        instructions: moon_instructions(params),
        cwd,
        model: if image_loaded {
            rh_core::image::NAME.to_owned()
        } else if cfg.provider.model.trim().is_empty() {
            models.iter().find(|id| !id.trim().is_empty()).cloned().unwrap_or_default()
        } else {
            cfg.provider.model.clone()
        },
        effort: session::default_effort(&cfg.provider.reasoning_levels),
        mode: session::MODE_ASK.to_owned(),
        messages: Vec::new(),
        used_tokens: 0,
        tokens_per_char: 0.0,
        touched: false,
        first_request: String::new(),
    };
    let result = json!({
        "sessionId": state.id,
        "configOptions": session::config_options(&state, &models, &cfg.provider.reasoning_levels),
    });
    let id = state.id.clone();
    let session = Arc::new(Session::new(state));
    *session.image_context.lock().unwrap() = turn::image::context(params);
    app.sessions.lock().unwrap().insert(id, session);
    Ok(result)
}

async fn load_session(app: &Arc<App>, params: &Value) -> Result<Value, RpcError> {
    let id = params
        .get("sessionId")
        .and_then(Value::as_str)
        .ok_or_else(|| RpcError::invalid_params("sessionId is missing"))?;
    let open = app.sessions.lock().unwrap().get(id).cloned();
    let session = match open {
        Some(session) => session,
        None => {
            let state = session::load(id).ok_or_else(|| RpcError::new(-32002, "session not found"))?;
            let session = Arc::new(Session::new(state));
            app.sessions.lock().unwrap().insert(id.to_owned(), session.clone());
            session
        }
    };
    let mut state = session.state.lock().await;
    *session.image_context.lock().unwrap() = turn::image::context(params);
    state.instructions = moon_instructions(params);
    if let Some(cwd) = folder(params) {
        state.cwd = cwd;
    }
    let models = app.models.lock().unwrap().clone();
    Ok(json!({
        "sessionId": state.id,
        "configOptions": session::config_options(&state, &models, &levels()),
    }))
}

async fn set_option(
    app: &Arc<App>,
    params: &Value,
    config_id: &str,
    value: Option<&Value>,
) -> Result<Value, RpcError> {
    let session = app.session(params)?;
    // The value arrives as plain text, or wrapped as {"type": ..., "value": ...}.
    let value = value
        .and_then(|v| v.as_str().or_else(|| v.get("value").and_then(Value::as_str)))
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .ok_or_else(|| RpcError::invalid_params("value is missing"))?;
    let mut state = session.state.lock().await;
    match config_id {
        "model" => state.model = value.to_owned(),
        "thought_level" if levels().iter().any(|l| l == value) => state.effort = value.to_owned(),
        "mode" if session::valid_mode(value) => state.mode = value.to_owned(),
        "thought_level" | "mode" => {
            return Err(RpcError::invalid_params(format!("{value} is not a choice for {config_id}")));
        }
        _ => return Err(RpcError::invalid_params(format!("unknown option: {config_id}"))),
    }
    if state.touched {
        if let Err(e) = session::save(&state) {
            eprintln!("harness-agent: could not save the session: {e}");
        }
    }
    let models = app.models.lock().unwrap().clone();
    Ok(json!({ "configOptions": session::config_options(&state, &models, &levels()) }))
}
