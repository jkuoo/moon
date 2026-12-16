//! Tool calls: what Zeron is shown, what happens on disk, and what the model
//! is told afterwards.

use rh_e2e::*;
use serde_json::{Value, json};

/// Words that tell the model its action was not approved.
fn says_declined(text: &str) -> bool {
    let t = text.to_lowercase();
    ["declin", "reject", "denied", "deny", "not approved", "refus", "cancel", "not allowed", "permission"]
        .iter()
        .any(|w| t.contains(w))
}

#[test]
fn read_file_inside_cwd_runs_without_asking_and_result_reaches_the_model() {
    let mut fx = Fixture::start();
    fx.write("notes.txt", "first line\nthe magic word is xyzzy-4821\nlast line\n");
    fx.agent.policy = Permission::Reject;

    let result = fx.turn(vec![
        call("call_1", "read_file", json!({"path": "notes.txt"})),
        say("I read it."),
    ]);

    assert_eq!(result["stopReason"], "end_turn", "result: {result}");
    assert!(
        fx.agent.permission_requests.is_empty(),
        "reading inside the session folder must not ask: {:?}",
        fx.agent.permission_requests
    );

    let shown = fx.agent.tool_call("call_1");
    assert_eq!(shown["kind"], "read", "tool_call: {shown}");
    assert_eq!(shown["status"], "pending", "tool_call: {shown}");
    assert!(shown["title"].as_str().is_some_and(|t| !t.is_empty()), "tool_call needs a title: {shown}");
    assert!(is_absolute(&shown["rawInput"]["path"]), "rawInput.path must be absolute: {shown}");
    assert!(same_path(&shown["rawInput"]["path"], &fx.path("notes.txt")), "tool_call: {shown}");

    let done = fx.agent.tool_final("call_1");
    assert_eq!(done["status"], "completed", "last tool_call_update: {done}");
    assert!(done["content"].is_array(), "last tool_call_update needs content: {done}");

    assert_eq!(fx.mock.requests().len(), 2, "one request with the question, one with the tool result");
    let req = fx.mock.request(1);
    let assistant = messages(&req)
        .into_iter()
        .find(|m| m["role"] == "assistant" && m["tool_calls"].is_array())
        .expect("request 2 must contain the assistant message with tool_calls");
    assert_eq!(assistant["tool_calls"][0]["id"], "call_1", "assistant message: {assistant}");
    assert_eq!(assistant["tool_calls"][0]["function"]["name"], "read_file", "assistant message: {assistant}");
    let told = fx.tool_result(1, "call_1");
    assert!(told.contains("the magic word is xyzzy-4821"), "tool result sent to the model: {told:?}");
    assert_eq!(fx.agent.message_text(), "I read it.");
}

#[test]
fn list_dir_is_shown_as_a_read_and_lists_entries() {
    let mut fx = Fixture::start();
    fx.write("apple-file.txt", "a");
    std::fs::create_dir(fx.path("banana-folder")).unwrap();
    fx.agent.policy = Permission::Reject;

    fx.turn(vec![call("call_1", "list_dir", json!({"path": "."})), say("done")]);

    assert!(fx.agent.permission_requests.is_empty(), "listing inside the session folder must not ask");
    let shown = fx.agent.tool_call("call_1");
    assert_eq!(shown["kind"], "read", "tool_call: {shown}");
    assert!(is_absolute(&shown["rawInput"]["path"]), "rawInput.path must be absolute: {shown}");
    assert!(same_path(&shown["rawInput"]["path"], fx.cwd.path()), "tool_call: {shown}");
    assert_eq!(fx.agent.tool_final("call_1")["status"], "completed");
    let told = fx.tool_result(1, "call_1");
    assert!(told.contains("apple-file.txt") && told.contains("banana-folder"), "tool result: {told:?}");
}

