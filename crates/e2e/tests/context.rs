//! Keeping the conversation inside a small context window: compaction and
//! the cap on a single tool result.

use rh_e2e::*;
use serde_json::{Value, json};

const FIRST_REQUEST: &str = "FIRST-REQUEST-TEXT-4455";
const FILES: [(&str, &str); 4] = [
    ("a.txt", "MARKER-A-1001"),
    ("b.txt", "MARKER-B-1002"),
    ("c.txt", "MARKER-C-1003"),
    ("d.txt", "MARKER-D-1004"),
];

/// Ordinary text of about `chars` characters that starts with `marker`.
fn filler(marker: &str, chars: usize) -> String {
    let mut text = format!("{marker} is the first line of this file\n");
    let mut n = 1;
    while text.len() < chars {
        text.push_str(&format!("line {n:04}: the quick brown fox jumps over the lazy dog again\n"));
        n += 1;
    }
    text
}

/// A fixture with an 8192-token window that compacts at 50 %, and a mock
/// that reports token usage that grows with the request, like a real server.
fn small_window() -> Fixture {
    let fx = Fixture::start_with(
        |config| {
            config.context_window = 8192;
            config.max_output_tokens = 1024;
            config.compact_at_percent = 50;
        },
        &[],
    );
    fx.mock.set_auto_usage(true);
    fx
}

/// One turn that reads four files of about 6000 characters, one per round,
/// then a second short turn. Returns every request the mock received.
fn run_long_conversation(fx: &mut Fixture) -> Vec<Value> {
    fx.agent.policy = Permission::Reject;
    for (i, (name, marker)) in FILES.iter().enumerate() {
        fx.write(name, &filler(marker, 6000));
        fx.mock
            .push(call(&format!("call_{i}"), "read_file", json!({"path": name})));
    }
    fx.mock.push(say("ALL-FILES-READ"));
    let result = fx.agent.prompt(&fx.sid, &format!("{FIRST_REQUEST}: please read the four files"));
    assert_eq!(result["stopReason"], "end_turn", "first turn: {result}");
    assert!(fx.agent.permission_requests.is_empty(), "reads inside the session folder must not ask");

    fx.mock.push(say("second answer"));
    let result = fx.prompt("second question 9911");
    assert_eq!(result["stopReason"], "end_turn", "second turn: {result}");
    assert_eq!(fx.mock.unused_replies(), 0, "not every scripted reply was asked for");
    fx.mock.requests()
}

fn assert_all_valid(requests: &[Value]) {
    for (i, req) in requests.iter().enumerate().filter(|(_, r)| !is_summary_request(r)) {
        let problems = conversation_problems(req);
        assert!(problems.is_empty(), "chat request #{i} is not a valid conversation: {problems:?}");
    }
}

#[test]
fn long_conversation_is_summarised_and_later_requests_carry_the_summary() {
    let mut fx = small_window();
    fx.mock.set_summary_reply(say("SUMMARY-7788"));

    let requests = run_long_conversation(&mut fx);

    let first_summary = requests
        .iter()
        .position(is_summary_request)
        .expect("the conversation passed 50 % of the context window, but no request without `tools` (a summariser request) was sent");
    let system = &messages(&requests[first_summary])[0];
    assert_eq!(system["role"], "system", "summariser request: first message {system}");
    assert!(
        text_of(system).to_lowercase().contains("summar"),
        "the summariser request's system message should ask for a summary: {system}"
    );

    assert_all_valid(&requests);
    let later: Vec<(usize, &Value)> = requests
        .iter()
        .enumerate()
        .skip(first_summary + 1)
        .filter(|(_, r)| !is_summary_request(r))
        .collect();
    assert!(!later.is_empty(), "no chat request followed the summariser request");
    for (i, req) in later {
        assert!(
            messages(req)
                .iter()
                .any(|m| m["role"] == "user" && text_of(m).contains("SUMMARY-7788")),
            "chat request #{i} (after compaction) has no user message with the summary"
        );
        assert!(
            conversation_text(req).contains(FIRST_REQUEST),
            "chat request #{i} (after compaction) lost the text of the first request"
        );
    }
}

#[test]
fn failed_summary_still_leaves_a_valid_conversation_with_earlier_text() {
    let mut fx = small_window();
    fx.mock.set_summary_reply(Reply::Status(
        500,
        r#"{"error":{"message":"the summariser broke","type":"server_error"}}"#.to_string(),
    ));

    let requests = run_long_conversation(&mut fx);

    let first_summary = requests
        .iter()
        .position(is_summary_request)
        .expect("the conversation passed 50 % of the context window, but no summariser request was sent");
    assert_all_valid(&requests);

    // The last request belongs to the second turn. If history had been
    // dropped it would hold nothing of the early part of the first turn.
    let last = requests
        .iter()
        .enumerate()
        .skip(first_summary + 1)
        .filter(|(_, r)| !is_summary_request(r))
        .next_back()
        .expect("no chat request followed the failed summariser request")
        .1;
    let text = conversation_text(last);
    assert!(text.contains("second question 9911"), "the last request is not the second turn's");
    let early = [FIRST_REQUEST, "MARKER-A-1001", "MARKER-B-1002", "a.txt", "b.txt"];
    assert!(
        early.iter().any(|needle| text.contains(needle)),
        "after a failed summary the next turn's request holds nothing of the earlier conversation \
         (looked for any of {early:?})"
    );
}

#[test]
fn large_tool_result_is_capped_and_says_so() {
    let mut fx = Fixture::start_with(|config| config.context_window = 8192, &[]);
    let big = filler("MARKER-BIG-2002", 60_000);
    fx.write("big.txt", &big);
    fx.agent.policy = Permission::Reject;

    let result = fx.turn(vec![call("call_1", "read_file", json!({"path": "big.txt"})), say("Read what fits.")]);

    assert_eq!(result["stopReason"], "end_turn", "result: {result}");
    let told = fx
        .mock
        .requests()
        .iter()
        .find_map(|req| tool_result(req, "call_1"))
        .expect("the model got no tool result for the read");
    let length = told.chars().count();
    // The cap is a quarter of the window in tokens. The agent works out the characters per
    // token from the first request: its size against the prompt tokens the mock reported.
    let first = fx.mock.request(0);
    let texts: usize = messages(&first).iter().map(|m| text_of(m).chars().count()).sum();
    let sent = texts + first["tools"].to_string().chars().count();
    let reported = fx.agent.updates_of("usage_update")[0]["used"].as_u64().unwrap() as f64;
    let cap = 8192.0 * 0.25 * sent as f64 / reported;
    assert!(
        (length as f64) < cap * 1.15,
        "a {}-character file gave a tool result of {length} characters; a quarter of the window is about {cap:.0}",
        big.len()
    );
    assert!(length > 500, "the tool result is suspiciously short ({length} characters): {told:?}");
    let lower = told.to_lowercase();
    assert!(
        ["left out", "omitted", "truncat", "cut", "not shown", "shortened", "skipped"]
            .iter()
            .any(|w| lower.contains(w)),
        "the tool result must say that characters were left out; it ends with: {:?}",
        told.chars().rev().take(300).collect::<String>().chars().rev().collect::<String>()
    );
}
