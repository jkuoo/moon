//! Handshake, session creation, config options, and JSON-RPC error handling.

use std::time::{Duration, Instant};

use rh_e2e::*;
use serde_json::json;

const FAST: Duration = Duration::from_secs(3);

fn sorted(mut v: Vec<String>) -> Vec<String> {
    v.sort();
    v
}

fn strings(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

#[test]
fn initialize_reports_protocol_version_and_capabilities() {
    let home = temp_dir("home");
    let mock = MockLlm::start();
    ConfigToml::new(&mock.base_url()).write(home.path());
    let mut agent = Agent::spawn(home.path());

    let result = agent.initialize();

    assert_eq!(result["protocolVersion"], 1, "result: {result}");
    let caps = &result["agentCapabilities"];
    assert_eq!(caps["loadSession"], true, "result: {result}");
    // A fresh local profile has no vision projector until one is selected.
    assert_eq!(caps["promptCapabilities"]["image"], false, "result: {result}");
    let http = &caps["mcpCapabilities"]["http"];
    assert!(http.is_null() || http == false, "mcpCapabilities.http must be false or absent: {result}");
    let auth = &result["authMethods"];
    assert!(
        auth.is_null() || auth.as_array().is_some_and(|a| a.is_empty()),
        "authMethods must be empty or absent: {result}"
    );
}

fn image_capability_with_mmproj_path(mmproj_path: &str) -> serde_json::Value {
    let home = temp_dir("home");
    let mock = MockLlm::start();
    let mut config = ConfigToml::new(&mock.base_url());
    config.mmproj_path = Some(mmproj_path.to_string());
    config.write(home.path());
    let mut agent = Agent::spawn(home.path());
    let result = agent.initialize();
    result["agentCapabilities"]["promptCapabilities"]["image"].clone()
}

#[test]
fn initialize_reports_no_image_support_when_mmproj_path_is_empty() {
    assert_eq!(image_capability_with_mmproj_path(""), false);
}

#[test]
fn initialize_reports_image_support_when_mmproj_path_is_set() {
    assert_eq!(image_capability_with_mmproj_path(r"C:\models\mock-mmproj.gguf"), true);
}

#[test]
fn available_commands_arrive_before_the_session_new_response() {
    // The fixture stops reading at the session/new response, so whatever is
    // in `notifications` now arrived before it.
    let fx = Fixture::start();

    let update = fx
        .agent
        .notifications
        .iter()
        .find(|n| {
            n["method"] == "session/update"
                && n["params"]["update"]["sessionUpdate"] == "available_commands_update"
        })
        .expect("no available_commands_update arrived before the session/new response");
    assert_eq!(update["params"]["sessionId"], fx.sid.as_str(), "notification: {update}");
    let commands = update["params"]["update"]["availableCommands"]
        .as_array()
        .unwrap_or_else(|| panic!("available_commands_update has no availableCommands array: {update}"));
    assert!(
        commands.iter().any(|c| c["name"] == "compact"),
        "no command named `compact` in {update}"
    );
}

#[test]
fn empty_prompt_is_an_error_and_never_reaches_the_model() {
    let mut fx = Fixture::start();

    let id = fx.agent.start_prompt_blocks(&fx.sid, json!([]));
    let err = fx
        .agent
        .wait_response(id, RESPONSE_TIMEOUT)
        .expect_err("a prompt with no blocks must be answered with a JSON-RPC error");
    assert_eq!(err["code"], -32602, "error for `prompt: []`: {err}");

    let err = fx
        .agent
        .try_prompt(&fx.sid, "  \n\t  ")
        .expect_err("a prompt of only whitespace must be answered with a JSON-RPC error");
    assert_eq!(err["code"], -32602, "error for a whitespace-only prompt: {err}");

    assert!(fx.mock.requests().is_empty(), "an empty prompt must not be sent to the model");
    assert!(fx.agent.is_running(), "the agent exited after an empty prompt");

    fx.mock.push(say("still here"));
    let result = fx.prompt("a real question");
    assert_eq!(result["stopReason"], "end_turn", "result: {result}");
    assert_eq!(fx.agent.message_text(), "still here");
}

#[test]
fn session_new_returns_session_id_and_the_three_config_options() {
    let fx = Fixture::start();
    assert!(!fx.sid.is_empty());

    let model = option_by_category(&fx.config_options, "model");
    assert_eq!(model["type"], "select", "model option: {model}");
    assert_eq!(model["currentValue"], "mock-model", "model option: {model}");
    assert!(option_values(model).contains(&"mock-model".to_string()), "model option: {model}");

    let thought = option_by_category(&fx.config_options, "thought_level");
    assert_eq!(thought["id"], "thought_level", "thought option: {thought}");
    assert_eq!(
        sorted(option_values(thought)),
        sorted(strings(&["minimal", "low", "high", "xhigh"])),
        "thought option: {thought}"
    );
    assert_eq!(thought["currentValue"], "low", "thought option: {thought}");

    let mode = option_by_category(&fx.config_options, "mode");
    assert_eq!(mode["id"], "mode", "mode option: {mode}");
    assert_eq!(
        sorted(option_values(mode)),
        sorted(strings(&["default", "full-access"])),
        "mode option: {mode}"
    );
    assert_eq!(mode["currentValue"], "default", "mode option: {mode}");
}

#[test]
fn thought_levels_come_from_reasoning_levels_in_config() {
    let mut fx = Fixture::start_with(
        |config| config.reasoning_levels = Some(strings(&["minimal", "low", "medium", "high"])),
        &[],
    );

    let thought = option_by_category(&fx.config_options, "thought_level");
    assert_eq!(
        option_values(thought),
        strings(&["minimal", "low", "medium", "high"]),
        "thought option: {thought}"
    );

    let result = fx.set_option("thought_level", "medium").expect("medium is in the configured list");
    let thought = option_by_category(&result["configOptions"], "thought_level");
    assert_eq!(thought["currentValue"], "medium", "result: {result}");
    fx.set_option("thought_level", "xhigh")
        .expect_err("xhigh is not in the configured list, so it must be an error");
}

#[test]
fn session_new_lists_the_models_the_server_reports() {
    let fx = Fixture::start();

    let model = option_by_category(&fx.config_options, "model");
    let values = option_values(model);
    assert!(values.contains(&"mock-model".to_string()), "model option: {model}");
    assert!(values.contains(&"other".to_string()), "model option: {model}");
    assert!(
        fx.mock.hits().iter().any(|h| h == "GET /v1/models"),
        "expected GET /v1/models, the server saw: {:?}",
        fx.mock.hits()
    );
}

#[test]
fn session_new_still_answers_when_models_endpoint_fails() {
    let home = temp_dir("home");
    let cwd = temp_dir("cwd");
    let mock = MockLlm::start();
    mock.break_models(500);
    ConfigToml::new(&mock.base_url()).write(home.path());
    let mut agent = Agent::spawn(home.path());
    agent.initialize();

    let (_sid, result) = agent.new_session(cwd.path());

    let model = option_by_category(&result["configOptions"], "model");
    assert_eq!(model["currentValue"], "mock-model", "model option: {model}");
    assert!(option_values(model).contains(&"mock-model".to_string()), "model option: {model}");
}

#[test]
fn discovery_handshake_is_fast_and_agent_exits_when_stdin_closes() {
    let home = temp_dir("home");
    let cwd = temp_dir("cwd");
    let mock = MockLlm::start();
    ConfigToml::new(&mock.base_url()).write(home.path());

    let start = Instant::now();
    let mut agent = Agent::spawn(home.path());
    agent.initialize();
    let init_took = start.elapsed();
    let t = Instant::now();
    agent.new_session(cwd.path());
    let new_took = t.elapsed();

    assert!(init_took < FAST, "initialize (including process start) took {init_took:?}");
    assert!(new_took < FAST, "session/new took {new_took:?}");

    agent.close_stdin();
    let status = agent.wait_exit(Duration::from_secs(5));
    assert!(status.is_some(), "the agent was still running 5 s after its stdin closed");
}

#[test]
fn session_new_answers_within_3s_when_server_unreachable() {
    let home = temp_dir("home");
    let cwd = temp_dir("cwd");
    ConfigToml::new(&unreachable_base_url()).write(home.path());

    let start = Instant::now();
    let mut agent = Agent::spawn(home.path());
    agent.initialize();
    let init_took = start.elapsed();
    let t = Instant::now();
    let (_sid, result) = agent.new_session(cwd.path());
    let new_took = t.elapsed();

    assert!(init_took < FAST, "initialize (including process start) took {init_took:?}");
    assert!(new_took < FAST, "session/new took {new_took:?} with the model server unreachable");
    let model = option_by_category(&result["configOptions"], "model");
    assert_eq!(model["currentValue"], "mock-model", "model option: {model}");
    assert!(option_values(model).contains(&"mock-model".to_string()), "model option: {model}");
    option_by_category(&result["configOptions"], "thought_level");
    option_by_category(&result["configOptions"], "mode");
}

#[test]
fn agent_exits_after_stdin_closes_even_when_server_unreachable() {
    let home = temp_dir("home");
    let cwd = temp_dir("cwd");
    ConfigToml::new(&unreachable_base_url()).write(home.path());
    let mut agent = Agent::spawn(home.path());
    agent.initialize();
    agent.new_session(cwd.path());

    agent.close_stdin();

    let status = agent.wait_exit(Duration::from_secs(5));
    assert!(status.is_some(), "the agent was still running 5 s after its stdin closed");
}

#[test]
fn set_config_option_returns_updated_options() {
    let mut fx = Fixture::start();

    let result = fx.set_option("thought_level", "high").expect("set thought_level");
    let thought = option_by_category(&result["configOptions"], "thought_level");
    assert_eq!(thought["currentValue"], "high", "result: {result}");

    let result = fx.set_option("mode", "full-access").expect("set mode");
    let mode = option_by_category(&result["configOptions"], "mode");
    assert_eq!(mode["currentValue"], "full-access", "result: {result}");
    // The earlier change is still there.
    let thought = option_by_category(&result["configOptions"], "thought_level");
    assert_eq!(thought["currentValue"], "high", "result: {result}");

    let model_id = option_by_category(&fx.config_options, "model")["id"]
        .as_str()
        .expect("model option has a string id")
        .to_string();
    let result = fx.set_option(&model_id, "other").expect("set model");
    let model = option_by_category(&result["configOptions"], "model");
    assert_eq!(model["currentValue"], "other", "result: {result}");
}

#[test]
fn set_config_option_with_unknown_id_is_an_error() {
    let mut fx = Fixture::start();

    let answer = fx.set_option("no_such_option", "x");

    let err = answer.expect_err("an unknown configId must be answered with a JSON-RPC error");
    assert!(err["code"].is_i64(), "error has no numeric code: {err}");
}

#[test]
fn set_config_option_with_unknown_value_is_an_error() {
    let mut fx = Fixture::start();

    let answer = fx.set_option("thought_level", "ludicrous");

    let err = answer.expect_err("an unknown value must be answered with a JSON-RPC error");
    assert!(err["code"].is_i64(), "error has no numeric code: {err}");

    let answer = fx.set_option("mode", "god-mode");
    answer.expect_err("an unknown mode must be answered with a JSON-RPC error");

    // `medium` is not among the default reasoning levels.
    let answer = fx.set_option("thought_level", "medium");
    answer.expect_err("a thought level outside the configured list must be a JSON-RPC error");
}

#[test]
fn set_model_returns_a_result() {
    let mut fx = Fixture::start();

    let answer = fx
        .agent
        .request("session/set_model", json!({"sessionId": fx.sid, "modelId": "other"}));

    let result = answer.expect("session/set_model must succeed");
    assert!(result.is_object(), "session/set_model result must be an object, got {result}");
}

#[test]
fn unknown_method_returns_method_not_found() {
    let mut fx = Fixture::start();

    let answer = fx.agent.request("session/does_not_exist", json!({"sessionId": fx.sid}));

    let err = answer.expect_err("an unknown method must be answered with a JSON-RPC error");
    assert_eq!(err["code"], -32601, "error: {err}");
}

#[test]
fn malformed_json_line_does_not_kill_the_agent() {
    let home = temp_dir("home");
    let cwd = temp_dir("cwd");
    let mock = MockLlm::start();
    ConfigToml::new(&mock.base_url()).write(home.path());
    let mut agent = Agent::spawn(home.path());
    agent.initialize();

    agent.send_raw("this is not json {");
    agent.send_raw("{\"jsonrpc\":\"2.0\",\"id\":");

    let (sid, _result) = agent.new_session(cwd.path());
    assert!(!sid.is_empty());
    assert!(agent.is_running(), "the agent exited after a malformed line");
}
