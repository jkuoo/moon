//! First-run setup through `llamactl setup` and `llamactl setup apply`, as the
//! plugin runs them, and what the agent does with the settings setup writes.
//!
//! Every test has its own RustHarness home and its own folder of fake files; the
//! search is pointed at that folder with `RUSTHARNESS_SEARCH`, and PATH at an
//! empty folder, so nothing on this PC is looked at or changed.

use std::path::{Path, PathBuf};

use rh_e2e::*;
use serde_json::Value;
use tempfile::TempDir;

/// The reasoning part of a chat template like Qwen4's.
const LEVELLED_TEMPLATE: &str = "{%- if reasoning_effort is not none and reasoning_effort not in ('xhigh', 'high', 'low', 'off') -%}{{ raise_exception('bad') }}{%- endif -%}{{ messages }}";

struct Pc {
    home: TempDir,
    files: TempDir,
    empty_path: TempDir,
}

impl Pc {
    fn new() -> Pc {
        Pc { home: temp_dir("setup-home"), files: temp_dir("setup-files"), empty_path: temp_dir("setup-path") }
    }

    fn file(&self, rel: &str) -> PathBuf {
        self.files.path().join(rel)
    }

    fn config(&self) -> PathBuf {
        self.home.path().join("config.toml")
    }

    fn run(&self, args: &[&str]) -> (bool, Value) {
        llamactl_json(
            self.home.path(),
            args,
            &[("RUSTHARNESS_SEARCH", self.files.path().as_os_str()), ("PATH", self.empty_path.path().as_os_str())],
        )
    }

    /// A config whose server program and model are not on this PC.
    fn write_missing_config(&self) {
        let text = format!(
            "# written by hand\n[server]\nexe = '{}'\nmodel_path = '{}'\nmmproj_path = ''\n",
            self.file("nowhere\\llama-server.exe").display(),
            self.file("nowhere\\model.gguf").display()
        );
        std::fs::write(self.config(), text).unwrap();
    }

    /// llama.cpp in a folder, a model split in three, and its image file.
    fn add_files(&self) {
        std::fs::create_dir_all(self.file("llama-b9999-bin-win-cuda-x64")).unwrap();
        std::fs::write(self.file("llama-b9999-bin-win-cuda-x64\\llama-server.exe"), b"MZ not really").unwrap();
        let part = |n: u32| self.file(&format!("Models\\Big\\Big-Model-Q4_K_M-{n:05}-of-00003.gguf"));
        write_gguf(
            &part(1),
            &[
                ("general.architecture", Gguf::Text("qwen4exp")),
                ("general.name", Gguf::Text("Big Model 30B")),
                ("qwen4exp.context_length", Gguf::Number(262144)),
                ("qwen4exp.nextn_predict_layers", Gguf::Number(1)),
                ("tokenizer.chat_template", Gguf::Text(LEVELLED_TEMPLATE)),
                ("split.count", Gguf::Number(3)),
            ],
        );
        write_gguf(&part(2), &[("split.no", Gguf::Number(1))]);
        write_gguf(&part(3), &[("split.no", Gguf::Number(2))]);
        write_gguf(
            &self.file("Models\\Big\\mmproj-Big-F16.gguf"),
            &[("general.architecture", Gguf::Text("clip")), ("general.type", Gguf::Text("mmproj"))],
        );
        write_gguf(
            &self.file("Downloads\\tiny-chat.gguf"),
            &[
                ("general.architecture", Gguf::Text("llama")),
                ("general.name", Gguf::Text("Tiny Chat")),
                ("llama.context_length", Gguf::Number(4096)),
                ("tokenizer.chat_template", Gguf::Text("{{ messages }}")),
            ],
        );
    }
}

