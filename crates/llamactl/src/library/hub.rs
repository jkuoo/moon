//! Only allow model data from huggingface.co, pinned to a commit and a SHA-256.
//! Remote file names never become absolute paths or executable downloads.
use super::*;

pub(super) fn safe_file(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 512
        && s.split('/').all(|part| {
            let base = part.split('.').next().unwrap_or_default().to_uppercase();
            !part.is_empty()
                && !part.starts_with('.')
                && !part.ends_with(['.', ' '])
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_ .+()".contains(&b))
                && !matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL")
                && !(base.len() == 4
                    && (base.starts_with("COM") || base.starts_with("LPT"))
                    && base.as_bytes()[3].is_ascii_digit())
        })
}
fn repo_id(input: &str) -> Result<&str> {
    let s = input.trim().trim_end_matches('/');
    let clean = s.strip_prefix("https://huggingface.co/").unwrap_or(s);
    let id = clean.strip_suffix("/tree/main").unwrap_or(clean);
    ensure!(
        id.split('/').count() == 2 && safe_file(id) && !id.contains([' ', '+', '(', ')']),
        "Enter a public huggingface.co/owner/model URL or owner/model."
    );
    Ok(id)
}
fn url(repo: &str, revision: &str, path: &str) -> String {
    format!("https://huggingface.co/{repo}/resolve/{revision}/{path}")
}

#[derive(Clone)]
struct Blob {
    size: u64,
    sha: String,
}
struct Hub {
    repo: String,
    revision: String,
    files: BTreeMap<String, Blob>,
}

