//! The token tally: one small file per chat at `<home>/usage/<chat id>.json`
//! that the agent keeps current while it works. `llamactl stats` reads these
//! files for an on-screen card.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rh_e2e::*;
use serde_json::{Value, json};

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).expect("clock").as_millis() as u64
}

fn counts(input: u64, output: u64, requests: u64) -> Value {
    json!({"input_tokens": input, "output_tokens": output, "requests": requests})
}

/// A text answer that reports this token usage.
fn answer(text: &str, prompt: u64, completion: u64) -> Reply {
    Sse::new().text(text).end_with_usage("stop", prompt, completion)
}

/// A `read_file` call that reports this token usage.
fn read_call(id: &str, path: &str, prompt: u64, completion: u64) -> Reply {
    Sse::new()
        .tool_call(id, "read_file", &json!({"path": path}))
        .end_with_usage("tool_calls", prompt, completion)
}

/// Ordinary text of about `chars` characters.
fn filler(chars: usize) -> String {
    let mut text = String::new();
    let mut n = 1;
    while text.len() < chars {
        text.push_str(&format!("line {n:04}: the quick brown fox jumps over the lazy dog again\n"));
        n += 1;
    }
    text
}

/// True once the tally shows a finished turn and this many model requests.
fn finished_with(requests: u64) -> impl Fn(&Value) -> bool {
    move |tally| tally["working"] == false && tally["total"]["requests"] == requests
}

/// `used` of the last `usage_update` the agent sent Zeron.
fn last_reported_use(agent: &Agent) -> Value {
    let updates = agent.updates_of("usage_update");
    updates.last().expect("the agent sent no `usage_update`")["used"].clone()
}

#[test]
fn a_turn_writes_the_chats_tally_file() {
    let mut fx = Fixture::start();
    fx.mock.push(answer("ok", 1200, 34));
    let started = now_ms();

    let result = fx.prompt("Please   count\n the  tokens");

    assert_eq!(result["stopReason"], "end_turn", "result: {result}");
    let tally = fx.tally_when("one finished request", finished_with(1));
    let ended = now_ms();
    assert_eq!(tally["id"], fx.sid.as_str(), "tally: {tally}");
    assert_eq!(tally["title"], "Please count the tokens", "tally: {tally}");
    assert!(same_path(&tally["cwd"], fx.cwd.path()), "tally: {tally}");
    assert_eq!(tally["model"], "mock-model", "tally: {tally}");
    let effort = &option_by_category(&fx.config_options, "thought_level")["currentValue"];
    assert_eq!(&tally["effort"], effort, "tally: {tally}");
    assert_eq!(tally["context_window"], 65536, "tally: {tally}");
    assert_eq!(tally["working"], false, "tally: {tally}");
    assert_eq!(tally["total"], counts(1200, 34, 1), "tally: {tally}");
    assert_eq!(tally["last"]["input_tokens"], 1200, "tally: {tally}");
    assert_eq!(tally["last"]["output_tokens"], 34, "tally: {tally}");
    assert_eq!(
        tally["context_used"],
        last_reported_use(&fx.agent),
        "context_used must be the number Zeron was given; tally: {tally}"
    );
    assert_eq!(tally["pid"], fx.agent.pid(), "tally: {tally}");
    for stamp in ["updated_ms", "last.at_ms"] {
        let value = stamp.split('.').fold(&tally, |v, key| &v[key]).as_u64();
        assert!(
            value.is_some_and(|ms| ms >= started && ms <= ended),
            "{stamp} should be a time during the turn ({started}..={ended}); tally: {tally}"
        );
    }
}

#[test]
fn todays_counts_are_kept_under_todays_date() {
    let mut fx = Fixture::start();
    fx.mock.push(answer("ok", 1200, 34));
    let day_before = local_date();

    fx.prompt("hi");

    let tally = fx.tally_when("one finished request", finished_with(1));
    let day_after = local_date();
    let days = tally["days"].as_object().unwrap_or_else(|| panic!("`days` is not an object: {tally}"));
    assert_eq!(days.len(), 1, "one day of use must give one entry in `days`: {tally}");
    let (day, counted) = days.iter().next().unwrap();
    assert!(
        *day == day_before || *day == day_after,
        "`days` is keyed {day:?}, expected today's date {day_after:?}"
    );
    assert_eq!(counted, &counts(1200, 34, 1), "tally: {tally}");
}