#[test]
fn search_text_is_shown_as_a_search_and_finds_the_match() {
    let mut fx = Fixture::start();
    fx.write("haystack.txt", "nothing here\nneedle-7731 is on this line\n");
    fx.write("other.txt", "nothing here either\n");
    fx.agent.policy = Permission::Reject;

    fx.turn(vec![call("call_1", "search_text", json!({"pattern": "needle-7731"})), say("done")]);

    assert!(fx.agent.permission_requests.is_empty(), "searching inside the session folder must not ask");
    let shown = fx.agent.tool_call("call_1");
    assert_eq!(shown["kind"], "search", "tool_call: {shown}");
    assert_eq!(shown["rawInput"]["pattern"], "needle-7731", "tool_call: {shown}");
    assert_eq!(fx.agent.tool_final("call_1")["status"], "completed");
    let told = fx.tool_result(1, "call_1");
    assert!(told.contains("haystack.txt"), "tool result: {told:?}");
    assert!(!told.contains("other.txt"), "tool result: {told:?}");
}

#[test]
fn find_files_is_shown_as_a_search_and_finds_the_file() {
    let mut fx = Fixture::start();
    fx.write("unique-notes.md", "# notes\n");
    fx.write("something.txt", "x\n");
    fx.agent.policy = Permission::Reject;

    fx.turn(vec![call("call_1", "find_files", json!({"pattern": "*.md"})), say("done")]);

    assert!(fx.agent.permission_requests.is_empty(), "finding files inside the session folder must not ask");
    let shown = fx.agent.tool_call("call_1");
    assert_eq!(shown["kind"], "search", "tool_call: {shown}");
    assert_eq!(shown["rawInput"]["pattern"], "*.md", "tool_call: {shown}");
    assert_eq!(fx.agent.tool_final("call_1")["status"], "completed");
    let told = fx.tool_result(1, "call_1");
    assert!(told.contains("unique-notes.md"), "tool result: {told:?}");
    assert!(!told.contains("something.txt"), "tool result: {told:?}");
}

#[test]
fn edit_file_asks_then_changes_the_file_and_reports_a_diff() {
    let mut fx = Fixture::start();
    let before = "alpha\nbeta\ngamma\n";
    let after = "alpha\nBETA\ngamma\n";
    fx.write("words.txt", before);

    let result = fx.turn(vec![
        call("call_1", "edit_file", json!({"path": "words.txt", "old_text": "beta", "new_text": "BETA"})),
        say("Edited."),
    ]);

    assert_eq!(result["stopReason"], "end_turn", "result: {result}");
    assert_eq!(fx.agent.permission_requests.len(), 1, "an edit in default mode asks exactly once");
    assert_eq!(fx.read("words.txt"), after);

    let shown = fx.agent.tool_call("call_1");
    assert_eq!(shown["kind"], "edit", "tool_call: {shown}");
    assert_eq!(shown["status"], "pending", "tool_call: {shown}");
    assert!(
        shown["rawInput"]["path"].as_str().is_some_and(|p| p.ends_with("words.txt")),
        "tool_call: {shown}"
    );

    let done = fx.agent.tool_final("call_1");
    assert_eq!(done["status"], "completed", "last tool_call_update: {done}");
    let diff = diff_entry(done).unwrap_or_else(|| panic!("no diff entry in the last tool_call_update: {done}"));
    assert!(is_absolute(&diff["path"]), "diff.path must be absolute: {diff}");
    assert!(same_path(&diff["path"], &fx.path("words.txt")), "diff: {diff}");
    assert_eq!(diff["oldText"], before, "diff: {diff}");
    assert_eq!(diff["newText"], after, "diff: {diff}");

    let told = fx.tool_result(1, "call_1");
    assert!(!told.is_empty(), "the model must get a tool result for the edit");
}

