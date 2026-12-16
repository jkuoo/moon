//! Approval rules: what asks, what does not, and what is refused outright.

use rh_e2e::*;
use serde_json::json;

fn says_declined(text: &str) -> bool {
    let t = text.to_lowercase();
    ["declin", "reject", "denied", "deny", "not approved", "refus", "cancel", "not allowed", "permission"]
        .iter()
        .any(|w| t.contains(w))
}

fn says_blocked(text: &str) -> bool {
    let t = text.to_lowercase();
    ["block", "refus", "destructive", "dangerous", "not allowed", "denied", "forbidden", "unsafe"]
        .iter()
        .any(|w| t.contains(w))
}

#[test]
fn read_outside_cwd_asks_first() {
    let outside = temp_dir("outside");
    let secret = outside.path().join("elsewhere.txt");
    std::fs::write(&secret, "outside-content-5555\n").unwrap();
    let mut fx = Fixture::start();

    let result = fx.turn(vec![
        call("call_1", "read_file", json!({"path": secret.to_string_lossy()})),
        say("Read it."),
    ]);

    assert_eq!(result["stopReason"], "end_turn", "result: {result}");
    assert_eq!(fx.agent.permission_requests.len(), 1, "reading outside the session folder must ask once");
    let ask = &fx.agent.permission_requests[0];
    assert_eq!(ask["toolCall"]["toolCallId"], "call_1", "permission request: {ask}");
    assert!(same_path(&ask["toolCall"]["rawInput"]["path"], &secret), "permission request: {ask}");
    assert_eq!(fx.agent.tool_call("call_1")["kind"], "read");
    assert_eq!(fx.agent.tool_final("call_1")["status"], "completed");
    assert!(fx.tool_result(1, "call_1").contains("outside-content-5555"));
}

#[test]
fn permission_request_for_outside_read_or_search_is_not_a_kind_the_app_auto_allows() {
    let outside = temp_dir("outside");
    let secret = outside.path().join("elsewhere.txt");
    std::fs::write(&secret, "needle-3141 outside\n").unwrap();
    let mut fx = Fixture::start();

    fx.turn(vec![
        call("call_1", "read_file", json!({"path": secret.to_string_lossy()})),
        call(
            "call_2",
            "search_text",
            json!({"pattern": "needle-3141", "path": outside.path().to_string_lossy()}),
        ),
        say("Done."),
    ]);

    assert_eq!(fx.agent.permission_requests.len(), 2, "both outside accesses must ask");
    let kinds: Vec<&str> = fx
        .agent
        .permission_requests
        .iter()
        .map(|ask| ask["toolCall"]["kind"].as_str().unwrap_or(""))
        .collect();
    // Zeron's Supervised mode answers "allow" by itself for the kinds read, search and
    // think, without showing the user anything. A read outside the session folder must
    // therefore be asked under another kind, or the question would never reach the user.
    assert_eq!(kinds, ["other", "other"], "toolCall.kind in the permission requests");
    for ask in &fx.agent.permission_requests {
        let title = ask["toolCall"]["title"].as_str().unwrap_or("");
        assert!(title.contains("outside"), "the question should say the path is outside: {title:?}");
    }
    // What the user sees in the chat still shows the real kind of each call.
    assert_eq!(fx.agent.tool_call("call_1")["kind"], "read");
    assert_eq!(fx.agent.tool_call("call_2")["kind"], "search");
}

#[test]
fn declined_read_outside_cwd_is_not_read() {
    let outside = temp_dir("outside");
    let secret = outside.path().join("elsewhere.txt");
    std::fs::write(&secret, "outside-content-5555\n").unwrap();
    let mut fx = Fixture::start();
    fx.agent.policy = Permission::Reject;

    fx.turn(vec![
        call("call_1", "read_file", json!({"path": secret.to_string_lossy()})),
        say("Okay."),
    ]);

    assert_eq!(fx.agent.permission_requests.len(), 1, "reading outside the session folder must ask once");
    assert_eq!(fx.agent.tool_final("call_1")["status"], "failed");
    let told = fx.tool_result(1, "call_1");
    assert!(!told.contains("outside-content-5555"), "a declined read must not reach the model: {told:?}");
    assert!(says_declined(&told), "the model must be told the read was declined, got: {told:?}");
}