#[test]
fn a_tool_round_counts_both_requests() {
    let mut fx = Fixture::start();
    fx.write("notes.txt", "KEYWORD-31\n");
    fx.agent.policy = Permission::Reject;

    let result = fx.turn(vec![read_call("call_1", "notes.txt", 1000, 20), answer("Read it.", 1500, 30)]);

    assert_eq!(result["stopReason"], "end_turn", "result: {result}");
    let tally = fx.tally_when("two finished requests", finished_with(2));
    assert_eq!(tally["total"], counts(2500, 50, 2), "tally: {tally}");
    assert_eq!(tally["last"]["input_tokens"], 1500, "`last` must be the newest reply: {tally}");
    assert_eq!(tally["last"]["output_tokens"], 30, "`last` must be the newest reply: {tally}");
    assert_eq!(tally["context_used"], last_reported_use(&fx.agent), "tally: {tally}");
}

#[test]
fn two_turns_add_up_in_one_file() {
    let mut fx = Fixture::start();
    fx.mock.push(answer("first answer", 1200, 34));
    fx.prompt("the first question");
    fx.tally_when("the first turn", finished_with(1));

    fx.mock.push(answer("second answer", 1300, 40));
    fx.prompt("the second question");

    let tally = fx.tally_when("the second turn", finished_with(2));
    assert_eq!(tally["total"], counts(2500, 74, 2), "tally: {tally}");
    assert_eq!(tally["last"]["input_tokens"], 1300, "tally: {tally}");
    assert_eq!(tally["title"], "the first question", "the title is the chat's first message: {tally}");
    let files: Vec<String> = std::fs::read_dir(fx.home.path().join("usage"))
        .expect("the usage folder")
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.ends_with(".json"))
        .collect();
    assert_eq!(files, vec![format!("{}.json", fx.sid)], "one chat keeps one tally file");
}

#[test]
fn the_tally_continues_after_the_agent_restarts() {
    let home = temp_dir("home");
    let cwd = temp_dir("cwd");
    let mock = MockLlm::start();
    ConfigToml::new(&mock.base_url()).write(home.path());

    let sid = {
        let mut first = Agent::spawn(home.path());
        first.initialize();
        let (sid, _) = first.new_session(cwd.path());
        mock.push(answer("one", 1200, 34));
        first.prompt(&sid, "asked before the restart");
        wait_for_tally(home.path(), &sid, "the first turn", finished_with(1));
        first.close_stdin();
        first.wait_exit(Duration::from_secs(5));
        sid
    };

    let mut second = Agent::spawn(home.path());
    second.initialize();
    second
        .load_session(&sid, cwd.path())
        .unwrap_or_else(|e| panic!("session/load of a saved session failed: {e}"));
    mock.push(answer("two", 1300, 40));
    second.prompt(&sid, "asked after the restart");

    let tally = wait_for_tally(home.path(), &sid, "the turn after the restart", finished_with(2));
    assert_eq!(tally["total"], counts(2500, 74, 2), "tally: {tally}");
    assert_eq!(tally["title"], "asked before the restart", "tally: {tally}");
    assert_eq!(tally["pid"], second.pid(), "the file names the process that wrote it last: {tally}");
}

#[test]
fn speeds_the_server_reports_end_up_in_last() {
    let mut fx = Fixture::start();
    // What llama-server sends, in its own field names.
    let timings = json!({
        "cache_n": 0,
        "prompt_n": 800,
        "prompt_ms": 3193.613,
        "prompt_per_token_ms": 3.992,
        "prompt_per_second": 250.5,
        "predicted_n": 16,
        "predicted_ms": 435.374,
        "predicted_per_token_ms": 27.211,
        "predicted_per_second": 36.75,
    });
    fx.mock
        .push(Sse::new().text("ok").end_with_timings("stop", 800, 16, timings));

    fx.prompt("hi");

    let tally = fx.tally_when("one finished request", finished_with(1));
    assert_eq!(tally["last"]["prompt_per_second"].as_f64(), Some(250.5), "tally: {tally}");
    assert_eq!(tally["last"]["output_per_second"].as_f64(), Some(36.75), "tally: {tally}");
    assert_eq!(tally["total"], counts(800, 16, 1), "tally: {tally}");
}

