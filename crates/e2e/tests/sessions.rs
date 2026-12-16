//! Saving a session and loading it in a new process.

use std::time::Duration;

use rh_e2e::*;

#[test]
fn saved_session_loads_in_a_new_process_with_its_history() {
    let home = temp_dir("home");
    let cwd = temp_dir("cwd");
    let mock = MockLlm::start();
    ConfigToml::new(&mock.base_url()).write(home.path());

    // First process: one completed prompt.
    let sid = {
        let mut first = Agent::spawn(home.path());
        first.initialize();
        let (sid, _) = first.new_session(cwd.path());
        mock.push(say("Noted: pineapple-42."));
        let result = first.prompt(&sid, "Please remember the word pineapple-42.");
        assert_eq!(result["stopReason"], "end_turn", "result: {result}");
        first.close_stdin();
        first.wait_exit(Duration::from_secs(5));
        sid
    };

    // Second process, same home.
    let mut second = Agent::spawn(home.path());
    second.initialize();
    let loaded = second
        .load_session(&sid, cwd.path())
        .unwrap_or_else(|e| panic!("session/load of a saved session failed: {e}"));
    assert!(loaded["configOptions"].is_array(), "session/load result needs configOptions: {loaded}");
    option_by_category(&loaded["configOptions"], "model");
    option_by_category(&loaded["configOptions"], "thought_level");
    option_by_category(&loaded["configOptions"], "mode");

    second.clear_events();
    mock.push(say("The word was pineapple-42."));
    let result = second.prompt(&sid, "Which word did I ask you to remember?");

    assert_eq!(result["stopReason"], "end_turn", "result: {result}");
    assert_eq!(second.message_text(), "The word was pineapple-42.");
    let req = mock.last_request();
    assert_eq!(messages(&req)[0]["role"], "system");
    let q1 = find_message(&req, 1, "user", "Please remember the word pineapple-42.")
        .expect("the earlier question is missing from the request after session/load");
    let a1 = find_message(&req, q1 + 1, "assistant", "Noted: pineapple-42.")
        .expect("the earlier answer is missing from the request after session/load");
    find_message(&req, a1 + 1, "user", "Which word did I ask you to remember?")
        .expect("the new question is missing or out of order after session/load");
}

#[test]
fn load_of_an_unknown_session_returns_error_32002() {
    let home = temp_dir("home");
    let cwd = temp_dir("cwd");
    let mock = MockLlm::start();
    ConfigToml::new(&mock.base_url()).write(home.path());
    let mut agent = Agent::spawn(home.path());
    agent.initialize();

    let answer = agent.load_session("no-such-session-0000", cwd.path());

    let err = answer.expect_err("loading an unknown session must be answered with a JSON-RPC error");
    assert_eq!(err["code"], -32002, "error: {err}");
    assert!(agent.is_running(), "the agent exited after a failed session/load");
}
