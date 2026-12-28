//! Exercise backend changes in an isolated home, keeping the ACP session alive.
use rh_e2e::*;
use serde_json::json;
use std::fs;

#[test]
fn independent_engine_settings_survive_reload_and_invalid_switch() {
    let home = temp_dir("profiles");
    let cfg = ConfigToml::new(&unreachable_base_url());
    cfg.write(home.path());
    for (kind, port, ctx, threshold) in [
        ("llama.cpp", 17001, 32768, 72),
        ("strata", 17002, 262144, 75),
    ] {
        let spec = json!({"engine":kind, "port":port, "context_window":ctx, "compact_at_percent":threshold});
        let (ok, value) = llamactl_json(
            home.path(),
            &["profile", "apply", &spec.to_string(), "--json"],
            &[],
        );
        assert!(ok, "{value}");
    }
    let before = fs::read(home.path().join("config.toml")).unwrap();
    let db = fs::read(home.path().join("local-profiles.json")).unwrap();
    let settings: serde_json::Value = serde_json::from_slice(&db).unwrap();
    let llama = &settings["engines"]["llama.cpp"]["config"];
    let strata = &settings["engines"]["strata"]["config"];
    assert_eq!(llama["server"]["port"], 17001);
    assert_eq!(strata["server"]["port"], 17002);
    assert_eq!(llama["provider"]["context_window"], 32768);
    assert_eq!(strata["provider"]["context_window"], 262144);
    assert_eq!(llama["agent"]["compact_at_percent"], 72);
    assert_eq!(strata["agent"]["compact_at_percent"], 75);
    let missing = home.path().join("missing.json");
    let (ok, _) = llamactl_json(
        home.path(),
        &[
            "profile",
            "switch",
            "strata",
            missing.to_str().unwrap(),
            "--json",
        ],
        &[],
    );
    assert!(!ok);
    assert_eq!(fs::read(home.path().join("config.toml")).unwrap(), before);
    assert_eq!(
        fs::read(home.path().join("local-profiles.json")).unwrap(),
        db
    );
}

#[test]
fn switching_models_keeps_the_conversation_and_rejects_a_stale_picker_id() {
    let mut fx = Fixture::start();
    fx.mock.push(say("I remember the blue folder."));
    fx.prompt("Remember the blue folder.");
    let path = fx.home.path().join("config.toml");
    let before = fs::read_to_string(&path).unwrap();
    let switched = before.replace("mock-model", "second-model").replace(
        "[server]",
        "[server]\nengine = 'strata'\nmodel_path = 'profile.json'",
    );
    fs::write(&path, &switched).unwrap();
    fx.mock.push(say("Blue."));
    assert_eq!(fx.prompt("Which color?")["stopReason"], "end_turn");
    let req = fx.mock.last_request();
    assert_eq!(req["model"], "second-model");
    assert!(
        req["messages"]
            .to_string()
            .contains("I remember the blue folder.")
    );
    let (ok, err) = llamactl_json(
        fx.home.path(),
        &["profile", "load-id", "lm-0000000000000000", "--json"],
        &[],
    );
    assert!(!ok && err.to_string().contains("removed"), "{err}");
    assert_eq!(fs::read_to_string(&path).unwrap(), switched);
}

#[test]
fn reconnect_after_a_cut_stream_preserves_text_and_does_not_repeat_tools() {
    let mut fx = Fixture::start();
    let path = fx.home.path().join("config.toml");
    let cfg = fs::read_to_string(&path).unwrap().replace(
        "autostart = false",
        "autostart = true\nmodel_path = 'test.gguf'",
    );
    fs::write(&path, cfg).unwrap();
    fx.write("file.txt", "sample");
    fx.mock
        .push(call("one", "read_file", json!({"path":"file.txt"})));
    fx.mock.push(Sse::new().text("First part.").close());
    fx.mock.push(say("Second part."));
    assert_eq!(fx.prompt("Read the file.")["stopReason"], "end_turn");
    assert_eq!(fx.agent.updates_of("tool_call").len(), 1);
    let req = fx.mock.last_request();
    assert!(req["messages"].to_string().contains("First part."));
    assert!(conversation_problems(&req).is_empty());
    assert!(fx.agent.message_text().ends_with("Second part."));
}
