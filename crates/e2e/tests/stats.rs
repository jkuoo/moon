//! `llamactl stats --json`, the one command behind the on-screen card: what it
//! says about the token tallies in `<home>/usage`.
//!
//! The command is run as the plugin runs it, with `RUSTHARNESS_HOME` pointing
//! at a home made for the test. It only reads.

use std::path::Path;
use std::time::Duration;

use rh_e2e::*;
use serde_json::{Value, json};

fn counts(input: u64, output: u64, requests: u64) -> Value {
    json!({"input_tokens": input, "output_tokens": output, "requests": requests})
}

fn write_json(path: &Path, value: &Value) {
    std::fs::write(path, value.to_string()).expect("write a tally file");
}

/// A home whose usage folder holds two chats' tallies, with today's counts
/// under `today`, and four files that are not a chat's tally.
fn write_usage(home: &Path, today: &str) {
    let usage = home.join("usage");
    std::fs::create_dir_all(&usage).expect("create the usage folder");
    let older = json!({
        "id": "chat-a",
        "title": "the older chat",
        "updated_ms": 1_000,
        "total": counts(5000, 500, 9),
        "days": {"2020-01-01": counts(4000, 400, 7), today: counts(1000, 100, 2)},
    });
    let newer = json!({
        "id": "chat-b",
        "title": "the newer chat",
        "cwd": "C:\\work\\project",
        "model": "qwen4",
        "effort": "low",
        "context_used": 4321,
        "context_window": 65536,
        // Left behind by an agent that was killed; the pid is this test's by now.
        "working": true,
        "pid": std::process::id(),
        "updated_ms": 2_000,
        "last": {
            "input_tokens": 700,
            "output_tokens": 70,
            "prompt_per_second": 250.5,
            "output_per_second": 36.75,
            "at_ms": 1_999,
        },
        "total": counts(700, 70, 1),
        "days": {today: counts(700, 70, 1)},
    });
    write_json(&usage.join("chat-a.json"), &older);
    write_json(&usage.join("chat-b.json"), &newer);

    // Each of these would change every figure, and be the newest, if it counted.
    let mut stray = older.clone();
    stray["updated_ms"] = json!(9_000);
    // A copy somebody made in Explorer: chat-a's tally under another name.
    write_json(&usage.join("chat-a - Copy.json"), &stray);
    // A write that never finished.
    write_json(&usage.join(".chat-a.json.4242.0.tmp"), &stray);
    // A tally that was set aside as unreadable.
    stray["id"] = json!("chat-c");
    write_json(&usage.join("chat-c.json.corrupt"), &stray);
    std::fs::write(usage.join("chat-d.json"), "{ not a tally").expect("write a broken tally file");
}

#[test]
fn stats_adds_up_the_tallies_in_the_usage_folder() {
    let home = temp_dir("home");
    ConfigToml::new(&unreachable_base_url()).write(home.path());
    // "Today" is this computer's date when the command runs; should midnight
    // pass in between, do it again.
    let (stats, today) = loop {
        let today = local_date();
        write_usage(home.path(), &today);
        let stats = llamactl_stats(home.path());
        if local_date() == today {
            break (stats, today);
        }
    };

    let usage = &stats["usage"];
    assert_eq!(stats["ok"], true, "stats: {stats}");
    assert_eq!(usage["today"], counts(1700, 170, 3), "today is {today}; usage: {usage}");
    assert_eq!(usage["all_time"], counts(5700, 570, 10), "usage: {usage}");
    assert_eq!(usage["sessions"], 2, "usage: {usage}");

    let latest = &usage["latest"];
    assert_eq!(latest["id"], "chat-b", "the chat that was updated last; usage: {usage}");
    assert_eq!(latest["title"], "the newer chat", "latest: {latest}");
    assert_eq!(latest["cwd"], "C:\\work\\project", "latest: {latest}");
    assert_eq!(latest["model"], "qwen4", "latest: {latest}");
    assert_eq!(latest["effort"], "low", "latest: {latest}");
    assert_eq!(latest["context_used"], 4321, "latest: {latest}");
    assert_eq!(latest["context_window"], 65536, "latest: {latest}");
    assert_eq!(latest["updated_ms"], 2_000, "latest: {latest}");
    assert_eq!(latest["pid"], std::process::id(), "latest: {latest}");
    assert_eq!(latest["total"], counts(700, 70, 1), "latest: {latest}");
    assert_eq!(latest["last"]["input_tokens"], 700, "latest: {latest}");
    assert_eq!(latest["last"]["output_tokens"], 70, "latest: {latest}");
    assert_eq!(latest["last"]["prompt_per_second"].as_f64(), Some(250.5), "latest: {latest}");
    assert_eq!(latest["last"]["output_per_second"].as_f64(), Some(36.75), "latest: {latest}");
    assert_eq!(latest["last"]["at_ms"], 1_999, "latest: {latest}");
    assert_eq!(latest["days"], json!({}), "`latest` comes without its per-day counts: {latest}");
    assert_eq!(
        latest["working"], false,
        "the process the tally names is not an agent, so nothing is working on the chat: {latest}"
    );
}

#[test]
fn stats_of_a_home_without_tallies_counts_nothing() {
    let home = temp_dir("home");
    ConfigToml::new(&unreachable_base_url()).write(home.path());

    let stats = llamactl_stats(home.path());

    let usage = &stats["usage"];
    assert_eq!(usage["today"], counts(0, 0, 0), "usage: {usage}");
    assert_eq!(usage["all_time"], counts(0, 0, 0), "usage: {usage}");
    assert_eq!(usage["sessions"], 0, "usage: {usage}");
    assert_eq!(usage["latest"], Value::Null, "usage: {usage}");
}

#[test]
fn a_chat_is_working_only_while_its_agent_is_alive() {
    let mut fx = Fixture::start();
    fx.mock.push(Sse::new().text("Half an ans").stall());
    fx.agent.start_prompt(&fx.sid, "work on this");
    fx.agent.pump_until(Duration::from_secs(20), "the first streamed text", |a| {
        !a.message_text().is_empty()
    });
    fx.tally_when("the running turn", |t| t["working"] == true);

    let during = llamactl_stats(fx.home.path());
    let latest = &during["usage"]["latest"];
    assert_eq!(latest["id"], fx.sid.as_str(), "usage: {}", during["usage"]);
    assert_eq!(latest["pid"], fx.agent.pid(), "latest: {latest}");
    assert_eq!(latest["working"], true, "a running turn must show as working: {latest}");

    // The agent is killed in the middle of the turn and never takes the mark back.
    kill_pid(fx.agent.pid());
    assert!(fx.agent.wait_exit(Duration::from_secs(10)).is_some(), "the agent did not exit when killed");
    let left = read_tally(fx.home.path(), &fx.sid).expect("the tally file of the killed agent");
    assert_eq!(left["working"], true, "the file still says so: {left}");

    let after = llamactl_stats(fx.home.path());
    let latest = &after["usage"]["latest"];
    assert_eq!(latest["id"], fx.sid.as_str(), "usage: {}", after["usage"]);
    assert_eq!(latest["working"], false, "nothing works on the chat of a dead agent: {latest}");
}