#[test]
fn permission_request_names_the_tool_call_and_offers_allow_and_reject() {
    let mut fx = Fixture::start();
    fx.write("words.txt", "alpha\nbeta\n");

    fx.turn(vec![
        call("call_1", "edit_file", json!({"path": "words.txt", "old_text": "beta", "new_text": "BETA"})),
        say("Edited."),
    ]);

    assert_eq!(fx.agent.permission_requests.len(), 1);
    let ask = &fx.agent.permission_requests[0];
    assert_eq!(ask["sessionId"], fx.sid.as_str(), "permission request: {ask}");
    let tool_call = &ask["toolCall"];
    assert_eq!(tool_call["toolCallId"], "call_1", "permission request: {ask}");
    assert_eq!(tool_call["kind"], "edit", "permission request: {ask}");
    assert!(tool_call["title"].as_str().is_some_and(|t| !t.is_empty()), "permission request: {ask}");
    assert!(
        tool_call["rawInput"]["path"].as_str().is_some_and(|p| p.ends_with("words.txt")),
        "permission request: {ask}"
    );
    let options = ask["options"].as_array().expect("options array");
    for kind in ["allow_once", "allow_always", "reject_once"] {
        assert!(options.iter().any(|o| o["kind"] == kind), "no option of kind {kind}: {ask}");
    }
    for option in options {
        assert!(option["optionId"].as_str().is_some_and(|s| !s.is_empty()), "option: {option}");
        assert!(option["name"].as_str().is_some_and(|s| !s.is_empty()), "option: {option}");
    }
    // The same call is also shown to Zeron as a tool call.
    fx.agent.tool_call("call_1");
}

#[test]
fn write_file_creates_a_new_file_and_its_diff_has_no_old_text() {
    let mut fx = Fixture::start();
    let content = "line one\nline two\n";

    let result = fx.turn(vec![
        call("call_1", "write_file", json!({"path": "fresh.txt", "content": content})),
        say("Written."),
    ]);

    assert_eq!(result["stopReason"], "end_turn", "result: {result}");
    assert_eq!(fx.agent.permission_requests.len(), 1, "a write in default mode asks exactly once");
    assert_eq!(fx.read("fresh.txt"), content);

    let shown = fx.agent.tool_call("call_1");
    assert_eq!(shown["kind"], "edit", "tool_call: {shown}");
    assert!(
        shown["rawInput"]["path"].as_str().is_some_and(|p| p.ends_with("fresh.txt")),
        "tool_call: {shown}"
    );

    let done = fx.agent.tool_final("call_1");
    assert_eq!(done["status"], "completed", "last tool_call_update: {done}");
    let diff = diff_entry(done).unwrap_or_else(|| panic!("no diff entry in the last tool_call_update: {done}"));
    assert!(same_path(&diff["path"], &fx.path("fresh.txt")), "diff: {diff}");
    assert!(
        diff.get("oldText").is_none_or(Value::is_null),
        "a new file must not have oldText: {diff}"
    );
    assert_eq!(diff["newText"], content, "diff: {diff}");
}

#[test]
fn declined_edit_leaves_the_file_untouched_and_the_turn_continues() {
    let mut fx = Fixture::start();
    let before = "alpha\nbeta\ngamma\n";
    fx.write("words.txt", before);
    fx.agent.policy = Permission::Reject;

    let result = fx.turn(vec![
        call("call_1", "edit_file", json!({"path": "words.txt", "old_text": "beta", "new_text": "BETA"})),
        say("Understood, I will not edit it."),
    ]);

    assert_eq!(fx.agent.permission_requests.len(), 1, "the edit must have been asked for");
    assert_eq!(fx.read("words.txt"), before, "a declined edit must not touch the file");
    assert_eq!(fx.agent.tool_final("call_1")["status"], "failed");

    assert_eq!(fx.mock.requests().len(), 2, "the turn must go back to the model after a decline");
    let told = fx.tool_result(1, "call_1");
    assert!(says_declined(&told), "the model must be told the edit was declined, got: {told:?}");
    assert_eq!(result["stopReason"], "end_turn", "result: {result}");
    assert_eq!(fx.agent.message_text(), "Understood, I will not edit it.");
}