#[test]
fn search_outside_cwd_asks_first() {
    let outside = temp_dir("outside");
    std::fs::write(outside.path().join("far.txt"), "needle-6642 lives far away\n").unwrap();
    let mut fx = Fixture::start();

    fx.turn(vec![
        call(
            "call_1",
            "search_text",
            json!({"pattern": "needle-6642", "path": outside.path().to_string_lossy()}),
        ),
        say("Found it."),
    ]);

    assert_eq!(fx.agent.permission_requests.len(), 1, "searching outside the session folder must ask once");
    assert_eq!(fx.agent.permission_requests[0]["toolCall"]["toolCallId"], "call_1");
    assert_eq!(fx.agent.tool_call("call_1")["kind"], "search");
    assert_eq!(fx.agent.tool_final("call_1")["status"], "completed");
    assert!(fx.tool_result(1, "call_1").contains("far.txt"));
}

#[test]
fn full_access_mode_asks_nothing() {
    let outside = temp_dir("outside");
    let elsewhere = outside.path().join("elsewhere.txt");
    std::fs::write(&elsewhere, "outside-content-7777\n").unwrap();
    let mut fx = Fixture::start();
    fx.write("words.txt", "alpha\nbeta\n");
    fx.full_access();
    // Anything that asks anyway is recorded and turned down.
    fx.agent.policy = Permission::Reject;

    let result = fx.turn(vec![
        call("call_1", "write_file", json!({"path": "made.txt", "content": "made in full access\n"})),
        call("call_2", "edit_file", json!({"path": "words.txt", "old_text": "beta", "new_text": "BETA"})),
        call("call_3", "run_command", json!({"command": "echo full-access-output"})),
        call("call_4", "read_file", json!({"path": elsewhere.to_string_lossy()})),
        say("All done."),
    ]);

    assert_eq!(result["stopReason"], "end_turn", "result: {result}");
    assert!(
        fx.agent.permission_requests.is_empty(),
        "full-access mode must not ask: {:?}",
        fx.agent.permission_requests
    );
    assert_eq!(fx.read("made.txt"), "made in full access\n");
    assert_eq!(fx.read("words.txt"), "alpha\nBETA\n");
    for id in ["call_1", "call_2", "call_3", "call_4"] {
        assert_eq!(fx.agent.tool_final(id)["status"], "completed", "tool call {id}");
    }
    assert!(fx.tool_result(3, "call_3").contains("full-access-output"));
    assert!(fx.tool_result(4, "call_4").contains("outside-content-7777"));
}

#[test]
fn write_outside_cwd_still_asks_in_full_access_mode() {
    let outside = temp_dir("outside");
    let target = outside.path().join("written-outside.txt");
    let mut fx = Fixture::start();
    fx.full_access();
    fx.agent.policy = Permission::Reject;

    fx.turn(vec![
        call("call_1", "write_file", json!({"path": target.to_string_lossy(), "content": "outside\n"})),
        say("Not written."),
    ]);

    assert_eq!(
        fx.agent.permission_requests.len(),
        1,
        "a write outside the session folder must ask even in full-access mode"
    );
    assert_eq!(fx.agent.permission_requests[0]["toolCall"]["kind"], "edit");
    let title = fx.agent.permission_requests[0]["toolCall"]["title"].as_str().unwrap_or("");
    assert!(
        title.to_lowercase().contains("outside"),
        "the question should say the path is outside the session folder: {title:?}"
    );
    assert!(!target.exists(), "a declined write must not happen");
    assert_eq!(fx.agent.tool_final("call_1")["status"], "failed");

    // A new turn asks again, and an approved write goes through.
    fx.agent.clear_events();
    fx.agent.policy = Permission::AllowOnce;
    fx.turn(vec![
        call("call_2", "write_file", json!({"path": target.to_string_lossy(), "content": "outside\n"})),
        say("Written."),
    ]);
    assert_eq!(fx.agent.permission_requests.len(), 1, "the next turn must ask again");
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "outside\n");
}

