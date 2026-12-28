//! Streaming chat completions against an OpenAI-compatible server.

use std::time::{Duration, Instant};

use futures_util::StreamExt;
use rh_core::config::Provider;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone)]
pub struct ToolCallReq {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

#[derive(Debug, Default)]
pub struct Completion {
    pub content: String,
    pub tool_calls: Vec<ToolCallReq>,
    pub finish_reason: String,
    pub prompt_tokens: Option<u64>,
    pub completion_tokens: Option<u64>,
    /// Tokens per second while the server read the prompt; 0 when unknown.
    pub prompt_per_second: f64,
    /// Tokens per second while the reply was written; 0 when unknown.
    pub output_per_second: f64,
}

pub enum Delta<'a> {
    Text(&'a str),
    Reasoning(&'a str),
}

#[derive(Debug)]
pub enum LlmError {
    Cancelled,
    /// Nothing is listening at the address.
    Unreachable(String),
    /// The conversation no longer fits the model's context window.
    ContextOverflow(String),
    Other(String),
}

impl std::fmt::Display for LlmError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Cancelled => write!(f, "cancelled"),
            Self::Unreachable(m) | Self::ContextOverflow(m) | Self::Other(m) => write!(f, "{m}"),
        }
    }
}

pub fn http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(5))
        // A long prompt can take minutes to read before the first token arrives.
        .read_timeout(Duration::from_secs(900))
        .build()
        .expect("building the HTTP client")
}

fn authorize(request: reqwest::RequestBuilder, provider: &Provider) -> reqwest::RequestBuilder {
    if provider.api_key.trim().is_empty() {
        request
    } else {
        request.bearer_auth(provider.api_key.trim())
    }
}

/// Model ids the server offers, or an empty list if it cannot be reached quickly.
pub async fn list_models(http: &reqwest::Client, provider: &Provider) -> Vec<String> {
    let url = format!("{}/models", provider.base_url.trim_end_matches('/'));
    let request = authorize(http.get(url), provider).timeout(Duration::from_millis(1500));
    let Ok(response) = request.send().await else { return Vec::new() };
    let Ok(body) = response.json::<Value>().await else { return Vec::new() };
    body["data"]
        .as_array()
        .map(|models| {
            models.iter().filter_map(|m| m["id"].as_str()).map(str::to_owned).collect()
        })
        .unwrap_or_default()
}

/// Whether a server on this PC is up and has finished loading its model.
/// Only "nothing is listening" and llama-server's "still loading" (503) count as not ready;
/// servers without a `/health` page (other OpenAI-compatible programs) count as ready.
/// Remote servers are not probed; a failed request reports the problem instead.
pub async fn is_reachable(http: &reqwest::Client, provider: &Provider) -> bool {
    if !provider.is_local() {
        return true;
    }
    // Windows takes about two seconds to refuse a connection to a closed local port,
    // so "nothing is listening" is detected with a short connect attempt of our own.
    let root = provider.root_url();
    let authority = root
        .trim_start_matches("http://")
        .trim_start_matches("https://")
        .split('/')
        .next()
        .unwrap_or("")
        .to_owned();
    let address = if authority.contains(':') { authority } else { format!("{authority}:80") };
    // "localhost" can resolve to the IPv6 address first while the server listens on
    // IPv4 only, so IPv4 addresses are tried first and every address gets its turn.
    let mut addresses: Vec<std::net::SocketAddr> = match tokio::net::lookup_host(address).await {
        Ok(found) => found.collect(),
        Err(_) => return false,
    };
    addresses.sort_by_key(|a| !a.is_ipv4());
    let mut connected = false;
    for address in addresses {
        let connect = tokio::net::TcpStream::connect(address);
        if matches!(tokio::time::timeout(Duration::from_millis(400), connect).await, Ok(Ok(_))) {
            connected = true;
            break;
        }
    }
    if !connected {
        return false;
    }
    match http.get(format!("{root}/health")).timeout(Duration::from_millis(1500)).send().await {
        Ok(response) => response.status().as_u16() != 503,
        Err(_) => true,
    }
}

/// What to send as `reasoning_effort` for this level, or nothing at all. Nothing is sent
/// when no levels are offered: the model's template takes none, and one that checks
/// the value would refuse every request.
pub fn effort_to_send(provider: &Provider, effort: &str) -> Option<String> {
    if provider.reasoning_levels.is_empty() || effort.trim().is_empty() {
        return None;
    }
    Some(effort_value(provider, effort)).filter(|value| !value.trim().is_empty())
}