#[test]
fn without_server_speeds_the_output_speed_is_measured() {
    let mut fx = Fixture::start();
    // The stream runs for at least 300 ms and reports 30 tokens written.
    fx.mock
        .push(Sse::new().text("one ").pause(300).text("two").end_with_usage("stop", 1200, 30));

    fx.prompt("hi");

    let tally = fx.tally_when("one finished request", finished_with(1));
    let speed = tally["last"]["output_per_second"]
        .as_f64()
        .unwrap_or_else(|| panic!("output_per_second must be a number: {tally}"));
    assert!(speed.is_finite() && speed >= 0.0, "output_per_second is {speed}: {tally}");
    assert!(
        speed > 0.0 && speed <= 100.0,
        "30 tokens over at least 0.3 s is more than 0 and at most 100 a second, got {speed}"
    );
    assert_eq!(tally["last"]["prompt_per_second"].as_f64(), Some(0.0), "unknown is stored as 0: {tally}");
}

#[test]
fn a_cancelled_turn_is_not_left_marked_as_working() {
    let mut fx = Fixture::start();
    fx.write("notes.txt", "KEYWORD-31\n");
    fx.agent.policy = Permission::Reject;
    fx.mock.push(read_call("call_1", "notes.txt", 1000, 20));
    fx.mock.push(Sse::new().text("Half an ans").stall());

    let id = fx.agent.start_prompt(&fx.sid, "read the notes");
    fx.agent.pump_until(Duration::from_secs(20), "the first streamed text", |a| {
        !a.message_text().is_empty()
    });
    let during = fx.tally_when("the first request, while the turn still runs", |t| t["total"]["requests"] == 1);
    assert_eq!(during["working"], true, "a running turn must show as working: {during}");
    assert_eq!(during["title"], "read the notes", "tally: {during}");

    let sid = fx.sid.clone();
    fx.agent.cancel(&sid);
    let result = fx
        .agent
        .wait_response(id, Duration::from_secs(15))
        .expect("a cancelled prompt resolves with a result, not an error");
    assert_eq!(result["stopReason"], "cancelled", "result: {result}");

    let after = fx.tally_when("the end of the cancelled turn", |t| t["working"] == false);
    assert_eq!(
        after["total"],
        counts(1000, 20, 1),
        "a reply that was cut off before the server reported usage counts nothing: {after}"
    );
}

