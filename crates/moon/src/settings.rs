use crate::{Context, Engine, Result, V, bail, clean, json, word};
use std::{env, fs, path::PathBuf};

fn preferences(name: &str) -> Option<V> {
    let dir = PathBuf::from(env::var_os("APPDATA")?).join("moon/script-state/app.luau");
    let suffix = format!("%3A%3A{name}.json");
    let file = fs::read_dir(dir)
        .ok()?
        .flatten()
        .find(|f| f.file_name().to_string_lossy().ends_with(&suffix))?;
    serde_json::from_slice(&fs::read(file.path()).ok()?).ok()
}

pub fn available(e: &mut Engine) -> Result<Vec<V>> {
    let mut providers = e.list("ListHarnesses", json!({"includeRegistry":true}))?;
    let mock =
        env::var_os("ZERON_DATA_DIR").is_some() && env::var("ZERON_ZGX_MOCK").as_deref() == Ok("1");
    providers.retain(|p| p["enabled"] == true || (mock && p["id"] == "mock"));
    Ok(providers)
}

pub fn providers(e: &mut Engine) -> Result<()> {
    let all = e.list("ListHarnesses", json!({"includeRegistry":true}))?;
    let accounts = e.call("ListAgentAccounts", json!({}))?;
    for p in all {
        let active = accounts["accounts"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|a| a["active"] == true && a["harness"] == p["id"]);
        if p["enabled"] != true && !active {
            continue;
        }
        let state = if p["enabled"] != true {
            "disabled"
        } else if active {
            "active login"
        } else if p["installed"] == false {
            "unavailable"
        } else {
            "enabled"
        };
        println!("{:<24} {}", clean(word(&p, "id")), state);
    }
    Ok(())
}

pub fn models(e: &mut Engine, p: &str) -> Result<Vec<String>> {
    let rows = model_ids(e, p)?;
    for (i, label) in rows.iter().enumerate() {
        println!("  {:>2}  {}", i + 1, clean(label))
    }
    Ok(rows)
}
pub fn model_ids(e: &mut Engine, provider: &str) -> Result<Vec<String>> {
    let mut rows = Vec::new();
    for p in available(e)? {
        let name = word(&p, "id");
        if !provider.is_empty() && name != provider {
            continue;
        }
        match e.list("ListModels", json!({"harness":name,"force":false})) {
            Ok(list) => {
                for m in list {
                    let model = word(&m, "id");
                    if !model.is_empty() {
                        rows.push(format!("{name}/{model}"))
                    }
                }
            }
            // The bundled local provider is registered even without a model.
            // Preserve diagnostics when it is requested explicitly.
            Err(_) if provider.is_empty() && name == "acp.own.local-model" => {}
            Err(err) => eprintln!("{}  {err}", clean(name)),
        }
    }
    if rows.is_empty() {
        bail!("No models found. Check Settings → Providers in Moon.")
    }
    Ok(rows)
}

fn defaults(d: &V) -> V {
    let (provider, model) = word(d, "model").split_once('/').unwrap_or(("", ""));
    let access = match word(d, "access") {
        "edits" | "auto-accept-edits" => "auto-accept-edits",
        "auto" => "auto",
        "full" | "full-access" => "full-access",
        _ => "supervised",
    };
    let mut options = json!({});
    if let Some(map) = d["options"].as_object() {
        for (k, v) in map {
            if v.is_string() {
                options[k] = v.clone()
            }
        }
    }
    json!({"harness":provider,"model":if model.is_empty(){None}else{Some(model)},
        "reasoning":d["effort"].as_str().filter(|s|!s.is_empty()),"modelOptions":options,
        "sandbox":"workspace-write","access":access,"plan":d["plan"]==true})
}

pub fn new(e: &mut Engine) -> Result<V> {
    let pref = preferences("chat_new_defaults").unwrap_or(V::Null);
    let mut result = defaults(&pref);
    let providers = available(e)?;
    if result["harness"] == "" && providers.len() == 1 {
        result["harness"] = providers[0]["id"].clone()
    }
    if pref["fast"] == true && result["harness"] != "" {
        let models = e.list(
            "ListModels",
            json!({"harness":result["harness"],"force":false}),
        )?;
        if let Some(m) = models.iter().find(|m| m["id"] == result["model"]) {
            for opt in m["options"].as_array().into_iter().flatten() {
                let key = word(opt, "id");
                let target = match key {
                    "fastMode" | "fast_mode" => "on",
                    "fast" => "true",
                    _ => "fast",
                };
                if opt["choices"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|c| c["id"] == target)
                {
                    result["modelOptions"][key] = json!(target);
                    break;
                }
            }
        }
    }
    Ok(result)
}

