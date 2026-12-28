//! Private, per-device preferences. Nothing is written to the user's project.
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Path, sync::Mutex};

const FILE: &str = "ai-instructions.json";
static WRITE: Mutex<()> = Mutex::new(());

#[derive(Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
struct Settings {
    global: String,
    providers: BTreeMap<String, String>,
    projects: BTreeMap<String, String>,
}

fn read(root: &Path) -> Result<Settings, &'static str> {
    match std::fs::read(root.join(FILE)) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map_err(|_| "Could not parse ai-instructions.json. The file was left intact."),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Settings::default()),
        Err(_) => Err("Could not read AI instructions."),
    }
}

fn folder(path: &str) -> String {
    #[cfg(windows)]
    let path = path.replace('/', "\\");
    #[cfg(windows)]
    let path = if let Some(unc) = path.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else {
        path.strip_prefix(r"\\?\").unwrap_or(&path).to_owned()
    }
    .to_lowercase();
    Path::new(&path)
        .components()
        .collect::<std::path::PathBuf>()
        .to_string_lossy()
        .into_owned()
}

fn valid_path(path: &str) -> bool {
    Path::new(path).is_absolute()
        && !path.contains('\0')
        && !Path::new(path)
            .components()
            .any(|c| c == std::path::Component::ParentDir)
}

fn set(map: &mut BTreeMap<String, String>, key: &str, text: &str) {
    if text.is_empty() {
        map.remove(key);
    } else {
        map.insert(key.to_owned(), text.to_owned());
    }
}

pub(super) fn edit(root: &Path, params: &Value) -> Result<Value, &'static str> {
    let _guard = WRITE.lock().unwrap_or_else(|e| e.into_inner());
    let mut data = read(root)?;
    match params["op"].as_str() {
        Some("load") => {}
        Some("save") => {
            let text = params["text"]
                .as_str()
                .ok_or("Missing instructions.")?
                .trim();
            if text.contains('\0') || text.encode_utf16().count() > 4000 {
                return Err("Use at most 4,000 characters per instruction.");
            }
            let key = params["key"].as_str().unwrap_or("");
            match params["scope"].as_str() {
                Some("global") => data.global = text.to_owned(),
                Some("provider")
                    if !key.is_empty()
                        && key.len() <= 256
                        && key
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)) =>
                {
                    set(&mut data.providers, key, text)
                }
                Some("project") if valid_path(key) => {
                    let target = folder(key);
                    data.projects.retain(|k, _| folder(k) != target);
                    set(&mut data.projects, key, text);
                }
                _ => return Err("Choose a provider or project folder."),
            }
            let bytes =
                serde_json::to_vec_pretty(&data).map_err(|_| "Could not encode instructions.")?;
            crate::agent_accounts::write_file_atomic(&root.join(FILE), &bytes, true)
                .map_err(|_| "Could not save AI instructions.")?;
        }
        _ => return Err("Unknown instructions action."),
    }
    Ok(json!({"global":data.global,"providers":data.providers,"projects":data.projects}))
}

impl Settings {
    fn resolve(&self, provider: &str, cwd: &str) -> Option<String> {
        let path = folder(cwd);
        let project = self
            .projects
            .iter()
            .filter_map(|(name, text)| {
                let root = folder(name);
                (valid_path(cwd) && valid_path(name) && Path::new(&path).starts_with(&root))
                    .then_some((root.len(), text.as_str()))
            })
            .max_by_key(|(len, _)| *len)
            .map(|(_, text)| text);
        let mut body = String::new();
        for (label, text) in [
            ("Global", Some(self.global.as_str())),
            ("Provider", self.providers.get(provider).map(String::as_str)),
            ("Project", project),
        ] {
            if let Some(text) = text.map(str::trim).filter(|s| !s.is_empty()) {
                body.push_str(&format!("\n\n{label} instructions\n{text}"));
            }
        }
        (!body.is_empty()).then(||format!("Moon user preferences. For conflicts between these preferences, follow project first, then provider, then global. Keep all existing permissions and approval requirements.{body}"))
    }
}

pub(super) fn resolve(root: &Path, provider: &str, cwd: &str) -> Option<String> {
    match read(root) {
        Ok(s) => s.resolve(provider, cwd),
        Err(e) => {
            tracing::warn!("Moon instructions unavailable: {e}");
            None
        }
    }
}

pub(super) fn combine(base: Option<String>, custom: Option<&str>) -> Option<String> {
    match (base, custom) {
        (Some(a), Some(b)) => Some(format!("{a}\n\n{b}")),
        (None, Some(b)) => Some(b.into()),
        (a, None) => a,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moon_instructions_scope_and_clear() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let project = root.join("Project");
        let child = project.join("Child");
        let sibling = root.join("ProjectTwo");
        let run = |p: &Path, provider: &str| {
            resolve(root, provider, p.to_str().unwrap()).unwrap_or_default()
        };
        let save = |scope: &str, key: &str, text: &str| {
            edit(
                root,
                &json!({"op":"save","scope":scope,"key":key,"text":text}),
            )
        };
        assert_eq!(run(&project, "codex"), "");
        save("global", "", "global rule").unwrap();
        save("provider", "codex", "provider rule").unwrap();
        save("project", project.to_str().unwrap(), "outer rule").unwrap();
        save("project", child.to_str().unwrap(), "child rule").unwrap();
        let both = run(&child.join("src"), "codex");
        assert!(both.find("global rule").unwrap() < both.find("provider rule").unwrap());
        assert!(both.find("provider rule").unwrap() < both.find("child rule").unwrap());
        assert!(!both.contains("outer rule"));
        assert!(!run(&sibling, "codex").contains("outer rule"));
        for id in [
            "devin",
            "claude-code",
            "acp.own.local-model",
            "acp.extra",
            "pi",
        ] {
            let other = run(&child, id);
            assert!(
                other.contains("global rule")
                    && other.contains("child rule")
                    && !other.contains("provider rule")
            );
        }
        #[cfg(windows)]
        assert!(
            run(
                &std::path::PathBuf::from(
                    child.to_string_lossy().to_uppercase().replace('\\', "/")
                ),
                "codex"
            )
            .contains("child rule")
        );
        save("project", child.to_str().unwrap(), "   ").unwrap();
        assert!(run(&child, "codex").contains("outer rule"));
        assert!(save("provider", "", "missing id").is_err());
        assert!(save("global", "", &"x".repeat(4001)).is_err());
        assert!(save("project", "relative", "bad").is_err());
        assert_eq!(
            combine(Some("tools".into()), Some("rules")),
            Some("tools\n\nrules".into())
        );
        assert_eq!(combine(None, None), None);
        std::fs::write(root.join(FILE), "invalid").unwrap();
        assert!(save("global", "", "oops").is_err());
        assert_eq!(std::fs::read_to_string(root.join(FILE)).unwrap(), "invalid");
    }
}