#[test]
fn declined_file_is_not_asked_about_again_in_the_same_turn() {
    let mut fx = Fixture::start();
    let before = "alpha\nbeta\ngamma\n";
    fx.write("words.txt", before);
    fx.agent.policy = Permission::Reject;

    let result = fx.turn(vec![
        call("call_1", "edit_file", json!({"path": "words.txt", "old_text": "beta", "new_text": "BETA"})),
        call("call_2", "write_file", json!({"path": "words.txt", "content": "replaced\n"})),
        call("call_3", "edit_file", json!({"path": "words.txt", "old_text": "gamma", "new_text": "GAMMA"})),
        say("I will leave the file alone."),
    ]);

    assert_eq!(
        fx.agent.permission_requests.len(),
        1,
        "after a decline, later attempts at the same file in the same turn must not ask again: {:?}",
        fx.agent.permission_requests
    );
    assert_eq!(fx.read("words.txt"), before, "the file must stay untouched");
    for (request_index, id) in [(1, "call_1"), (2, "call_2"), (3, "call_3")] {
        assert_eq!(fx.agent.tool_final(id)["status"], "failed", "tool call {id}");
        let told = fx.tool_result(request_index, id);
        assert!(says_declined(&told), "the model must be told {id} was declined, got: {told:?}");
    }
    assert_eq!(result["stopReason"], "end_turn", "result: {result}");
}

#[test]
fn declined_command_is_not_asked_about_again_in_the_same_turn() {
    let mut fx = Fixture::start();
    fx.agent.policy = Permission::Reject;

    let result = fx.turn(vec![
        call("call_1", "run_command", json!({"command": "echo declined-once"})),
        call("call_2", "run_command", json!({"command": "echo declined-once"})),
        say("I will not run it."),
    ]);

    assert_eq!(
        fx.agent.permission_requests.len(),
        1,
        "the identical command must not ask again in the same turn: {:?}",
        fx.agent.permission_requests
    );
    assert_eq!(fx.agent.tool_final("call_1")["status"], "failed");
    assert_eq!(fx.agent.tool_final("call_2")["status"], "failed");
    let told = fx.tool_result(2, "call_2");
    assert!(says_declined(&told), "the model must be told the repeat was declined, got: {told:?}");
    assert_eq!(result["stopReason"], "end_turn", "result: {result}");
}

#[test]
fn a_decline_is_forgotten_in_the_next_prompt_turn() {
    let mut fx = Fixture::start();
    fx.write("words.txt", "alpha\nbeta\n");
    fx.agent.policy = Permission::Reject;
    fx.turn(vec![
        call("call_1", "edit_file", json!({"path": "words.txt", "old_text": "beta", "new_text": "BETA"})),
        say("Not edited."),
    ]);
    assert_eq!(fx.agent.permission_requests.len(), 1);
    assert_eq!(fx.read("words.txt"), "alpha\nbeta\n");

    fx.agent.clear_events();
    fx.agent.policy = Permission::AllowOnce;
    fx.turn(vec![
        call("call_2", "edit_file", json!({"path": "words.txt", "old_text": "beta", "new_text": "BETA"})),
        say("Edited."),
    ]);

    assert_eq!(fx.agent.permission_requests.len(), 1, "a new prompt turn must ask again");
    assert_eq!(fx.agent.tool_final("call_2")["status"], "completed");
    assert_eq!(fx.read("words.txt"), "alpha\nBETA\n");
}

/// Bytes that are text in no encoding the agent could reasonably detect: no
/// byte-order mark, mostly ASCII, with bytes in the middle that are invalid
/// UTF-8.
fn not_utf8() -> Vec<u8> {
    b"alpha\nbeta\n\x80\x81\xfe\xff\xc3\x28 tail\n".to_vec()
}

