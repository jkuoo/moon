//! Plain chat turns: streaming, what is sent to the model, and model errors.

use std::collections::BTreeSet;
use std::time::Duration;

use rh_e2e::*;
use serde_json::{Value, json};

/// A valid 1x1 PNG.
const TINY_PNG: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";

#[test]
fn chat_text_is_streamed_as_message_chunks() {
    let mut fx = Fixture::start();
    fx.mock
        .push(Sse::new().text("Hel").text("lo, ").text("wor").text("ld!").end_stop());

    let result = fx.prompt("say hello");

    assert_eq!(result["stopReason"], "end_turn", "result: {result}");
    assert_eq!(fx.agent.message_text(), "Hello, world!");
    for note in fx.agent.notifications.iter().filter(|n| n["method"] == "session/update") {
        assert_eq!(note["params"]["sessionId"], fx.sid.as_str(), "update for another session: {note}");
    }
    for chunk in fx.agent.updates_of("agent_message_chunk") {
        assert_eq!(chunk["content"]["type"], "text", "chunk: {chunk}");
    }
}

#[test]
fn reasoning_is_streamed_as_thought_chunks() {
    let mut fx = Fixture::start();
    fx.mock.push(
        Sse::new()
            .reasoning("Let me ")
            .reasoning("think ")
            .reasoning("about it.")
            .text("The answer ")
            .text("is 4.")
            .end_stop(),
    );

    let result = fx.prompt("what is 2+2?");

    assert_eq!(result["stopReason"], "end_turn", "result: {result}");
    assert_eq!(fx.agent.thought_text(), "Let me think about it.");
    assert_eq!(fx.agent.message_text(), "The answer is 4.");
    for chunk in fx.agent.updates_of("agent_thought_chunk") {
        assert_eq!(chunk["content"]["type"], "text", "chunk: {chunk}");
    }
}

#[test]
fn prompt_result_reports_token_usage() {
    let mut fx = Fixture::start();
    fx.mock.push(Sse::new().text("ok").end_with_usage("stop", 1200, 34));

    let result = fx.prompt("hi");

    assert_eq!(result["stopReason"], "end_turn", "result: {result}");
    assert_eq!(result["usage"]["inputTokens"], 1200, "result: {result}");
    assert_eq!(result["usage"]["outputTokens"], 34, "result: {result}");
}

#[test]
fn usage_update_reports_used_tokens_and_context_window() {
    let mut fx = Fixture::start();
    fx.mock.push(Sse::new().text("ok").end_with_usage("stop", 1200, 34));

    fx.prompt("hi");
    fx.agent.settle(Duration::from_millis(300));

    let updates = fx.agent.updates_of("usage_update");
    let last = updates.last().expect("the agent sent no `usage_update`");
    assert!(last["used"].is_number(), "usage_update: {last}");
    assert!(last["used"].as_f64().unwrap() > 0.0, "usage_update: {last}");
    assert_eq!(last["size"], 65536, "size must be the context window: {last}");
}