#[test]
fn a_refused_request_counts_nothing_and_the_turn_is_not_left_working() {
    let mut fx = Fixture::start();
    fx.mock
        .fail_chat(Some((500, r#"{"error":{"message":"the model fell over","type":"server_error"}}"#)));

    let answer_1 = fx.agent.try_prompt(&fx.sid, "hello there");

    assert!(answer_1.is_err(), "a failed model request should fail the prompt: {answer_1:?}");
    let failed = fx.tally_when("the end of the failed turn", |t| t["working"] == false);
    assert_eq!(failed["total"], counts(0, 0, 0), "tally: {failed}");

    fx.mock.fail_chat(None);
    fx.mock.push(answer("ok", 700, 9));
    fx.prompt("hello again");

    let tally = fx.tally_when("the turn that worked", finished_with(1));
    assert_eq!(tally["total"], counts(700, 9, 1), "tally: {tally}");
    assert_eq!(tally["title"], "hello there", "tally: {tally}");
}

#[test]
fn compact_counts_its_summariser_request_and_lowers_context_used() {
    let mut fx = Fixture::start();
    fx.mock.set_auto_usage(true);
    fx.agent.policy = Permission::Reject;
    fx.write("big.txt", &filler(8000));
    let result = fx.turn(vec![read_call("call_1", "big.txt", 0, 20), answer("I have read it.", 0, 30)]);
    assert_eq!(result["stopReason"], "end_turn", "result: {result}");
    let before = fx.tally_when("the first turn", finished_with(2));
    let used_before = before["context_used"].as_u64().expect("context_used");

    fx.mock
        .set_summary_reply(Sse::new().text("SUMMARY-7788").end_with_usage("stop", 0, 21));
    let result = fx.prompt("/compact");

    assert_eq!(result["stopReason"], "end_turn", "result: {result}");
    let summaries = fx.mock.requests().iter().filter(|r| is_summary_request(r)).count();
    assert_eq!(summaries, 1, "`/compact` should send one summariser request");
    let after = fx.tally_when("the summariser request", finished_with(3));
    assert_eq!(
        after["total"]["output_tokens"].as_u64(),
        Some(before["total"]["output_tokens"].as_u64().unwrap() + 21),
        "tally: {after}"
    );
    assert!(
        after["total"]["input_tokens"].as_u64() > before["total"]["input_tokens"].as_u64(),
        "the summariser request's prompt must be counted; before: {before}, after: {after}"
    );
    assert_eq!(after["last"]["output_tokens"], 21, "tally: {after}");
    let used_after = after["context_used"].as_u64().expect("context_used");
    assert!(
        used_after > 0 && used_after < used_before,
        "context_used was {used_before} before `/compact` and {used_after} after it"
    );
}

#[test]
fn an_overflow_compaction_is_counted_once_and_lowers_context_used() {
    let mut fx = Fixture::start();
    fx.mock.set_auto_usage(true);
    fx.agent.policy = Permission::Reject;
    fx.write("big.txt", &filler(40_000));
    let result = fx.turn(vec![read_call("call_1", "big.txt", 0, 20), answer("I have read it.", 0, 30)]);
    assert_eq!(result["stopReason"], "end_turn", "result: {result}");
    let before = fx.tally_when("the first turn", finished_with(2));
    let used_before = before["context_used"].as_u64().expect("context_used");

    // The server refuses the next request as too long; the agent summarises and asks again.
    fx.mock.push(Reply::Status(
        400,
        r#"{"error":{"code":400,"message":"the request exceeds the available context size, try increasing it","type":"exceed_context_size_error"}}"#
            .to_string(),
    ));
    fx.mock.push(answer("Carrying on.", 0, 12));
    fx.agent.clear_events();
    let result = fx.prompt("and now?");

    assert_eq!(result["stopReason"], "end_turn", "result: {result}");
    assert_eq!(fx.agent.message_text(), "Carrying on.");
    assert_eq!(fx.mock.unused_replies(), 0, "not every scripted reply was asked for");
    let summaries = fx.mock.requests().iter().filter(|r| is_summary_request(r)).count();
    assert!(summaries >= 1, "the refused request should have led to a summariser request");
    // Answered: two in the first turn, the summariser request(s), and the retry. The refused one is not.
    let after = fx.tally_when("the turn after the overflow", finished_with(3 + summaries as u64));
    assert_eq!(after["last"]["output_tokens"], 12, "tally: {after}");
    assert_eq!(after["context_used"], last_reported_use(&fx.agent), "tally: {after}");
    let used_after = after["context_used"].as_u64().expect("context_used");
    assert!(
        used_after > 0 && used_after < used_before,
        "context_used was {used_before} before the overflow and {used_after} after the summary"
    );
}

#[test]
fn a_usage_folder_that_cannot_be_written_does_not_break_a_turn() {
    let mut fx = Fixture::start();
    // A file where the folder should be: no tally can be written.
    let blocker = fx.home.path().join("usage");
    std::fs::write(&blocker, "not a folder").expect("write the blocking file");
    fx.write("notes.txt", "KEYWORD-31\n");
    fx.agent.policy = Permission::Reject;

    let result = fx.turn(vec![read_call("call_1", "notes.txt", 1000, 20), answer("Read it.", 1500, 30)]);

    assert_eq!(result["stopReason"], "end_turn", "result: {result}");
    assert_eq!(fx.agent.message_text(), "Read it.");
    assert_eq!(result["usage"]["inputTokens"], 2500, "result: {result}");
    assert!(fx.tool_result(1, "call_1").contains("KEYWORD-31"), "the tool round must still work");

    fx.agent.clear_events();
    fx.mock.push(answer("Still here.", 1600, 5));
    let result = fx.prompt("and again");

    assert_eq!(result["stopReason"], "end_turn", "result: {result}");
    assert_eq!(fx.agent.message_text(), "Still here.");
    assert!(fx.agent.is_running(), "the agent exited");
    assert_eq!(std::fs::read_to_string(&blocker).expect("the blocking file"), "not a folder");
}

// ---- the file itself, read once ---------------------------------------------
//
// The tests above wait for the file to show what they expect. These read it a
// single time, the moment `session/prompt` is answered: by then it must be final.

#[test]
fn the_tally_is_final_the_moment_the_prompt_is_answered() {
    let mut fx = Fixture::start();
    fx.write("notes.txt", "KEYWORD-31\n");
    fx.agent.policy = Permission::Reject;

    let result = fx.turn(vec![read_call("call_1", "notes.txt", 1000, 20), answer("Read it.", 1500, 30)]);

    let tally = read_tally(fx.home.path(), &fx.sid).expect("no readable tally file when the prompt was answered");
    assert_eq!(result["stopReason"], "end_turn", "result: {result}");
    assert_eq!(tally["working"], false, "tally: {tally}");
    assert_eq!(tally["total"], counts(2500, 50, 2), "tally: {tally}");
    assert_eq!(tally["last"]["input_tokens"], 1500, "tally: {tally}");
    assert_eq!(tally["context_used"], last_reported_use(&fx.agent), "tally: {tally}");
    assert_eq!(tally["title"], "go", "tally: {tally}");
}

#[test]
fn two_agents_with_one_chat_open_add_to_the_same_tally() {
    let home = temp_dir("home");
    let cwd = temp_dir("cwd");
    let mock = MockLlm::start();
    ConfigToml::new(&mock.base_url()).write(home.path());

    let mut a = Agent::spawn(home.path());
    a.initialize();
    let (sid, _) = a.new_session(cwd.path());
    mock.push(answer("one", 100, 1));
    a.prompt(&sid, "asked of agent A");

    // A second agent process opens the same chat while the first still has it.
    let mut b = Agent::spawn(home.path());
    b.initialize();
    b.load_session(&sid, cwd.path())
        .unwrap_or_else(|e| panic!("session/load of a saved session failed: {e}"));
    mock.push(answer("two", 200, 2));
    b.prompt(&sid, "asked of agent B");
    let after_b = read_tally(home.path(), &sid).expect("no readable tally file after agent B's turn");
    assert_eq!(after_b["total"], counts(300, 3, 2), "B must add to what A counted: {after_b}");
    assert_eq!(after_b["pid"], b.pid(), "tally: {after_b}");

    // A knows nothing of B's turn; its next one must not undo it.
    mock.push(answer("three", 400, 4));
    a.prompt(&sid, "asked of agent A again");

    let tally = read_tally(home.path(), &sid).expect("no readable tally file after agent A's second turn");
    assert_eq!(tally["total"], counts(700, 7, 3), "tally: {tally}");
    let days = tally["days"].as_object().unwrap_or_else(|| panic!("`days` is not an object: {tally}"));
    let per_day = days.values().fold((0, 0), |sum, day| {
        (sum.0 + day["input_tokens"].as_u64().unwrap_or(0), sum.1 + day["requests"].as_u64().unwrap_or(0))
    });
    assert_eq!(per_day, (700, 3), "the per-day counts must add up to the total: {tally}");
    assert_eq!(tally["last"]["input_tokens"], 400, "tally: {tally}");
    assert_eq!(tally["title"], "asked of agent A", "tally: {tally}");
    assert_eq!(tally["working"], false, "tally: {tally}");
    assert_eq!(tally["pid"], a.pid(), "the file names the process that wrote it last: {tally}");
}

#[test]
fn a_reply_that_arrives_within_a_moment_has_no_measured_output_speed() {
    let mut fx = Fixture::start();
    // No `timings`, and the whole reply is there a few milliseconds after it began:
    // how fast 34 tokens were written cannot be told from that.
    fx.mock.push(answer("ok", 1200, 34));

    fx.prompt("hi");

    let tally = read_tally(fx.home.path(), &fx.sid).expect("no readable tally file when the prompt was answered");
    assert_eq!(tally["total"], counts(1200, 34, 1), "tally: {tally}");
    assert_eq!(tally["last"]["output_per_second"].as_f64(), Some(0.0), "unknown is stored as 0: {tally}");
    assert_eq!(tally["last"]["prompt_per_second"].as_f64(), Some(0.0), "unknown is stored as 0: {tally}");
}

#[test]
fn a_tally_file_that_cannot_be_understood_is_set_aside_not_overwritten() {
    let mut fx = Fixture::start();
    let path = tally_path(fx.home.path(), &fx.sid);
    let broken = r#"{"id":"cut off in the middle","total":{"input_tokens":98765,"#;
    std::fs::create_dir_all(path.parent().expect("the usage folder")).expect("create the usage folder");
    std::fs::write(&path, broken).expect("write the broken tally");
    fx.mock.push(answer("ok", 1200, 34));

    let result = fx.prompt("hi");

    assert_eq!(result["stopReason"], "end_turn", "result: {result}");
    let tally = read_tally(fx.home.path(), &fx.sid).expect("no readable tally file when the prompt was answered");
    assert_eq!(tally["total"], counts(1200, 34, 1), "counting starts again: {tally}");
    let kept = std::fs::read_to_string(path.with_extension("json.corrupt"))
        .expect("the broken file should have been kept as <chat id>.json.corrupt");
    assert_eq!(kept, broken);
}

// ---- the size of the conversation before the model has counted it ---------------

#[test]
fn context_used_is_estimated_while_the_first_reply_is_awaited() {
    let mut fx = Fixture::start();
    fx.mock.push(Sse::new().text("Half an ans").stall());
    let question = format!("What is this about?\n{}", filler(8000));

    let id = fx.agent.start_prompt(&fx.sid, &question);
    fx.agent.pump_until(Duration::from_secs(20), "the first streamed text", |a| {
        !a.message_text().is_empty()
    });

    let during = fx.tally_when("the running turn", |t| t["working"] == true);
    assert_eq!(during["total"], counts(0, 0, 0), "no reply has finished yet: {during}");
    let used = during["context_used"].as_u64().unwrap_or_else(|| panic!("context_used: {during}"));
    // 8000 characters are some 2000 tokens; the estimate may be rough, but not nothing.
    assert!(
        (1000..65536).contains(&used),
        "context_used should estimate a conversation of 8000 characters, got {used}"
    );
    assert!(
        fx.agent.updates_of("usage_update").is_empty(),
        "the estimate is for the tally only; Zeron gets no `usage_update` before the model has answered"
    );

    let sid = fx.sid.clone();
    fx.agent.cancel(&sid);
    let result = fx.agent.wait_response(id, Duration::from_secs(15)).expect("a cancelled prompt resolves with a result");
    assert_eq!(result["stopReason"], "cancelled", "result: {result}");
}

#[test]
fn context_used_starts_a_turn_at_the_models_own_count_when_that_is_larger() {
    let mut fx = Fixture::start();
    // The model counted far more than the few words of this chat would suggest.
    fx.mock.push(answer("first answer", 30_000, 34));
    fx.prompt("the first question");
    let before = read_tally(fx.home.path(), &fx.sid).expect("no readable tally file after the first turn");
    assert_eq!(before["context_used"], 30_034, "tally: {before}");

    fx.mock.push(Sse::new().text("Half an ans").stall());
    let id = fx.agent.start_prompt(&fx.sid, "the second question");
    fx.agent.pump_until(Duration::from_secs(20), "the second turn's first streamed text", |a| {
        a.message_text().contains("Half an ans")
    });

    let during = fx.tally_when("the running second turn", |t| t["working"] == true);
    assert_eq!(during["context_used"], 30_034, "an estimate must not lower the model's count: {during}");

    let sid = fx.sid.clone();
    fx.agent.cancel(&sid);
    let result = fx.agent.wait_response(id, Duration::from_secs(15)).expect("a cancelled prompt resolves with a result");
    assert_eq!(result["stopReason"], "cancelled", "result: {result}");
}
