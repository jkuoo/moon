//! Drive the packaged local agent over ACP with a deterministic model server.
use std::time::Duration;

use rh_e2e::*;
use serde_json::json;

const WARNING: &str = "Repeated tool calls detected";

#[test]
fn changing_arguments_are_progress_and_a_new_loop_can_warn_again() {
    let mut fx = Fixture::start();
    // Different call IDs alone are not progress. A different path is.
    for (i, name) in ["a", "b", "c", "d", "e", "e", "e", "e", "e", "f", "f", "f", "f"]
        .iter()
        .enumerate()
    {
        fx.write(name, "data");
        fx.mock
            .push(call(&format!("read_{i}"), "read_file", json!({"path": name})));
    }
    fx.mock.push(say("Finished."));
    assert_eq!(fx.prompt("Check the files.")["stopReason"], "end_turn");
    assert_eq!(fx.agent.message_text().matches(WARNING).count(), 2);
}

#[test]
fn unlimited_rounds_survive_compaction_and_warn_once_for_an_alternating_loop() {
    let mut fx = Fixture::start_with(
        |cfg| {
            cfg.max_tool_rounds = 0;
            cfg.context_window = 8192;
            cfg.max_output_tokens = 1024;
            cfg.compact_at_percent = 50;
        },
        &[],
    );
    fx.mock.set_auto_usage(true);
    fx.mock.set_summary_reply(say("Earlier files were checked."));
    for name in ["a.txt", "b.txt"] {
        fx.write(name, &"example file content\n".repeat(60));
    }
    for i in 0..65 {
        let path = if i % 2 == 0 { "a.txt" } else { "b.txt" };
        fx.mock
            .push(call(&format!("read_{i}"), "read_file", json!({"path": path})));
    }
    fx.mock.push(say("All done."));
    assert_eq!(fx.prompt("Check both files.")["stopReason"], "end_turn");
    assert_eq!(fx.agent.updates_of("tool_call").len(), 65);
    assert_eq!(fx.agent.tool_final("read_64")["status"], "completed");
    let text = fx.agent.message_text();
    assert_eq!(text.matches(WARNING).count(), 1);
    assert!(text.ends_with("All done."));
    let requests = fx.mock.requests();
    assert!(requests.iter().any(is_summary_request));
    let chats: Vec<_> = requests.iter().filter(|r| !is_summary_request(r)).collect();
    assert_eq!(chats.len(), 66);
    assert!(
        chats
            .last()
            .unwrap()
            .to_string()
            .contains("Earlier files were checked.")
    );
    for request in chats {
        assert!(conversation_problems(request).is_empty());
        assert!(!request.to_string().contains(WARNING));
    }
}

#[test]
fn stop_after_sixty_rounds_cancels_a_pending_permission_and_leaves_chat_usable() {
    let mut fx = Fixture::start();
    fx.write("file.txt", "original");
    fx.agent.policy = Permission::Ignore;
    for i in 0..61 {
        fx.mock.push(call(
            &format!("read_{i}"),
            "read_file",
            json!({"path":"file.txt"}),
        ));
    }
    fx.mock.push(call(
        "write",
        "write_file",
        json!({"path":"file.txt","content":"changed"}),
    ));
    let id = fx.agent.start_prompt(&fx.sid, "Read then change the file.");
    fx.agent
        .pump_until(PROMPT_TIMEOUT, "permission after 61 reads", |a| {
            !a.permission_requests.is_empty()
        });
    assert_eq!(fx.agent.tool_final("read_60")["status"], "completed");
    assert_eq!(fx.agent.message_text().matches(WARNING).count(), 1);
    fx.agent.cancel(&fx.sid);
    let result = fx.agent.wait_response(id, Duration::from_secs(3)).unwrap();
    assert_eq!(result["stopReason"], "cancelled");
    assert_eq!(
        std::fs::read_to_string(fx.cwd.path().join("file.txt")).unwrap(),
        "original"
    );
    fx.mock.push(say("Back."));
    assert_eq!(fx.prompt("Are you there?")["stopReason"], "end_turn");
    assert!(conversation_problems(&fx.mock.last_request()).is_empty());
}

#[test]
fn text_continuations_are_free_and_a_batch_spends_one_round() {
    for model in ["Qwen4-IQ2_XS", "Qwen4-Q2_K_XL"] {
        let mut fx = Fixture::start_with(
            |cfg| {
                cfg.model = model.to_owned();
                cfg.max_tool_rounds = 2;
            },
            &[],
        );
        fx.write("a.txt", "data");
        let args = json!({"path":"a.txt"});
        fx.mock.push(Sse::new().text("part one ").end("length"));
        fx.mock.push(Sse::new().text("part two ").end("length"));
        fx.mock.push(
            Sse::new()
                .tool_call("a", "read_file", &args)
                .tool_call("b", "read_file", &args)
                .end_tool_calls(),
        );
        fx.mock.push(say("done"));
        assert_eq!(fx.prompt("Read the files.")["stopReason"], "end_turn");
        assert_eq!(fx.agent.updates_of("tool_call").len(), 2);
        assert_eq!(fx.agent.message_text(), "part one part two done");
        assert_eq!(fx.mock.requests().len(), 4);
    }
}