/// What to send as `reasoning_effort` for one of our levels.
pub fn effort_value(provider: &Provider, effort: &str) -> String {
    match effort {
        "minimal" => provider.minimal_effort.clone(),
        other => other.to_owned(),
    }
}

#[derive(Default)]
struct PartialCall {
    id: String,
    name: String,
    arguments: String,
}

/// Sends one chat request and streams the reply. `on_delta` is called for each piece of
/// visible text or reasoning as it arrives.
pub async fn stream_chat(
    http: &reqwest::Client,
    provider: &Provider,
    mut body: Value,
    cancel: &CancellationToken,
    on_delta: &mut (dyn FnMut(Delta<'_>) + Send),
) -> Result<Completion, LlmError> {
    body["stream"] = json!(true);
    body["stream_options"] = json!({ "include_usage": true });
    let url = format!("{}/chat/completions", provider.base_url.trim_end_matches('/'));
    let send = authorize(http.post(&url), provider).json(&body).send();
    let response = tokio::select! {
        _ = cancel.cancelled() => return Err(LlmError::Cancelled),
        result = send => result.map_err(|e| {
            if e.is_connect() {
                LlmError::Unreachable(format!(
                    "Could not reach the model server at {}. Is it running?",
                    provider.base_url
                ))
            } else {
                LlmError::Other(format!("The request to the model server failed: {e}"))
            }
        })?,
    };
    let status = response.status();
    if !status.is_success() {
        let text = response.text().await.unwrap_or_default();
        return Err(classify_error(status.as_u16(), &text));
    }

    let mut reply = Assembler::default();
    let mut buffer: Vec<u8> = Vec::new();
    let mut stream = response.bytes_stream();
    let mut first_chunk: Option<Instant> = None;
    let mut chunks = 0usize;
    let mut done = false;
    while !done {
        let chunk = tokio::select! {
            _ = cancel.cancelled() => return Err(LlmError::Cancelled),
            next = stream.next() => next,
        };
        let Some(chunk) = chunk else { break };
        let chunk = chunk
            .map_err(|e| LlmError::Unreachable(format!("The model server's reply was cut off: {e}")))?;
        first_chunk.get_or_insert_with(Instant::now);
        chunks += 1;
        buffer.extend_from_slice(&chunk);
        // Lines are split on the newline byte before decoding, so a character that
        // arrives in two pieces is never decoded half-way.
        while let Some(newline) = buffer.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = buffer.drain(..=newline).collect();
            if reply.line(&String::from_utf8_lossy(&line), on_delta)? {
                done = true;
                break;
            }
        }
    }
    if !done && !buffer.is_empty() {
        done = reply.line(&String::from_utf8_lossy(&buffer), on_delta)?;
    }
    if !done && reply.completion.finish_reason.is_empty() {
        return Err(LlmError::Unreachable(
            "The model server's reply ended before it was complete.".into(),
        ));
    }
    Ok(reply.finish(first_chunk.map(|at| at.elapsed()).unwrap_or_default(), chunks))
}

/// A speed from llama-server's `timings`. 0 when it is missing, was taken over no
/// tokens, or is not a real number.
fn server_speed(timings: &Value, rate: &str, count: &str) -> f64 {
    let counted = timings[count].as_u64() != Some(0);
    timings[rate].as_f64().filter(|r| counted && r.is_finite() && *r > 0.0).unwrap_or(0.0)
}

/// The shortest stream whose length says anything about how fast the reply was written.
const SHORTEST_CLOCKED: Duration = Duration::from_millis(250);

/// Tokens per second by the clock: `tokens` over a stream that ran for `time` from its
/// first piece and came in `chunks` pieces. 0 when that says nothing about the speed:
/// a reply that arrives all at once, or within a moment, was written before the clock
/// started, and dividing by the instant it took to arrive gives thousands a second.
fn clocked_speed(tokens: u64, time: Duration, chunks: usize) -> f64 {
    if chunks < 2 || time < SHORTEST_CLOCKED {
        return 0.0;
    }
    tokens as f64 / time.as_secs_f64()
}

/// Builds one reply out of the stream's lines.
#[derive(Default)]
struct Assembler {
    completion: Completion,
    calls: Vec<PartialCall>,
}

impl Assembler {
    /// Takes one line of the stream. Returns true when the server says the reply is finished.
    fn line(&mut self, line: &str, on_delta: &mut (dyn FnMut(Delta<'_>) + Send)) -> Result<bool, LlmError> {
        let line = line.trim();
        // Some llama-server builds report a failure part-way through as an `error:` line.
        if let Some(error) = line.strip_prefix("error:") {
            return Err(classify_error(500, error.trim()));
        }
        let Some(payload) = line.strip_prefix("data:") else { return Ok(false) };
        let payload = payload.trim();
        if payload == "[DONE]" {
            return Ok(true);
        }
        let Ok(event) = serde_json::from_str::<Value>(payload) else { return Ok(false) };
        if let Some(error) = event.get("error").filter(|e| !e.is_null()) {
            return Err(classify_error(500, &error.to_string()));
        }
        if let Some(usage) = event.get("usage").filter(|u| u.is_object()) {
            self.completion.prompt_tokens = usage["prompt_tokens"].as_u64();
            self.completion.completion_tokens = usage["completion_tokens"].as_u64();
        }
        // llama-server times itself and says so in the reply's last piece.
        if let Some(timings) = event.get("timings").filter(|t| t.is_object()) {
            self.completion.prompt_per_second = server_speed(timings, "prompt_per_second", "prompt_n");
            self.completion.output_per_second = server_speed(timings, "predicted_per_second", "predicted_n");
        }
        let Some(choice) = event["choices"].get(0) else { return Ok(false) };
        if let Some(reason) = choice["finish_reason"].as_str() {
            self.completion.finish_reason = reason.to_owned();
        }
        let delta = &choice["delta"];
        if let Some(text) = delta["reasoning_content"].as_str().filter(|t| !t.is_empty()) {
            on_delta(Delta::Reasoning(text));
        }
        if let Some(text) = delta["content"].as_str().filter(|t| !t.is_empty()) {
            self.completion.content.push_str(text);
            on_delta(Delta::Text(text));
        }
        for call in delta["tool_calls"].as_array().map(Vec::as_slice).unwrap_or_default() {
            let id = call["id"].as_str().filter(|s| !s.is_empty());
            // Servers normally number each call; without a number, a piece belongs to the
            // call with the same id, or else to the call being built.
            let index = match call["index"].as_u64() {
                Some(index) => (index as usize).min(MAX_TOOL_CALLS - 1),
                None => match id {
                    Some(id) => self.calls.iter().position(|c| c.id == id).unwrap_or(self.calls.len()),
                    None => self.calls.len().saturating_sub(1),
                },
            }
            .min(MAX_TOOL_CALLS - 1);
            while self.calls.len() <= index {
                self.calls.push(PartialCall::default());
            }
            let partial = &mut self.calls[index];
            if let Some(id) = id {
                partial.id = id.to_owned();
            }
            if let Some(name) = call["function"]["name"].as_str() {
                // Most servers send the name once; some repeat it whole in every piece.
                if partial.name != name {
                    partial.name.push_str(name);
                }
            }
            if let Some(arguments) = call["function"]["arguments"].as_str() {
                partial.arguments.push_str(arguments);
            }
        }
        Ok(false)
    }

    /// The finished reply. `streamed` is how long the stream ran from its first piece,
    /// and `chunks` how many pieces it came in.
    fn finish(mut self, streamed: Duration, chunks: usize) -> Completion {
        if self.completion.output_per_second == 0.0 {
            // The server did not time the reply, so go by the clock.
            self.completion.output_per_second =
                clocked_speed(self.completion.completion_tokens.unwrap_or(0), streamed, chunks);
        }
        self.completion.tool_calls = self
            .calls
            .into_iter()
            .filter(|c| !c.name.is_empty())
            .map(|c| ToolCallReq {
                id: if c.id.is_empty() { format!("call_{}", uuid::Uuid::new_v4().simple()) } else { c.id },
                name: c.name,
                arguments: if c.arguments.trim().is_empty() { "{}".into() } else { c.arguments },
            })
            .collect();
        self.completion
    }
}

/// More tool calls than this in one reply means the stream is nonsense.
const MAX_TOOL_CALLS: usize = 64;

fn classify_error(status: u16, text: &str) -> LlmError {
    let parsed = serde_json::from_str::<Value>(text).ok();
    let field = |pointer: &str| {
        parsed.as_ref().and_then(|v| v.pointer(pointer)).and_then(Value::as_str).map(str::to_owned)
    };
    let message = field("/error/message")
        .or_else(|| field("/message"))
        .unwrap_or_else(|| text.trim().chars().take(600).collect());
    let kind = format!(
        "{} {}",
        field("/error/code").or_else(|| field("/code")).unwrap_or_default(),
        field("/error/type").or_else(|| field("/type")).unwrap_or_default(),
    );
    let lower = message.to_ascii_lowercase();
    let overflow = kind.contains("context_length_exceeded")
        || kind.contains("exceed_context_size")
        || lower.contains("maximum context length")
        || (lower.contains("context")
            && (lower.contains("exceed") || lower.contains("too large") || lower.contains("too long")));
    if overflow {
        LlmError::ContextOverflow(format!("The conversation no longer fits the model: {message}"))
    } else {
        LlmError::Other(format!("The model server answered with an error ({status}): {message}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overflow_is_recognised() {
        let e = classify_error(
            400,
            r#"{"error":{"message":"request (70000 tokens) exceeds the available context size (65536 tokens)"}}"#,
        );
        assert!(matches!(e, LlmError::ContextOverflow(_)));
        assert!(matches!(classify_error(500, "boom"), LlmError::Other(_)));
    }

    fn feed(lines: &[&str]) -> Completion {
        feed_over(lines, Duration::ZERO)
    }

    /// A reply whose lines arrived one piece each, over `streamed`.
    fn feed_over(lines: &[&str], streamed: Duration) -> Completion {
        feed_in(lines, streamed, lines.len())
    }

    fn feed_in(lines: &[&str], streamed: Duration, chunks: usize) -> Completion {
        let mut reply = Assembler::default();
        let mut sink = |_: Delta<'_>| {};
        for line in lines {
            reply.line(line, &mut sink).unwrap();
        }
        reply.finish(streamed, chunks)
    }

    const USAGE: &str = r#""usage":{"prompt_tokens":100,"completion_tokens":40}"#;

    #[test]
    fn server_timings_are_read_from_whichever_piece_carries_them() {
        let timings = r#""timings":{"prompt_n":100,"prompt_per_second":250.5,"predicted_n":40,"predicted_per_second":36.75}"#;
        let with_usage = feed_over(
            &[
                r#"data: {"choices":[{"delta":{"content":"ok"},"finish_reason":"stop"}]}"#,
                &format!(r#"data: {{"choices":[],{USAGE},{timings}}}"#),
            ],
            Duration::from_secs(1),
        );
        assert_eq!(with_usage.prompt_per_second, 250.5);
        assert_eq!(with_usage.output_per_second, 36.75);
        assert_eq!(with_usage.completion_tokens, Some(40));

        let with_finish = feed(&[&format!(
            r#"data: {{"choices":[{{"delta":{{}},"finish_reason":"stop"}}],{timings}}}"#
        )]);
        assert_eq!(with_finish.prompt_per_second, 250.5);
        assert_eq!(with_finish.output_per_second, 36.75);
    }

    #[test]
    fn without_server_timings_the_output_speed_is_clocked() {
        let text = r#"data: {"choices":[{"delta":{"content":"ok"}}]}"#;
        let usage = format!(r#"data: {{"choices":[],{USAGE}}}"#);
        let clocked = feed_over(&[text, &usage], Duration::from_secs(2));
        assert_eq!(clocked.output_per_second, 20.0);
        assert_eq!(clocked.prompt_per_second, 0.0);
        // No token count: unknown.
        assert_eq!(feed_over(&[text, text], Duration::from_secs(2)).output_per_second, 0.0);
        assert_eq!(feed_over(&[], Duration::ZERO).output_per_second, 0.0);
    }

    #[test]
    fn a_reply_that_arrives_at_once_has_no_clocked_speed() {
        let text = r#"data: {"choices":[{"delta":{"content":"ok"}}]}"#;
        let usage = format!(r#"data: {{"choices":[],{USAGE}}}"#);
        // The whole reply in one piece, read in a few microseconds: 40 tokens were not
        // written at a million a second.
        assert_eq!(feed_in(&[text, &usage], Duration::from_micros(40), 1).output_per_second, 0.0);
        // In one piece, however long that piece took to arrive.
        assert_eq!(feed_in(&[text, &usage], Duration::from_secs(2), 1).output_per_second, 0.0);
        // In several pieces, but all within a moment.
        assert_eq!(feed_over(&[text, &usage], Duration::from_millis(249)).output_per_second, 0.0);
        assert_eq!(feed_over(&[text, &usage], Duration::ZERO).output_per_second, 0.0);
        // Long enough to tell.
        assert_eq!(feed_over(&[text, &usage], Duration::from_millis(250)).output_per_second, 160.0);
    }

    #[test]
    fn server_speeds_that_mean_nothing_become_zero() {
        let odd = feed_over(
            &[
                // Nothing was read (the prompt was already in the server's memory), and the
                // writing speed is not a number.
                r#"data: {"choices":[],"timings":{"prompt_n":0,"prompt_per_second":1000000.0,"predicted_n":5,"predicted_per_second":null}}"#,
                &format!(r#"data: {{"choices":[],{USAGE}}}"#),
            ],
            Duration::from_secs(4),
        );
        assert_eq!(odd.prompt_per_second, 0.0);
        assert_eq!(odd.output_per_second, 10.0);
        let negative = feed(&[r#"data: {"choices":[],"timings":{"prompt_per_second":-3.0,"predicted_per_second":"fast"}}"#]);
        assert_eq!(negative.prompt_per_second, 0.0);
        assert_eq!(negative.output_per_second, 0.0);
    }

    #[test]
    fn tool_calls_are_assembled_from_pieces() {
        let done = feed(&[
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"a","function":{"name":"read_file","arguments":"{\"pa"}}]}}]}"#,
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"th\":\"x\"}"}}]}}]}"#,
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":1,"id":"b","function":{"name":"list_dir","arguments":""}}]},"finish_reason":"tool_calls"}]}"#,
            r#"data: {"choices":[],"usage":{"prompt_tokens":10,"completion_tokens":5}}"#,
        ]);
        assert_eq!(done.tool_calls.len(), 2);
        assert_eq!(done.tool_calls[0].arguments, r#"{"path":"x"}"#);
        assert_eq!(done.tool_calls[1].name, "list_dir");
        assert_eq!(done.tool_calls[1].arguments, "{}");
        assert_eq!(done.finish_reason, "tool_calls");
        assert_eq!(done.prompt_tokens, Some(10));
    }

    #[test]
    fn pieces_without_a_number_join_the_call_being_built() {
        let done = feed(&[
            r#"data: {"choices":[{"delta":{"tool_calls":[{"id":"a","function":{"name":"read_file","arguments":"{\"path\""}}]}}]}"#,
            r#"data: {"choices":[{"delta":{"tool_calls":[{"function":{"name":"read_file","arguments":":\"x\"}"}}]}}]}"#,
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":4000000000,"function":{"arguments":""}}]}}]}"#,
        ]);
        assert_eq!(done.tool_calls.len(), 1);
        assert_eq!(done.tool_calls[0].name, "read_file");
        assert_eq!(done.tool_calls[0].arguments, r#"{"path":"x"}"#);
    }

    #[test]
    fn errors_inside_the_stream_are_reported() {
        let mut reply = Assembler::default();
        let mut sink = |_: Delta<'_>| {};
        assert!(reply.line(r#"error: {"message":"slot unavailable"}"#, &mut sink).is_err());
        assert!(reply.line(r#"data: {"error":{"message":"boom"}}"#, &mut sink).is_err());
        assert!(reply.line("data: [DONE]", &mut sink).unwrap());
        assert!(matches!(
            classify_error(400, r#"{"error":{"message":"This model's maximum context length is 8192 tokens."}}"#),
            LlmError::ContextOverflow(_)
        ));
    }

    #[test]
    fn no_effort_is_sent_when_no_levels_are_offered() {
        let mut p = Provider::default();
        assert_eq!(effort_to_send(&p, "minimal").as_deref(), Some("off"));
        assert_eq!(effort_to_send(&p, "high").as_deref(), Some("high"));
        assert_eq!(effort_to_send(&p, ""), None);
        p.minimal_effort = String::new();
        assert_eq!(effort_to_send(&p, "minimal"), None);
        p.reasoning_levels.clear();
        assert_eq!(effort_to_send(&p, "high"), None);
    }

    #[test]
    fn minimal_effort_maps_to_provider_value() {
        let p = Provider::default();
        assert_eq!(effort_value(&p, "minimal"), "off");
        assert_eq!(effort_value(&p, "high"), "high");
    }
}