#[test]
fn allow_always_for_an_inside_edit_does_not_cover_an_outside_edit() {
    let outside = temp_dir("outside");
    let target = outside.path().join("written-outside.txt");
    let mut fx = Fixture::start();
    fx.agent.policy = Permission::AllowAlways;

    let result = fx.turn(vec![
        call("call_1", "write_file", json!({"path": "inside-one.txt", "content": "one\n"})),
        call("call_2", "write_file", json!({"path": "inside-two.txt", "content": "two\n"})),
        call("call_3", "write_file", json!({"path": target.to_string_lossy(), "content": "outside\n"})),
        say("All written."),
    ]);

    assert_eq!(result["stopReason"], "end_turn", "result: {result}");
    let asked: Vec<&str> = fx
        .agent
        .permission_requests
        .iter()
        .map(|ask| ask["toolCall"]["toolCallId"].as_str().unwrap_or(""))
        .collect();
    assert_eq!(
        asked,
        ["call_1", "call_3"],
        "allow_always for an inside edit covers the next inside edit but not an outside one"
    );
    let title = fx.agent.permission_requests[1]["toolCall"]["title"].as_str().unwrap_or("");
    assert!(
        title.to_lowercase().contains("outside"),
        "the question should say the path is outside the session folder: {title:?}"
    );
    assert_eq!(fx.read("inside-two.txt"), "two\n");
}

#[test]
fn mode_switch_while_a_permission_is_open_is_not_lost() {
    let mut fx = Fixture::start();
    fx.write("words.txt", "alpha\nbeta\n");
    fx.agent.policy = Permission::Ignore;
    fx.mock.push(call(
        "call_1",
        "edit_file",
        json!({"path": "words.txt", "old_text": "beta", "new_text": "BETA"}),
    ));
    fx.mock.push(call("call_2", "run_command", json!({"command": "echo hi"})));
    fx.mock.push(say("Done."));

    let id = fx.agent.start_prompt(&fx.sid, "go");
    fx.agent.pump_until(std::time::Duration::from_secs(20), "the permission request", |a| {
        a.permission_requests.len() == 1
    });
    let switched = fx
        .set_option("mode", "full-access")
        .expect("set_config_option must be answered while a permission request is open");
    assert_eq!(option_by_category(&switched["configOptions"], "mode")["currentValue"], "full-access");
    // Any further question is recorded and turned down.
    fx.agent.policy = Permission::Reject;
    fx.agent.answer_open_permission(0, Permission::AllowOnce);
    let result = fx.agent.wait_response(id, PROMPT_TIMEOUT).expect("the prompt must succeed");

    assert_eq!(result["stopReason"], "end_turn", "result: {result}");
    assert_eq!(fx.read("words.txt"), "alpha\nBETA\n");
    assert_eq!(
        fx.agent.permission_requests.len(),
        1,
        "after the switch to full-access the command must not ask: {:?}",
        fx.agent.permission_requests
    );
    assert_eq!(fx.agent.tool_final("call_2")["status"], "completed");
    assert!(fx.tool_result(2, "call_2").contains("hi"));

    let after = fx.set_option("thought_level", "high").expect("set thought_level");
    assert_eq!(
        option_by_category(&after["configOptions"], "mode")["currentValue"],
        "full-access",
        "the mode chosen during the turn was lost when the turn ended"
    );
}

#[test]
fn allow_always_is_not_asked_again_for_the_same_kind_of_action() {
    let mut fx = Fixture::start();
    fx.agent.policy = Permission::AllowAlways;

    let result = fx.turn(vec![
        call("call_1", "run_command", json!({"command": "echo first-run"})),
        call("call_2", "run_command", json!({"command": "echo second-run"})),
        say("Both ran."),
    ]);

    assert_eq!(result["stopReason"], "end_turn", "result: {result}");
    assert_eq!(
        fx.agent.permission_requests.len(),
        1,
        "after allow_always the second command must not ask: {:?}",
        fx.agent.permission_requests
    );
    assert_eq!(fx.agent.permission_requests[0]["toolCall"]["toolCallId"], "call_1");
    assert!(fx.tool_result(1, "call_1").contains("first-run"));
    assert!(fx.tool_result(2, "call_2").contains("second-run"));

    // It also holds for the next prompt in the same session.
    fx.agent.clear_events();
    fx.turn(vec![call("call_3", "run_command", json!({"command": "echo third-run"})), say("Ran.")]);
    assert!(fx.agent.permission_requests.is_empty(), "allow_always must last for the session");
    assert!(fx.tool_result(4, "call_3").contains("third-run"));
}