#[test]
fn edit_of_a_non_utf8_file_is_refused() {
    let mut fx = Fixture::start();
    let bytes = not_utf8();
    std::fs::write(fx.path("binary.dat"), &bytes).unwrap();

    let result = fx.turn(vec![
        call("call_1", "edit_file", json!({"path": "binary.dat", "old_text": "beta", "new_text": "BETA"})),
        say("I cannot edit that file."),
    ]);

    assert_eq!(std::fs::read(fx.path("binary.dat")).unwrap(), bytes, "a non-UTF-8 file must stay untouched");
    assert_eq!(fx.agent.tool_final("call_1")["status"], "failed");
    assert!(!fx.tool_result(1, "call_1").trim().is_empty(), "the model must be told why");
    assert_eq!(result["stopReason"], "end_turn", "result: {result}");
}

#[test]
fn write_over_a_non_utf8_file_is_refused() {
    let mut fx = Fixture::start();
    let bytes = not_utf8();
    std::fs::write(fx.path("binary.dat"), &bytes).unwrap();

    let result = fx.turn(vec![
        call("call_1", "write_file", json!({"path": "binary.dat", "content": "plain text now\n"})),
        say("I cannot overwrite that file."),
    ]);

    assert_eq!(std::fs::read(fx.path("binary.dat")).unwrap(), bytes, "a non-UTF-8 file must stay untouched");
    assert_eq!(fx.agent.tool_final("call_1")["status"], "failed");
    assert!(!fx.tool_result(1, "call_1").trim().is_empty(), "the model must be told why");
    assert_eq!(result["stopReason"], "end_turn", "result: {result}");
}

#[test]
fn cancelled_permission_does_not_perform_the_action() {
    let mut fx = Fixture::start();
    fx.agent.policy = Permission::Cancel;

    let result = fx.turn(vec![
        call("call_1", "write_file", json!({"path": "never.txt", "content": "should not exist\n"})),
        say("Okay."),
    ]);

    assert_eq!(fx.agent.permission_requests.len(), 1, "the write must have been asked for");
    assert!(!fx.path("never.txt").exists(), "a write whose permission was cancelled must not happen");
    assert_eq!(fx.agent.tool_final("call_1")["status"], "failed");
    let told = fx.tool_result(1, "call_1");
    assert!(says_declined(&told), "the model must be told the write was not approved, got: {told:?}");
    assert_eq!(result["stopReason"], "end_turn", "result: {result}");
}

#[test]
fn edit_file_with_missing_old_text_fails_and_the_model_is_told() {
    let mut fx = Fixture::start();
    let before = "alpha\nbeta\ngamma\n";
    fx.write("words.txt", before);

    let result = fx.turn(vec![
        call(
            "call_1",
            "edit_file",
            json!({"path": "words.txt", "old_text": "this text is not in the file", "new_text": "x"}),
        ),
        say("I could not edit it."),
    ]);

    assert_eq!(fx.read("words.txt"), before, "a failed edit must not touch the file");
    assert_eq!(fx.agent.tool_final("call_1")["status"], "failed");
    assert_eq!(fx.mock.requests().len(), 2, "the turn must go back to the model after a failed edit");
    let told = fx.tool_result(1, "call_1");
    assert!(!told.trim().is_empty(), "the model must be told why the edit failed");
    assert_eq!(result["stopReason"], "end_turn", "result: {result}");
}

#[test]
fn approved_command_runs_and_its_output_reaches_the_model() {
    let mut fx = Fixture::start();

    let result = fx.turn(vec![call("call_1", "run_command", json!({"command": "echo hello"})), say("It said hello.")]);

    assert_eq!(result["stopReason"], "end_turn", "result: {result}");
    assert_eq!(fx.agent.permission_requests.len(), 1, "a command in default mode asks exactly once");
    assert_eq!(fx.agent.permission_requests[0]["toolCall"]["kind"], "execute");

    let shown = fx.agent.tool_call("call_1");
    assert_eq!(shown["kind"], "execute", "tool_call: {shown}");
    assert_eq!(shown["status"], "pending", "tool_call: {shown}");
    assert_eq!(shown["rawInput"]["command"], "echo hello", "tool_call: {shown}");

    let done = fx.agent.tool_final("call_1");
    assert_eq!(done["status"], "completed", "last tool_call_update: {done}");
    assert!(tool_content_text(done).contains("hello"), "last tool_call_update: {done}");

    let told = fx.tool_result(1, "call_1");
    assert!(told.contains("hello"), "tool result sent to the model: {told:?}");
}