fn parse(repo: &str, doc: &Value) -> Result<Hub> {
    let revision = doc["sha"].as_str().context("No pinned model revision")?;
    ensure!(
        revision.len() == 40 && revision.bytes().all(|b| b.is_ascii_hexdigit()),
        "Invalid model revision."
    );
    let mut files = BTreeMap::new();
    for entry in doc["siblings"].as_array().context("No model files reported")? {
        let name = entry["rfilename"].as_str().unwrap_or("");
        let size = entry["size"].as_u64().unwrap_or(0);
        let sha = entry["lfs"]["sha256"].as_str().unwrap_or_default();
        if safe_file(name) && size > 0 && size <= (2u64 << 40) && is_sha(sha) {
            files.insert(
                name.to_owned(),
                Blob {
                    size,
                    sha: sha.to_owned(),
                },
            );
        }
    }
    Ok(Hub {
        repo: repo.to_owned(),
        revision: revision.to_owned(),
        files,
    })
}
fn resolve(input: &str, pinned: Option<&str>) -> Result<Hub> {
    let repo = repo_id(input)?;
    let client = client()?;
    let mut api = format!("https://huggingface.co/api/models/{repo}");
    if let Some(sha) = pinned {
        ensure!(
            sha.len() == 40 && sha.bytes().all(|b| b.is_ascii_hexdigit()),
            "Invalid saved revision."
        );
        api.push_str(&format!("/revision/{sha}"));
    }
    let response = client
        .get(format!("{api}?blobs=true"))
        .timeout(Duration::from_secs(30))
        .send()?
        .error_for_status()
        .context("Check the repository name and that the model is publicly accessible.")?;
    let doc: Value = serde_json::from_reader(response.take(16 * 1024 * 1024))?;
    let mut hub = parse(repo, &doc)?;
    if let Some(id) = pinned {
        ensure!(
            id == hub.revision,
            "The repository returned a different revision."
        )
    }
    // Strata publishes ordinary (non-LFS) tokenizer data alongside its native
    // model. Verify those small blobs against the same pinned tokenizer checksums.
    if repo.eq_ignore_ascii_case("strata-engine/Qwen4-35B-A3B-Strata") {
        let mut sums = String::new();
        client
            .get(url(repo, &hub.revision, "tokenizer/SHA256SUMS.txt"))
            .send()?
            .error_for_status()?
            .take(64 * 1024)
            .read_to_string(&mut sums)?;
        for line in sums.lines() {
            let mut fields = line.split_whitespace();
            let sha = fields.next().unwrap_or("");
            let name = fields.next().unwrap_or("");
            if !is_sha(sha)
                || !matches!(
                    name,
                    "tokenizer.json"
                        | "tokenizer_config.json"
                        | "chat_template.jinja"
                        | "generation_config.json"
                        | "tiktoken.model"
                )
            {
                continue;
            }
            let path = format!("tokenizer/{name}");
            if let Some(entry) = doc["siblings"]
                .as_array()
                .unwrap()
                .iter()
                .find(|v| v["rfilename"] == path)
            {
                let size = entry["size"].as_u64().unwrap_or(0);
                ensure!(size > 0 && size < 64 * 1024 * 1024, "Invalid tokenizer file.");
                hub.files.insert(
                    path,
                    Blob {
                        size,
                        sha: sha.into(),
                    },
                );
            }
        }
    }
    Ok(hub)
}
fn leaf(name: &str) -> &str {
    name.rsplit('/').next().unwrap_or(name)
}
fn files_for(h: &Hub, file: &str) -> Result<Vec<String>> {
    ensure!(
        model_name(leaf(file)) && h.files.contains_key(file),
        "Select a listed model or its first shard."
    );
    let mut files = Vec::new();
    if let Some((prefix, _, n)) = setup::split_part(leaf(file)) {
        let folder = &file[..file.len() - leaf(file).len()];
        for part in 1..=n {
            let name = format!("{folder}{}", setup::part_name(&prefix, part, n));
            ensure!(
                h.files.contains_key(&name),
                "Missing verified shard {part} of {n}."
            );
            files.push(name);
        }
    } else {
        files.push(file.to_owned())
    }
    Ok(files)
}
fn companions(h: &Hub, file: &str) -> Vec<String> {
    let folder = &file[..file.len() - leaf(file).len()];
    h.files
        .keys()
        .filter(|s| {
            let l = s.to_lowercase();
            (s.starts_with(folder) || !s.contains('/'))
                && sidecar(leaf(s))
                && (l.ends_with(".gguf") || l.ends_with(".strata") || l.ends_with(".safetensors"))
        })
        .cloned()
        .collect()
}
fn required(h: &Hub, file: &str, selected: &[String]) -> Result<Vec<String>> {
    let mut add = Vec::new();
    let low = file.to_lowercase();
    let options = companions(h, file);
    ensure!(
        selected.iter().all(|s| options.contains(s)),
        "Choose a listed companion file."
    );
    if low.contains("qwen4") && low.ends_with(".strata") {
        if !selected.iter().any(|s| s.to_lowercase().contains("ple")) {
            add.push(
                options
                    .iter()
                    .find(|s| s.to_lowercase().contains("ple-q4"))
                    .context("This Qwen4 pack needs a PLE table.")?
                    .clone(),
            );
        }
        for name in [
            "tokenizer.json",
            "tokenizer_config.json",
            "generation_config.json",
            "chat_template.jinja",
            "tiktoken.model",
        ] {
            let path = format!("tokenizer/{name}");
            ensure!(
                h.files.contains_key(&path),
                "The native Qwen4 pack needs verified tokenizer files."
            );
            add.push(path);
        }
    }
    if low.contains("deepseek-v4.1") && !selected.iter().any(|s| s.to_lowercase().contains("engram")) {
        add.push(
            options
                .iter()
                .find(|s| s.to_lowercase().contains("engram"))
                .context("This DeepSeek release also needs an Engram table.")?
                .clone(),
        );
    }
    Ok(add)
}
pub(super) fn search(input: &str) -> Result<Value> {
    let h = resolve(input, None)?;
    let mut variants = Vec::new();
    for file in h.files.keys().filter(|p| model_name(leaf(p))) {
        let Ok(parts) = files_for(&h, file) else { continue };
        let Ok(needed) = required(&h, file, &[]) else {
            continue;
        };
        let bytes = parts.iter().chain(&needed).map(|p| h.files[p].size).sum::<u64>();
        let extra: Vec<_> = companions(&h, file)
            .into_iter()
            .filter(|p| !needed.contains(p))
            .collect();
        variants.push(
            json!({"name":leaf(file),"file":file,"quant":quant(file),"parts":parts.len(),"companions":extra,
            "required":needed,"size_bytes":bytes,"ram_bytes":bytes,"vram_bytes":bytes}),
        );
    }
    ensure!(
        !variants.is_empty(),
        "No complete GGUF or Strata weights with verifiable checksums and required companions in this repo."
    );
    Ok(json!({"repo":h.repo,"revision":h.revision,"variants":variants}))
}
pub(super) fn download(args: &[String]) -> Result<String> {
    let repo = argument(args, 1)?;
    let file = argument(args, 2)?;
    let selected = &args[3..];
    let snapshot = read_json(&dir().join("job.json"))?;
    let h = resolve(repo, snapshot["revision"].as_str())?;
    write_json("job.json", &json!({"args":args,"revision":h.revision}))?;
    let mut paths = files_for(&h, file)?;
    paths.extend(required(&h, file, selected)?);
    paths.extend_from_slice(selected);
    let mut keys = BTreeSet::new();
    ensure!(
        paths.iter().all(|p| keys.insert(p.to_lowercase())),
        "A file was selected twice."
    );
    let id = format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&(&h.repo, &h.revision, &paths))?)
    );
    let dest = rh_core::home_dir().join("models").join(&id);
    ensure!(!dest.exists(), "This model is already on disk.");
    let stage = dir().join("pending").join(&id);
    let mut meter = Meter::new(paths.iter().map(|p| h.files[p].size).sum());
    for path in &paths {
        let b = &h.files[path];
        fetch(
            &url(&h.repo, &h.revision, path),
            &stage.join(path),
            b.size,
            &b.sha,
            &mut meter,
        )?;
    }
    inspect(&stage.join(file), &Index::default())?;
    let receipt = json!({"id":id,"repo":h.repo,"revision":h.revision,"file":file,"files":paths});
    rh_core::write_atomic(&stage.join(".moon-model.json"), &serde_json::to_vec(&receipt)?)?;
    fs::create_dir_all(dest.parent().unwrap())?;
    fs::rename(&stage, &dest)?;
    Ok(format!("Downloaded and verified {}.", leaf(file)))
}