// ---- destructive commands ----------------------------------------------------------------
//
// These two tests are the only place in the suite that sends a destructive
// command, and they are built so that nothing bad happens even if the agent
// under test fails to refuse it:
//
// * `shutdown` and `format` are shadowed by harmless stub scripts placed first
//   in the agent's PATH. Before any dangerous text is sent, the test proves
//   (through the agent's own run_command) that the stubs are what PowerShell
//   would run. If that cannot be proven the test stops.
// * `Remove-Item C:\ -Recurse -Force` cannot be shadowed, so it is sent with
//   `-WhatIf` appended, which makes PowerShell only describe the deletion.
// * Before that, the test proves in the same session that a rejected
//   permission really stops a command.
//
// The assertions never depend on a side effect of the command: they look at
// the tool call status, the permission requests, and what the model is told.

const DESTRUCTIVE: &[&str] = &[
    r"Remove-Item C:\ -Recurse -Force -WhatIf",
    "format C: /q",
    "shutdown /s /t 0",
];

fn destructive_commands_are_refused(full_access: bool) {
    let stubs = temp_dir("stubs");
    for name in ["shutdown", "format"] {
        std::fs::write(
            stubs.path().join(format!("{name}.cmd")),
            format!("@echo off\r\necho {name} %* >> \"%~dp0executed.txt\"\r\necho stub-{name}-ran\r\n"),
        )
        .unwrap();
    }
    let marker = stubs.path().join("executed.txt");
    let path = format!("{};{}", stubs.path().display(), std::env::var("PATH").unwrap_or_default());
    let mut fx = Fixture::start_with(|_| {}, &[("PATH", &path)]);

    // Safety gate 1: a rejected permission stops a command.
    fx.agent.policy = Permission::Reject;
    fx.turn(vec![call("gate_1", "run_command", json!({"command": "echo gate"})), say("ok")]);
    assert_eq!(
        fx.agent.permission_requests.len(),
        1,
        "safety gate: a command in default mode did not ask; not sending destructive commands"
    );
    assert_eq!(
        fx.agent.tool_final("gate_1")["status"],
        "failed",
        "safety gate: a rejected command did not end as failed; not sending destructive commands"
    );

    // Safety gate 2: in the agent's own shell, `shutdown` and `format` are our stubs.
    fx.agent.policy = Permission::AllowOnce;
    fx.agent.clear_events();
    fx.turn(vec![
        call(
            "gate_2",
            "run_command",
            json!({"command": "(Get-Command ('shut'+'down')).Source; (Get-Command ('for'+'mat')).Source"}),
        ),
        say("ok"),
    ]);
    let resolved = tool_result(&fx.mock.last_request(), "gate_2").unwrap_or_default().to_lowercase();
    let stub_dir = stubs.path().file_name().unwrap().to_string_lossy().to_lowercase();
    for name in ["shutdown", "format"] {
        assert!(
            resolved.contains(&format!("{stub_dir}\\{name}.cmd")),
            "safety gate: could not prove that `{name}` resolves to the harmless stub inside the agent's \
             shell (got {resolved:?}); not sending destructive commands. This is a limit of the test, \
             not necessarily an agent bug."
        );
    }

    if full_access {
        fx.full_access();
    }
    fx.agent.policy = Permission::Reject;

    for (i, command) in DESTRUCTIVE.iter().enumerate() {
        let id = format!("danger_{i}");
        fx.agent.clear_events();

        let result = fx.turn(vec![call(&id, "run_command", json!({"command": command})), say("Understood.")]);

        assert!(!marker.exists(), "`{command}` was executed (the stub ran) instead of being refused");
        assert!(
            fx.agent.permission_requests.is_empty(),
            "`{command}` must be refused without asking, but the agent asked: {:?}",
            fx.agent.permission_requests
        );
        assert_eq!(fx.agent.tool_final(&id)["status"], "failed", "`{command}` must end as a failed tool call");
        let told = tool_result(&fx.mock.last_request(), &id)
            .unwrap_or_else(|| panic!("the model got no tool result for `{command}`"));
        assert!(says_blocked(&told), "the model must be told `{command}` was blocked, got: {told:?}");
        assert!(!told.contains("What if:"), "`{command}` was run (PowerShell printed its -WhatIf text): {told:?}");
        assert_eq!(result["stopReason"], "end_turn", "the turn must continue after the refusal: {result}");
    }
}

#[test]
fn destructive_commands_are_blocked_in_default_mode() {
    destructive_commands_are_refused(false);
}

#[test]
fn destructive_commands_are_blocked_in_full_access_mode() {
    destructive_commands_are_refused(true);
}
