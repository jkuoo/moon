//! `session/cancel` while a prompt is running.

use std::time::{Duration, Instant};

use rh_e2e::*;
use serde_json::json;

/// The contract says "promptly (under about 3 s)".
const PROMPT_CANCEL_LIMIT: Duration = Duration::from_secs(3);

#[test]
fn cancel_mid_stream_resolves_the_prompt_as_cancelled() {
    let mut fx = Fixture::start();
    fx.mock.push(Sse::new().text("This answer ").text("will never ").stall());

    let id = fx.agent.start_prompt(&fx.sid, "tell me a long story");
    fx.agent.pump_until(Duration::from_secs(20), "the first streamed text", |a| {
        !a.message_text().is_empty()
    });
    let sid = fx.sid.clone();
    let asked = Instant::now();
    fx.agent.cancel(&sid);
    let result = fx
        .agent
        .wait_response(id, Duration::from_secs(15))
        .expect("a cancelled prompt resolves with a result, not an error");
    let took = asked.elapsed();

    assert_eq!(result["stopReason"], "cancelled", "result: {result}");
    assert!(took < PROMPT_CANCEL_LIMIT, "the prompt took {took:?} to resolve after session/cancel");
}

#[test]
fn cancel_written_right_behind_the_prompt_is_honoured() {
    let mut fx = Fixture::start();
    // Without the cancel this prompt would hang on the stalled stream.
    fx.mock.push(Sse::new().text("This answer never ends ").stall());

    let sid = fx.sid.clone();
    let asked = Instant::now();
    let id = fx.agent.start_prompt_and_cancel_at_once(&sid, "tell me a long story");
    let result = fx
        .agent
        .wait_response(id, Duration::from_secs(15))
        .expect("a cancelled prompt resolves with a result, not an error");
    let took = asked.elapsed();

    assert_eq!(result["stopReason"], "cancelled", "result: {result}");
    assert!(took < PROMPT_CANCEL_LIMIT, "the prompt took {took:?} to resolve");
}

#[test]
fn cancel_while_a_permission_is_open_stops_the_call_without_recording_a_decline() {
    let mut fx = Fixture::start();
    let before = "alpha\nbeta\n";
    fx.write("words.txt", before);
    let edit = json!({"path": "words.txt", "old_text": "beta", "new_text": "BETA"});
    fx.agent.policy = Permission::Ignore;
    fx.mock.push(call("call_1", "edit_file", edit.clone()));

    let id = fx.agent.start_prompt(&fx.sid, "edit the file");
    fx.agent.pump_until(Duration::from_secs(20), "the permission request", |a| {
        a.permission_requests.len() == 1
    });
    let sid = fx.sid.clone();
    let asked = Instant::now();
    fx.agent.cancel(&sid);
    let result = fx
        .agent
        .wait_response(id, Duration::from_secs(15))
        .expect("a cancelled prompt resolves with a result, not an error");
    let took = asked.elapsed();

    assert_eq!(result["stopReason"], "cancelled", "result: {result}");
    assert!(took < PROMPT_CANCEL_LIMIT, "the prompt took {took:?} to resolve after session/cancel");
    assert_eq!(fx.read("words.txt"), before, "the edit must not happen when the turn is cancelled");

    // The next prompt asks for the same edit.
    fx.agent.clear_events();
    fx.agent.policy = Permission::AllowOnce;
    let result = fx.turn(vec![call("call_2", "edit_file", edit), say("Edited.")]);

    // What the model is shown about the stopped call.
    let told = tool_result(&fx.mock.request(1), "call_1")
        .expect("the stopped call must stay in the conversation with a `tool` message");
    let lower = told.to_lowercase();
    assert!(lower.contains("stopped"), "the model must be told the call was stopped, got: {told:?}");
    assert!(!lower.contains("declin"), "a stop must not be recorded as a decline, got: {told:?}");
    assert!(conversation_problems(&fx.mock.request(1)).is_empty(), "{:?}", conversation_problems(&fx.mock.request(1)));

    assert_eq!(
        fx.agent.permission_requests.len(),
        1,
        "the same edit in the next prompt must ask again (the stop is not a remembered decline)"
    );
    assert_eq!(fx.agent.tool_final("call_2")["status"], "completed");
    assert_eq!(fx.read("words.txt"), "alpha\nBETA\n");
    assert_eq!(result["stopReason"], "end_turn", "result: {result}");
}

#[test]
fn prompt_after_a_cancelled_one_still_works() {
    let mut fx = Fixture::start();
    fx.mock.push(Sse::new().text("Half an ans").stall());
    let id = fx.agent.start_prompt(&fx.sid, "first");
    fx.agent.pump_until(Duration::from_secs(20), "the first streamed text", |a| {
        !a.message_text().is_empty()
    });
    let sid = fx.sid.clone();
    fx.agent.cancel(&sid);
    let result = fx
        .agent
        .wait_response(id, Duration::from_secs(15))
        .expect("a cancelled prompt resolves with a result");
    assert_eq!(result["stopReason"], "cancelled", "result: {result}");

    fx.agent.clear_events();
    fx.mock.push(say("a complete answer"));
    let result = fx.prompt("second");

    assert_eq!(result["stopReason"], "end_turn", "result: {result}");
    assert_eq!(fx.agent.message_text(), "a complete answer");
    let req = fx.mock.last_request();
    assert!(
        find_message(&req, 1, "user", "second").is_some(),
        "the new question is missing from the request after a cancel"
    );
}

#[test]
fn cancel_during_a_long_command_kills_it_and_resolves_cancelled() {
    let mut fx = Fixture::start();
    let pid_file = fx.path("command.pid");
    let command = format!(
        "Set-Content -LiteralPath '{}' -Value $PID -Encoding ascii; Start-Sleep 60",
        pid_file.display()
    );
    fx.mock.push(call("call_1", "run_command", json!({"command": command})));
    fx.mock.push(say("this reply should never be needed"));

    let read_pid = |path: &std::path::Path| -> Option<u32> {
        std::fs::read_to_string(path).ok()?.trim().trim_start_matches('\u{feff}').parse().ok()
    };

    let id = fx.agent.start_prompt(&fx.sid, "run the slow thing");
    let probe = pid_file.clone();
    fx.agent.pump_until(Duration::from_secs(30), "the command to start (its pid file)", move |_| {
        read_pid(&probe).is_some()
    });
    let pid = read_pid(&pid_file).unwrap();
    assert!(pid_alive(pid), "the command's process {pid} should be running before the cancel");

    let sid = fx.sid.clone();
    let asked = Instant::now();
    fx.agent.cancel(&sid);
    let result = fx.agent.wait_response(id, Duration::from_secs(20));
    let took = asked.elapsed();

    // Give the process a moment to disappear, then make sure nothing is left
    // behind whatever the outcome.
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut alive = pid_alive(pid);
    while alive && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(100));
        alive = pid_alive(pid);
    }
    if alive {
        kill_pid(pid);
    }

    let result = result.expect("a cancelled prompt resolves with a result, not an error");
    assert_eq!(result["stopReason"], "cancelled", "result: {result}");
    assert!(took < PROMPT_CANCEL_LIMIT, "the prompt took {took:?} to resolve after session/cancel");
    assert!(!alive, "the command's process {pid} was still running 3 s after the cancel");
}