fn path_of(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

#[test]
fn setup_reports_what_is_missing_and_what_was_found() {
    let pc = Pc::new();
    pc.write_missing_config();
    pc.add_files();

    let (ok, out) = pc.run(&["setup", "--json"]);
    assert!(ok, "{out}");
    assert_eq!(out["ok"], true);
    assert_eq!(out["needed"], true, "{out}");
    assert_eq!(out["local"], true);
    assert_eq!(out["files"]["server"]["found"], false);
    assert_eq!(out["files"]["model"]["found"], false);
    assert!(out["message"].as_str().unwrap().contains("Choose the llama.cpp server program"), "{out}");

    let found = &out["found"];
    assert_eq!(found["complete"], true, "{found}");
    let servers = found["servers"].as_array().unwrap();
    assert_eq!(servers.len(), 1, "{found}");
    assert!(servers[0]["path"].as_str().unwrap().ends_with("llama-server.exe"));
    let models = found["models"].as_array().unwrap();
    assert_eq!(models.len(), 2, "the three parts are one model: {found}");
    let big = models.iter().find(|m| m["name"] == "Big-Model-Q4_K_M").expect("the split model");
    assert_eq!(big["path"], path_of(&pc.file("Models\\Big\\Big-Model-Q4_K_M-00001-of-00003.gguf")));
    assert_eq!((big["parts"].as_u64(), big["parts_found"].as_u64(), big["complete"].as_bool()), (Some(3), Some(3), Some(true)));
    let images = found["mmproj"].as_array().unwrap();
    assert_eq!(images.len(), 1, "{found}");
    assert!(!models.iter().any(|m| m["path"].as_str().unwrap().contains("mmproj")));

    // Without the search, only the files are reported, and quickly.
    let (ok, quick) = pc.run(&["setup", "--json", "--no-scan"]);
    assert!(ok && quick["found"].is_null() && quick["needed"] == true, "{quick}");
}

#[test]
fn setup_finds_a_server_on_path() {
    let pc = Pc::new();
    pc.write_missing_config();
    std::fs::write(pc.empty_path.path().join("llama-server.exe"), b"MZ").unwrap();
    let (_, out) = pc.run(&["setup", "--json"]);
    let servers = out["found"]["servers"].as_array().unwrap();
    assert_eq!(servers.len(), 1, "{out}");
    assert_eq!(servers[0]["path"], path_of(&pc.empty_path.path().join("llama-server.exe")));
}

#[test]
fn checking_setup_never_writes_the_config() {
    let pc = Pc::new();
    // No config file at all: the check must not make one.
    let (ok, _) = pc.run(&["setup", "--json", "--no-scan"]);
    assert!(ok);
    assert!(!pc.config().exists(), "setup created a config file");
    pc.write_missing_config();
    let before = std::fs::read(pc.config()).unwrap();
    pc.run(&["setup", "--json"]);
    assert_eq!(std::fs::read(pc.config()).unwrap(), before, "setup changed the config file");
}

#[test]
fn apply_saves_part_one_and_settings_that_suit_the_model() {
    let pc = Pc::new();
    pc.write_missing_config();
    pc.add_files();
    let exe = pc.file("llama-b9999-bin-win-cuda-x64\\llama-server.exe");
    let later_part = pc.file("Models\\Big\\Big-Model-Q4_K_M-00002-of-00003.gguf");
    let image = pc.file("Models\\Big\\mmproj-Big-F16.gguf");

    let (ok, out) = pc.run(&[
        "setup", "apply", "--server", &path_of(&exe), "--model", &path_of(&later_part), "--mmproj", &path_of(&image), "--json",
    ]);
    assert!(ok, "{out}");
    assert_eq!(out["ok"], true);
    assert_eq!(out["model"], path_of(&pc.file("Models\\Big\\Big-Model-Q4_K_M-00001-of-00003.gguf")));
    assert_eq!(out["model_name"], "big-model-30b");
    assert_eq!(out["draft_mtp"], true);
    assert_eq!(out["reasoning_levels"], serde_json::json!(["minimal", "low", "high", "xhigh"]));
    assert!(out["message"].as_str().unwrap().starts_with("Saved."), "{out}");

    let text = std::fs::read_to_string(pc.config()).unwrap();
    assert!(text.starts_with("# written by hand"), "the comment was lost:\n{text}");
    let (_, now) = pc.run(&["setup", "--json", "--no-scan"]);
    assert_eq!(now["needed"], false, "{now}");
    assert_eq!(now["files"]["mmproj"]["found"], true);
    let (_, args) = pc.run(&["config", "get", "server.extra_args"]);
    let args = args["value"].as_str().unwrap();
    assert!(args.contains("\"--fit\", \"on\"") && args.contains("draft-mtp"), "{args}");
    assert!(!args.contains("-ngl") && !args.contains("\"-ot\""), "{args}");
    let (_, alias) = pc.run(&["config", "get", "server.alias"]);
    let (_, model) = pc.run(&["config", "get", "provider.model"]);
    assert_eq!((alias["value"].as_str(), model["value"].as_str()), (Some("big-model-30b"), Some("big-model-30b")));

    // A small model without reasoning levels: no draft layers, no levels, a smaller context.
    let tiny = pc.file("Downloads\\tiny-chat.gguf");
    let (ok, out) = pc.run(&["setup", "apply", "--server", &path_of(&exe), "--model", &path_of(&tiny), "--json"]);
    assert!(ok, "{out}");
    assert_eq!(out["draft_mtp"], false);
    assert_eq!(out["reasoning_levels"], serde_json::json!([]));
    assert_eq!(out["context_window"], 4096);
    assert_eq!(out["mmproj"], "");
    let (_, args) = pc.run(&["config", "get", "server.extra_args"]);
    assert!(!args["value"].as_str().unwrap().contains("spec-type"), "{args}");
    let (_, image) = pc.run(&["config", "get", "server.mmproj_path"]);
    assert_eq!(image["value"], "");
}

#[test]
fn apply_refuses_wrong_or_incomplete_files_and_writes_nothing() {
    let pc = Pc::new();
    pc.write_missing_config();
    pc.add_files();
    let exe = path_of(&pc.file("llama-b9999-bin-win-cuda-x64\\llama-server.exe"));
    let image = path_of(&pc.file("Models\\Big\\mmproj-Big-F16.gguf"));
    let tiny = path_of(&pc.file("Downloads\\tiny-chat.gguf"));
    let before = std::fs::read(pc.config()).unwrap();

    let refused = |args: &[&str], says: &str| {
        let mut all = vec!["setup", "apply"];
        all.extend_from_slice(args);
        all.push("--json");
        let (ok, out) = pc.run(&all);
        assert!(!ok, "{args:?} was accepted: {out}");
        assert_eq!(out["ok"], false);
        let message = out["message"].as_str().unwrap();
        assert!(message.contains(says), "{args:?}: {message}");
        assert_eq!(std::fs::read(pc.config()).unwrap(), before, "{args:?} changed the config");
    };
    refused(&["--server", &exe, "--model", &image], "not a model");
    refused(&["--server", &tiny, "--model", &tiny], "not a Windows program");
    refused(&["--server", &exe, "--model", &tiny, "--mmproj", &tiny], "not an image file");
    refused(&["--model", &tiny], "needs --server");
    std::fs::remove_file(pc.file("Models\\Big\\Big-Model-Q4_K_M-00003-of-00003.gguf")).unwrap();
    let part = path_of(&pc.file("Models\\Big\\Big-Model-Q4_K_M-00001-of-00003.gguf"));
    refused(&["--server", &exe, "--model", &part], "00003-of-00003");
}

#[test]
fn a_model_set_up_without_levels_gets_no_reasoning_effort_or_picker() {
    let pc = Pc::new();
    pc.add_files();
    let mock = MockLlm::start();
    ConfigToml::new(&mock.base_url()).write(pc.home.path());
    let exe = path_of(&pc.file("llama-b9999-bin-win-cuda-x64\\llama-server.exe"));
    let tiny = path_of(&pc.file("Downloads\\tiny-chat.gguf"));
    let (ok, out) = pc.run(&["setup", "apply", "--server", &exe, "--model", &tiny, "--json"]);
    assert!(ok, "{out}");

    let cwd = temp_dir("setup-cwd");
    let mut agent = Agent::spawn(pc.home.path());
    agent.initialize();
    let (sid, result) = agent.new_session(cwd.path());
    let categories: Vec<&str> =
        result["configOptions"].as_array().unwrap().iter().filter_map(|o| o["category"].as_str()).collect();
    assert!(!categories.contains(&"thought_level"), "a reasoning picker was offered: {result}");
    assert_eq!(option_by_category(&result["configOptions"], "model")["currentValue"], "tiny-chat");

    mock.push(say("hello"));
    agent.prompt(&sid, "hi");
    let request = mock.request(0);
    assert!(request.get("reasoning_effort").is_none(), "reasoning_effort was sent: {request}");
    assert_eq!(request["model"], "tiny-chat");
}