#[test]
fn model_request_has_the_contract_shape() {
    let mut fx = Fixture::start();
    fx.mock.push(say("fine"));

    fx.prompt("a question for the model");

    assert!(
        fx.mock.hits().iter().any(|h| h == "POST /v1/chat/completions"),
        "the server saw: {:?}",
        fx.mock.hits()
    );
    assert_eq!(fx.mock.requests().len(), 1, "a plain answer needs exactly one model request");
    let req = fx.mock.request(0);
    assert_eq!(req["model"], "mock-model");
    assert_eq!(req["stream"], true);
    assert_eq!(req["stream_options"]["include_usage"], true, "stream_options: {}", req["stream_options"]);
    assert_eq!(req["reasoning_effort"], "low", "default thought level is low");
    assert!(req["max_tokens"].as_u64().is_some_and(|n| n > 0), "max_tokens: {}", req["max_tokens"]);

    let msgs = messages(&req);
    assert_eq!(msgs[0]["role"], "system", "first message must be the system message");
    assert!(!text_of(&msgs[0]).is_empty(), "system message is empty");
    let last = msgs.last().unwrap();
    assert_eq!(last["role"], "user", "last message: {last}");
    assert!(text_of(last).contains("a question for the model"), "last message: {last}");

    let names: BTreeSet<String> = req["tools"]
        .as_array()
        .expect("`tools` must be an array")
        .iter()
        .map(|t| {
            assert_eq!(t["type"], "function", "tool: {t}");
            t["function"]["name"].as_str().unwrap_or("").to_string()
        })
        .collect();
    let expected: BTreeSet<String> = [
        "read_file", "list_dir", "search_text", "find_files", "edit_file", "write_file", "run_command",
        "update_plan",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    assert_eq!(names, expected);
}

#[test]
fn thought_level_setting_is_sent_as_reasoning_effort() {
    let mut fx = Fixture::start();
    fx.set_option("thought_level", "high").expect("set thought_level");
    fx.mock.push(say("one"));
    fx.prompt("first");
    assert_eq!(fx.mock.request(0)["reasoning_effort"], "high");

    fx.set_option("thought_level", "xhigh").expect("set thought_level");
    fx.mock.push(say("two"));
    fx.prompt("second");
    assert_eq!(fx.mock.request(1)["reasoning_effort"], "xhigh");
}

#[test]
fn custom_reasoning_level_is_sent_as_is() {
    let mut fx = Fixture::start_with(
        |config| {
            config.reasoning_levels = Some(["minimal", "low", "medium", "high"].iter().map(|s| s.to_string()).collect())
        },
        &[],
    );
    fx.set_option("thought_level", "medium").expect("set thought_level");
    fx.mock.push(say("ok"));

    fx.prompt("hi");

    assert_eq!(fx.mock.request(0)["reasoning_effort"], "medium");
}

#[test]
fn request_rejected_for_reasoning_effort_is_retried_once_without_it() {
    let mut fx = Fixture::start();
    fx.mock.push(Reply::Status(
        400,
        r#"{"error":{"message":"reasoning_effort \"low\" is not supported by the chat template"}}"#.to_string(),
    ));
    fx.mock.push(say("worked the second time"));

    let result = fx.prompt("hi");

    assert_eq!(result["stopReason"], "end_turn", "result: {result}");
    assert_eq!(fx.agent.message_text(), "worked the second time");
    assert_eq!(fx.mock.requests().len(), 2, "one rejected request plus exactly one retry");
    assert_eq!(fx.mock.request(0)["reasoning_effort"], "low");
    assert!(
        fx.mock.request(1).get("reasoning_effort").is_none(),
        "the retry must leave reasoning_effort out, it sent {}",
        fx.mock.request(1)["reasoning_effort"]
    );
    assert_eq!(
        messages(&fx.mock.request(0)),
        messages(&fx.mock.request(1)),
        "the retry must carry the same conversation"
    );
}

#[test]
fn health_404_counts_as_ready() {
    let mut fx = Fixture::start();
    fx.mock.set_health(404);
    fx.mock.push(say("ready"));

    let result = fx.prompt("hi");

    assert_eq!(result["stopReason"], "end_turn", "result: {result}");
    assert_eq!(fx.agent.message_text(), "ready");
}

#[test]
fn health_503_fails_the_prompt_and_agent_stays_usable() {
    let mut fx = Fixture::start();
    fx.mock.set_health(503);
    fx.mock.push(say("ready now"));

    let answer = fx.agent.try_prompt(&fx.sid, "hi");

    let err = answer.expect_err("a server that is not ready (503 from /health, autostart off) must fail the prompt");
    let message = err["message"].as_str().unwrap_or("");
    assert!(message.trim().len() >= 10 && message.contains(' '), "error message is not readable text: {err}");
    assert!(fx.mock.requests().is_empty(), "no chat request should be sent to a server that is not ready");
    assert!(
        fx.mock.hits().iter().any(|h| h == "GET /health"),
        "expected GET /health, the server saw: {:?}",
        fx.mock.hits()
    );

    fx.mock.set_health(200);
    fx.agent.clear_events();
    let result = fx.prompt("are you there?");
    assert_eq!(result["stopReason"], "end_turn", "result: {result}");
    assert_eq!(fx.agent.message_text(), "ready now");
}

#[test]
fn no_reasoning_effort_is_sent_when_no_levels_are_configured() {
    let mut fx = Fixture::start_with(|config| config.reasoning_levels = Some(Vec::new()), &[]);
    let offered: Vec<&str> =
        fx.config_options.as_array().unwrap().iter().filter_map(|o| o["category"].as_str()).collect();
    assert_eq!(offered, ["model", "mode"], "options: {}", fx.config_options);
    fx.set_option("thought_level", "low").expect_err("there are no levels to choose");
    fx.mock.push(say("ok"));

    fx.prompt("hi");

    let request = fx.mock.request(0);
    assert!(request.get("reasoning_effort").is_none(), "reasoning_effort was sent: {request}");
}

#[test]
fn a_single_minimal_level_is_the_default_and_sent_as_off() {
    let mut fx = Fixture::start_with(|config| config.reasoning_levels = Some(vec!["minimal".to_string()]), &[]);
    let thought = option_by_category(&fx.config_options, "thought_level");
    assert_eq!(thought["currentValue"], "minimal", "thought option: {thought}");
    assert_eq!(option_values(thought), ["minimal"]);
    fx.mock.push(say("ok"));

    fx.prompt("hi");

    assert_eq!(fx.mock.request(0)["reasoning_effort"], "off");
}

#[test]
fn minimal_thought_level_is_sent_as_off() {
    let mut fx = Fixture::start();
    fx.set_option("thought_level", "minimal").expect("set thought_level");
    fx.mock.push(say("ok"));

    fx.prompt("hi");

    assert_eq!(fx.mock.request(0)["reasoning_effort"], "off");
}

#[test]
fn model_chosen_with_set_config_option_is_used_for_the_next_request() {
    let mut fx = Fixture::start();
    let model_id = option_by_category(&fx.config_options, "model")["id"]
        .as_str()
        .expect("model option has a string id")
        .to_string();
    fx.set_option(&model_id, "other").expect("set model");
    fx.mock.push(say("ok"));

    fx.prompt("hi");

    assert_eq!(fx.mock.request(0)["model"], "other");
}

#[test]
fn model_chosen_with_set_model_is_used_for_the_next_request() {
    let mut fx = Fixture::start();
    fx.agent
        .request("session/set_model", json!({"sessionId": fx.sid, "modelId": "other"}))
        .expect("session/set_model");
    fx.mock.push(say("ok"));

    fx.prompt("hi");

    assert_eq!(fx.mock.request(0)["model"], "other");
}

#[test]
fn image_block_is_forwarded_as_image_url_part() {
    let mut fx = Fixture::start();
    fx.mock.push(say("a single pixel"));

    let id = fx.agent.start_prompt_blocks(
        &fx.sid,
        json!([
            {"type": "text", "text": "what is in this picture?"},
            {"type": "image", "data": TINY_PNG, "mimeType": "image/png"},
        ]),
    );
    let result = fx.agent.wait_response(id, PROMPT_TIMEOUT).expect("prompt with an image");

    assert_eq!(result["stopReason"], "end_turn", "result: {result}");
    let req = fx.mock.request(0);
    let msgs = messages(&req);
    let user = msgs.iter().rev().find(|m| m["role"] == "user").expect("a user message");
    let parts = user["content"]
        .as_array()
        .unwrap_or_else(|| panic!("user content must be a list of parts when an image is attached: {user}"));
    let image = parts
        .iter()
        .find(|p| p["type"] == "image_url")
        .unwrap_or_else(|| panic!("no image_url part in {user}"));
    assert_eq!(
        image["image_url"]["url"],
        Value::String(format!("data:image/png;base64,{TINY_PNG}")),
        "image part: {image}"
    );
    assert!(
        parts
            .iter()
            .any(|p| p["type"] == "text" && p["text"].as_str().is_some_and(|t| t.contains("what is in this picture?"))),
        "no text part with the prompt text in {user}"
    );
}

#[test]
fn second_prompt_carries_the_first_exchange() {
    let mut fx = Fixture::start();
    fx.mock.push(say("the first answer"));
    fx.prompt("the first question");
    fx.mock.push(say("the second answer"));

    fx.prompt("the second question");

    let req = fx.mock.request(1);
    assert_eq!(messages(&req)[0]["role"], "system");
    let q1 = find_message(&req, 1, "user", "the first question").expect("first question missing from request 2");
    let a1 = find_message(&req, q1 + 1, "assistant", "the first answer")
        .expect("first answer missing from request 2 (or out of order)");
    let q2 = find_message(&req, a1 + 1, "user", "the second question")
        .expect("second question missing from request 2 (or out of order)");
    assert_eq!(q2, messages(&req).len() - 1, "the new question must be the last message");
}

#[test]
fn model_server_error_fails_the_prompt_and_agent_stays_usable() {
    let mut fx = Fixture::start();
    fx.mock.fail_chat(Some((
        500,
        r#"{"error":{"message":"the mock model exploded","type":"server_error"}}"#,
    )));

    let answer = fx.agent.try_prompt(&fx.sid, "hi");

    let err = answer.expect_err("a model server error must fail the prompt with a JSON-RPC error");
    let message = err["message"].as_str().unwrap_or("");
    assert!(message.trim().len() >= 10 && message.contains(' '), "error message is not readable text: {err}");
    assert!(fx.agent.is_running(), "the agent exited after a model server error");

    fx.mock.fail_chat(None);
    fx.mock.push(say("back again"));
    fx.agent.clear_events();
    let result = fx.prompt("are you there?");
    assert_eq!(result["stopReason"], "end_turn", "result: {result}");
    assert_eq!(fx.agent.message_text(), "back again");
}

#[test]
fn unreachable_server_fails_the_prompt_with_readable_error_and_agent_stays_usable() {
    let mut fx = Fixture::start();
    // The agent re-reads config.toml at each prompt.
    ConfigToml::new(&unreachable_base_url()).write(fx.home.path());

    let answer = fx.agent.try_prompt(&fx.sid, "hi");

    let err = answer.expect_err("an unreachable model server must fail the prompt with a JSON-RPC error");
    let message = err["message"].as_str().unwrap_or("");
    assert!(message.trim().len() >= 10 && message.contains(' '), "error message is not readable text: {err}");
    assert!(fx.agent.is_running(), "the agent exited after failing to reach the model server");

    ConfigToml::new(&fx.mock.base_url()).write(fx.home.path());
    fx.mock.push(say("back again"));
    fx.agent.clear_events();
    let result = fx.prompt("are you there?");
    assert_eq!(result["stopReason"], "end_turn", "result: {result}");
    assert_eq!(fx.agent.message_text(), "back again");
}

#[test]
fn refused_image_is_retried_as_text_and_not_sent_again() {
    let mut fx = Fixture::start();
    fx.mock.push(Reply::Status(
        400,
        r#"{"error":{"message":"image input is not supported - hint: if this is unexpected, you may need to provide the mmproj"}}"#
            .to_string(),
    ));
    fx.mock.push(say("I cannot see pictures."));
    let question = "look at this picture 6120";

    let id = fx.agent.start_prompt_blocks(
        &fx.sid,
        json!([
            {"type": "text", "text": question},
            {"type": "image", "data": TINY_PNG, "mimeType": "image/png"},
        ]),
    );
    let result = fx
        .agent
        .wait_response(id, PROMPT_TIMEOUT)
        .expect("the prompt must succeed after the retry without the image");

    assert_eq!(result["stopReason"], "end_turn", "result: {result}");
    // The agent may put its own note about the dropped image in front of the answer.
    let shown = fx.agent.message_text();
    assert!(shown.ends_with("I cannot see pictures."), "visible text: {shown:?}");
    assert_eq!(fx.mock.requests().len(), 2, "one refused request plus exactly one retry");
    assert!(has_image_part(&fx.mock.request(0)), "the first request should carry the image");
    let retry = fx.mock.request(1);
    assert!(!has_image_part(&retry), "the retry must not contain an image_url part");
    let msgs = messages(&retry);
    let user = msgs.iter().rev().find(|m| m["role"] == "user").expect("a user message in the retry");
    let text = text_of(user);
    assert!(text.contains(question), "the retry lost the question: {user}");
    assert!(
        text.trim().len() > question.len(),
        "the image should be replaced by a text part saying so, the retry has only: {user}"
    );

    fx.mock.push(say("Still no pictures."));
    let result = fx.prompt("and now?");
    assert_eq!(result["stopReason"], "end_turn", "result: {result}");
    assert_eq!(fx.mock.requests().len(), 3);
    assert!(
        !has_image_part(&fx.mock.request(2)),
        "the next prompt must not send the refused image again"
    );
    assert!(find_message(&fx.mock.request(2), 1, "user", question).is_some(), "the first question was lost");
}

fn assert_readable_error(err: &Value) {
    let message = err["message"].as_str().unwrap_or("");
    assert!(message.trim().len() >= 10 && message.contains(' '), "error message is not readable text: {err}");
}

#[test]
fn error_line_in_the_stream_fails_the_prompt_and_agent_stays_usable() {
    let mut fx = Fixture::start();
    fx.mock.push(
        Sse::new()
            .text("Starting to ans")
            .raw("error: {\"message\":\"slot failed\"}\n\n")
            .close(),
    );

    let answer = fx.agent.try_prompt(&fx.sid, "hi");

    let err = answer.expect_err("an `error:` line in the stream must fail the prompt with a JSON-RPC error");
    assert_readable_error(&err);
    assert!(fx.agent.is_running(), "the agent exited after a stream error");

    fx.mock.push(say("back again"));
    fx.agent.clear_events();
    let result = fx.prompt("are you there?");
    assert_eq!(result["stopReason"], "end_turn", "result: {result}");
    assert_eq!(fx.agent.message_text(), "back again");
}

#[test]
fn stream_that_closes_without_finish_or_done_fails_the_prompt() {
    let mut fx = Fixture::start();
    fx.mock.push(Sse::new().text("Half an ans").text("wer and then noth").close());

    let answer = fx.agent.try_prompt(&fx.sid, "hi");

    let err = answer.expect_err(
        "a stream that ends with no finish_reason and no [DONE] must fail the prompt, not count as an answer",
    );
    assert_readable_error(&err);
    assert!(fx.agent.is_running(), "the agent exited after a cut-off stream");

    fx.mock.push(say("back again"));
    fx.agent.clear_events();
    let result = fx.prompt("are you there?");
    assert_eq!(result["stopReason"], "end_turn", "result: {result}");
    assert_eq!(fx.agent.message_text(), "back again");
}

/// The model cannot tell from its tools whether it sees pictures, so it is told.
#[test]
fn the_model_is_told_whether_it_can_see_pictures() {
    for (mmproj, says, must_not_say) in [
        (r"C:\models\mmproj.gguf", "You can see pictures", "cannot see pictures"),
        ("", "cannot see pictures", "You can see pictures"),
    ] {
        let mut fx = Fixture::start_with(|config| config.mmproj_path = Some(mmproj.to_string()), &[]);
        fx.turn(vec![Sse::new().text("ok").end_stop()]);
        let system = text_of(&messages(&fx.mock.request(0))[0]);
        assert!(system.contains(says), "mmproj {mmproj:?}: {system}");
        assert!(!system.contains(must_not_say), "mmproj {mmproj:?}: {system}");
    }
}