pub fn select(e: &mut Engine, config: &mut V, spec: &str) -> Result<()> {
    let (provider, model) = spec
        .split_once('/')
        .context("Choose provider/model from /models")?;
    if !available(e)?.iter().any(|p| p["id"] == provider) {
        bail!("Enable this provider in Moon first.")
    }
    let catalog = e.list("ListModels", json!({"harness":provider,"force":false}))?;
    if !catalog.iter().any(|m| m["id"] == model) {
        bail!("Unknown model. Run /models to see the available choices.")
    }
    if config["harness"] != provider || config["model"] != model {
        config["harness"] = json!(provider);
        config["model"] = json!(model);
        config["reasoning"] = V::Null;
        config["modelOptions"] = json!({});
    }
    Ok(())
}

pub fn label(c: &V) -> String {
    let provider = word(c, "harness");
    if provider.is_empty() {
        return "choose a model with /model".into();
    }
    clean(&format!(
        "{provider}/{}  ·  {}{}",
        c["model"].as_str().unwrap_or("default"),
        c["access"].as_str().unwrap_or("full-access"),
        if c["plan"] == true { "  ·  plan" } else { "" }
    ))
}

pub fn option(e: &mut Engine, c: &mut V, arg: &str) -> Result<bool> {
    let provider = word(c, "harness");
    let model = word(c, "model");
    let models = e.list("ListModels", json!({"harness":provider,"force":false}))?;
    let m = models
        .iter()
        .find(|m| m["id"] == model)
        .context("Select a model first")?;
    let mut valid = std::collections::BTreeMap::<String, Vec<String>>::new();
    for opt in m["options"].as_array().into_iter().flatten() {
        let key = word(opt, "id");
        let choices = opt["choices"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|c| c["id"].as_str().map(str::to_owned))
            .collect::<Vec<_>>();
        if !key.is_empty() && !choices.is_empty() {
            valid.insert(key.to_owned(), choices);
        }
    }
    // Match the desktop's fallback choices for older cached catalogs.
    if provider == "claude-code" && model.starts_with("claude-") {
        if matches!(model, "claude-opus-4-7" | "claude-opus-4-8") {
            valid
                .entry("contextWindow".into())
                .or_insert_with(|| vec!["1m".into(), "200k".into()]);
        }
        valid
            .entry("moonCompact".into())
            .or_insert_with(|| ["auto", "60", "75", "85", "90"].map(str::to_owned).to_vec());
    }
    if arg.is_empty() {
        if valid.is_empty() {
            println!("No extra choices for this model.")
        }
        for (key, options) in valid {
            println!(
                "  /option {}   {}",
                clean(&key),
                clean(&options.join(" | "))
            )
        }
        return Ok(false);
    }
    let (name, value) = crate::split(arg);
    if !valid
        .get(name)
        .is_some_and(|choices| choices.iter().any(|choice| choice == value))
    {
        bail!("Unknown model option. Use /option to list the choices.")
    }
    c["modelOptions"][name] = json!(value);
    Ok(true)
}

pub fn print(c: &V, cwd: Option<&str>) {
    println!("{}", label(c));
    println!(
        "Reasoning   {}",
        clean(c["reasoning"].as_str().unwrap_or("default"))
    );
    println!("Options     {}", clean(&c["modelOptions"].to_string()));
    let queue = preferences("moon_queue_key")
        .or_else(|| preferences("settings_send_with"))
        .unwrap_or_else(|| json!("enter"));
    let now = preferences("moon_now_key").unwrap_or_else(|| {
        json!(if queue == "enter" {
            "mod_enter"
        } else {
            "alt_enter"
        })
    });
    println!(
        "IDE keys    Queue {}  ·  Send now {}",
        clean(queue.as_str().unwrap_or("")),
        clean(now.as_str().unwrap_or(""))
    );
    println!(
        "Activity    {}",
        if preferences("moon_separate_working_chats") == Some(json!(true)) {
            "separate working chats"
        } else {
            "include working chats"
        }
    );
    println!(
        "New chats   {}",
        label(&defaults(
            &preferences("chat_new_defaults").unwrap_or(V::Null)
        ))
    );
    println!(
        "Workspace   {}",
        clean(cwd.unwrap_or(&env::current_dir().unwrap_or_default().display().to_string()))
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn desktop_preferences() {
        let c = defaults(
            &json!({"model":"codex/org/example","effort":"high","plan":true,"options":{"compact":"75"},"access":"edits"}),
        );
        assert_eq!(c["model"], "org/example");
        assert_eq!(c["reasoning"], "high");
        assert_eq!(c["modelOptions"]["compact"], "75");
        assert_eq!(c["access"], "auto-accept-edits");
        assert_eq!(defaults(&V::Null)["access"], "supervised");
    }
}