pub(super) fn remove(folder: &Path) -> Result<()> {
    // Delete only individually listed downloads. Never recursively remove
    // arbitrary directories, user additions, or symlinks resolving outside.
    let receipt = folder.join(".moon-model.json");
    let data = read_json(&receipt)?;
    let mut paths = Vec::new();
    for file in data["files"].as_array().context("Missing file list")? {
        let name = file
            .as_str()
            .filter(|s| safe_file(s))
            .context("Invalid managed path")?;
        let target = folder.join(name);
        if target.exists() {
            ensure!(
                target.is_file() && normal(&target).starts_with(folder),
                "Unexpected linked file."
            );
            paths.push(target);
        }
    }
    ensure!(!paths.is_empty(), "No managed model files found.");
    for file in paths.into_iter().rev() {
        fs::remove_file(&file)?;
        if let Some(parent) = file.parent().filter(|p| *p != folder) {
            let _ = fs::remove_dir(parent);
        }
    }
    fs::remove_file(receipt)?;
    let _ = fs::remove_dir(folder);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn repo_and_path_constraints() {
        assert_eq!(
            repo_id("https://huggingface.co/Org/Qwen4-GGUF/tree/main").unwrap(),
            "Org/Qwen4-GGUF"
        );
        for name in [
            "https://other.com/a/b",
            "/a/b",
            "a/../b",
            "a?b/c",
            "x/C:",
            "./file",
            "owner/model/tree/dev",
        ] {
            assert!(repo_id(name).is_err(), "{name}");
        }
        for name in [
            r"..\model.gguf",
            "../model.gguf",
            "C:/model.gguf",
            "NUL.gguf",
            "a/COM3.gguf",
            "x./file",
            "folder//model",
        ] {
            assert!(!safe_file(name), "{name}");
        }
    }
    #[test]
    fn split_download_requires_every_verified_shard_and_engram() {
        let file = "DeepSeek-V4.1-IQ1_M-00001-of-00002.gguf";
        let entry = |name: &str| json!({"rfilename":name,"size":123,"lfs":{"sha256":"b".repeat(64)}});
        let mut data =
            json!({"sha":"a".repeat(40),"siblings":[entry(file),{"rfilename":"missing.gguf","size":2}]});
        let h = parse("owner/repo", &data).unwrap();
        assert_eq!(h.files.len(), 1);
        assert!(files_for(&h, file).is_err());
        data["siblings"]
            .as_array_mut()
            .unwrap()
            .push(entry("DeepSeek-V4.1-IQ1_M-00002-of-00002.gguf"));
        let h = parse("owner/repo", &data).unwrap();
        assert_eq!(files_for(&h, file).unwrap().len(), 2);
        assert!(required(&h, file, &[]).is_err());
        data["siblings"]
            .as_array_mut()
            .unwrap()
            .push(entry("DeepSeek-V4.1-Engram.gguf"));
        let h = parse("owner/repo", &data).unwrap();
        assert_eq!(required(&h, file, &[]).unwrap(), ["DeepSeek-V4.1-Engram.gguf"]);
        assert!(required(&h, file, &["not-listed.exe".to_owned()]).is_err());
    }
}
