//! The two less common stop reasons.
//!
//! The contract lists `max_tokens` and `max_turn_requests` as possible
//! `stopReason` values without saying what triggers them. These tests assume
//! the natural reading: the model's `finish_reason: "length"` gives
//! `max_tokens`, and running into `[agent] max_tool_rounds` gives
//! `max_turn_requests`.

use rh_e2e::*;
use serde_json::json;

#[test]
fn finish_reason_length_gives_stop_reason_max_tokens() {
    let mut fx = Fixture::start();
    fx.mock.push(Sse::new().text("This answer was cut o").end("length"));

    let result = fx.prompt("write a lot");

    assert_eq!(result["stopReason"], "max_tokens", "result: {result}");
    assert_eq!(fx.agent.message_text(), "This answer was cut o");
}

#[test]
fn tool_round_limit_gives_stop_reason_max_turn_requests() {
    let mut fx = Fixture::start_with(|config| config.max_tool_rounds = 2, &[]);
    fx.write("loop.txt", "again\n");
    fx.agent.policy = Permission::Reject;
    for i in 0..6 {
        fx.mock
            .push(call(&format!("call_{i}"), "read_file", json!({"path": "loop.txt"})));
    }

    let result = fx.prompt("keep reading forever");

    assert_eq!(result["stopReason"], "max_turn_requests", "result: {result}");
    let sent = fx.mock.requests().len();
    assert!(
        (2..=3).contains(&sent),
        "with max_tool_rounds = 2 the agent should stop after 2 (at most 3) model requests, it sent {sent}"
    );
}
