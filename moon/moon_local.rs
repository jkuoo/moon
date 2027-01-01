//! Desktop-local bridge. Only bundled tools and catalog IDs can cross it.
use serde_json::{Value as Json, json};
use std::{cell::Cell, os::windows::process::CommandExt, process::Command, rc::Rc};
use zgx_script::{ScriptHost, Value};

fn run(args: &[&str]) -> Option<Json> {
    let path = std::env::current_exe()
        .ok()?
        .parent()?
        .join("beta")
        // The window crate is 0.0.0. Packages are keyed by the engine release.
        .join(crate::about::APP_VERSION)
        .join("tools")
        .join("llamactl.exe");
    let out = Command::new(path)
        .args(args)
        .creation_flags(0x08000000)
        .output()
        .ok()?;
    serde_json::from_slice(&out.stdout).ok()
}
fn request(id: String, wait: bool, n: u64) -> String {
    let mut result = if id.is_empty() {
        json!({"ok":true})
    } else {
        let mut args = vec!["profile", "load-id", &id, "--json"];
        if wait {
            args.push("--confirm");
        }
        run(&args).unwrap_or(
            json!({"ok":false,"message":"The model switch failed. Check Local model for details."}),
        )
    };
    result["id"] = json!(id);
    result["seq"] = json!(n);
    if let Some(catalog) = run(&["profile", "catalog", "--json"]) {
        result["catalog"] = catalog;
    }
    result.to_string()
}
pub fn install(host: &ScriptHost) {
    let result = host.shared("moon.local_result", Value::from(""));
    let busy = Rc::new(Cell::new(false));
    let seq = Rc::new(Cell::new(0u64));
    host.action("moon.locals", move |arg| {
        if crate::plugins::preview::current().is_some() || busy.get() {
            return;
        }
        let id = crate::auth::text(&arg);
        let (wait, id) = id
            .strip_prefix("wait:")
            .map_or((false, id.as_str()), |s| (true, s));
        if !id.is_empty()
            && (id.len() != 19
                || !id.starts_with("lm-")
                || !id[3..].bytes().all(|b| b.is_ascii_hexdigit()))
        {
            return;
        }
        let id = id.to_owned();
        let busy = busy.clone();
        let seq = seq.clone();
        let n = seq.get() + 1;
        seq.set(n);
        let result = result.clone();
        if !id.is_empty() {
            busy.set(true);
        }
        crate::engine::get().spawn(async move {
            let answer = crate::about::on_tokio(async move {
                tokio::task::spawn_blocking(move || request(id, wait, n)).await
            })
            .await
            .and_then(|v| v.ok())
            .unwrap_or_else(|| {
                json!({"ok":false,"message":"Local models unavailable."}).to_string()
            });
            if seq.get() == n {
                busy.set(false);
                result.set(Value::from(answer.as_str()));
            }
        });
    });
}