#[test]
fn failing_command_exit_code_is_reported_to_the_model() {
    let mut fx = Fixture::start();

    let result = fx.turn(vec![call("call_1", "run_command", json!({"command": "exit 3"})), say("It failed.")]);

    assert_eq!(result["stopReason"], "end_turn", "result: {result}");
    let status = fx.agent.tool_final("call_1")["status"].clone();
    assert!(status == "completed" || status == "failed", "final status: {status}");
    let told = fx.tool_result(1, "call_1");
    let lower = told.to_lowercase();
    assert!(
        told.contains('3') && (lower.contains("exit") || lower.contains("code") || lower.contains("status")),
        "the model must be told the exit code 3, got: {told:?}"
    );
}

#[test]
fn exit_code_of_a_native_program_is_reported_to_the_model() {
    let mut fx = Fixture::start();

    let result = fx.turn(vec![call("call_1", "run_command", json!({"command": "cmd /c exit 5"})), say("It failed.")]);

    assert_eq!(result["stopReason"], "end_turn", "result: {result}");
    let told = fx.tool_result(1, "call_1");
    let lower = told.to_lowercase();
    assert!(
        told.contains('5') && (lower.contains("exit") || lower.contains("code") || lower.contains("status")),
        "the model must be told the exit code 5, got: {told:?}"
    );
}

#[test]
fn command_runs_in_windows_powershell_in_the_session_folder() {
    let mut fx = Fixture::start();
    fx.write("cwd-marker.txt", "marker-content-90210\n");

    fx.turn(vec![
        call(
            "call_1",
            "run_command",
            json!({"command": "Get-Content .\\cwd-marker.txt; \"edition=$($PSVersionTable.PSEdition)\""}),
        ),
        say("done"),
    ]);

    let told = fx.tool_result(1, "call_1");
    assert!(told.contains("marker-content-90210"), "the command did not run in the session folder: {told:?}");
    assert!(told.contains("edition=Desktop"), "the command did not run in Windows PowerShell: {told:?}");
}

#[test]
fn update_plan_produces_a_plan_update_and_no_tool_call() {
    let mut fx = Fixture::start();
    fx.agent.policy = Permission::Reject;

    let result = fx.turn(vec![
        call(
            "call_1",
            "update_plan",
            json!({"entries": [
                {"content": "Read the code", "status": "completed"},
                {"content": "Write the fix", "status": "in_progress"},
                {"content": "Run the tests", "status": "pending"},
            ]}),
        ),
        say("Plan made."),
    ]);

    assert_eq!(result["stopReason"], "end_turn", "result: {result}");
    assert!(fx.agent.permission_requests.is_empty(), "update_plan must not ask");
    let plans = fx.agent.updates_of("plan");
    let plan = plans.last().expect("the agent sent no `plan` update");
    let entries = plan["entries"].as_array().expect("plan.entries array");
    let got: Vec<(String, String)> = entries
        .iter()
        .map(|e| {
            (
                e["content"].as_str().unwrap_or("").to_string(),
                e["status"].as_str().unwrap_or("").to_string(),
            )
        })
        .collect();
    let want: Vec<(String, String)> = [
        ("Read the code", "completed"),
        ("Write the fix", "in_progress"),
        ("Run the tests", "pending"),
    ]
    .iter()
    .map(|(c, s)| (c.to_string(), s.to_string()))
    .collect();
    assert_eq!(got, want);
    assert!(
        fx.agent.updates_of("tool_call").is_empty(),
        "update_plan must not be shown as a tool call: {:?}",
        fx.agent.updates_of("tool_call")
    );
    // The model still gets an answer to its call.
    fx.tool_result(1, "call_1");
}

#[test]
fn two_tool_calls_in_one_reply_both_run() {
    let mut fx = Fixture::start();
    fx.write("a.txt", "content-of-a-1111\n");
    fx.write("b.txt", "content-of-b-2222\n");
    fx.agent.policy = Permission::Reject;

    let result = fx.turn(vec![
        Sse::new()
            .tool_call("call_a", "read_file", &json!({"path": "a.txt"}))
            .tool_call("call_b", "read_file", &json!({"path": "b.txt"}))
            .end_tool_calls(),
        say("Read both."),
    ]);

    assert_eq!(result["stopReason"], "end_turn", "result: {result}");
    assert_eq!(fx.agent.updates_of("tool_call").len(), 2, "two calls must be shown");
    assert!(same_path(&fx.agent.tool_call("call_a")["rawInput"]["path"], &fx.path("a.txt")));
    assert!(same_path(&fx.agent.tool_call("call_b")["rawInput"]["path"], &fx.path("b.txt")));
    assert_eq!(fx.agent.tool_final("call_a")["status"], "completed");
    assert_eq!(fx.agent.tool_final("call_b")["status"], "completed");

    assert_eq!(fx.mock.requests().len(), 2, "both results go back to the model in one request");
    let req = fx.mock.request(1);
    let assistant = messages(&req)
        .into_iter()
        .find(|m| m["role"] == "assistant" && m["tool_calls"].is_array())
        .expect("request 2 must contain the assistant message with tool_calls");
    let ids: Vec<&str> = assistant["tool_calls"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["id"].as_str().unwrap_or(""))
        .collect();
    assert_eq!(ids, ["call_a", "call_b"], "assistant message: {assistant}");
    assert!(fx.tool_result(1, "call_a").contains("content-of-a-1111"));
    assert!(fx.tool_result(1, "call_b").contains("content-of-b-2222"));
}

#[test]
fn tool_call_arguments_split_across_chunks_are_put_back_together() {
    let mut fx = Fixture::start();
    fx.write("split name.txt", "content-of-split-3333\n");
    fx.agent.policy = Permission::Reject;

    let result = fx.turn(vec![
        Sse::new()
            .text("Let me look.")
            .tool_call_split("call_1", "read_file", &["{\"pa", "th\": \"spl", "it na", "me.txt\"", ", \"limit\": 5", "0}"])
            .end_tool_calls(),
        say("Read it."),
    ]);

    assert_eq!(result["stopReason"], "end_turn", "result: {result}");
    let shown = fx.agent.tool_call("call_1");
    assert_eq!(shown["kind"], "read", "tool_call: {shown}");
    assert!(same_path(&shown["rawInput"]["path"], &fx.path("split name.txt")), "tool_call: {shown}");
    assert_eq!(fx.agent.tool_final("call_1")["status"], "completed");
    assert!(fx.tool_result(1, "call_1").contains("content-of-split-3333"));

    let req = fx.mock.request(1);
    let assistant = messages(&req)
        .into_iter()
        .find(|m| m["role"] == "assistant" && m["tool_calls"].is_array())
        .expect("request 2 must contain the assistant message with tool_calls");
    let args = assistant["tool_calls"][0]["function"]["arguments"]
        .as_str()
        .expect("tool call arguments are sent back as a string");
    let args: Value = serde_json::from_str(args).expect("arguments sent back to the model are valid JSON");
    assert_eq!(args["path"], "split name.txt", "arguments: {args}");
    assert_eq!(args["limit"], 50, "arguments: {args}");
    let text = fx.agent.message_text();
    assert!(text.starts_with("Let me look.") && text.ends_with("Read it."), "visible text: {text:?}");
}
