use super::{AgentAccounts, AgentAuthKind, HarnessId, Slot, str_field, write_file_atomic};
use serde_json::{Value, json};
use std::time::Duration;

fn pro(slot: &Slot) -> bool {
    slot.profile.auth_kind == AgentAuthKind::Oauth
        && slot.credentials.get("claudeAiOauth").is_some()
        && slot
            .credentials
            .pointer("/claudeAiOauth/subscriptionType")
            .and_then(Value::as_str)
            .or(slot.profile.plan.as_deref())
            .is_some_and(|p| p.eq_ignore_ascii_case("pro"))
}

fn model_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 160
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.:/[]@".contains(&b))
}

impl AgentAccounts {
    fn fallback_path(&self, key: &Slot) -> Option<std::path::PathBuf> {
        if key.profile.auth_kind != AgentAuthKind::ApiKey
            || key.id.len() != 16
            || !key.id.bytes().all(|c| c.is_ascii_hexdigit())
        {
            return None;
        }
        Some(
            self.inner
                .config
                .private_root()
                .ok()?
                .join(format!("fallback-{}.txt", key.id)),
        )
    }

    pub(super) fn claude_pro_target(&self, key: &Slot) -> Option<String> {
        let target = std::fs::read_to_string(self.fallback_path(key)?).ok()?;
        self.read_slots(HarnessId::ClaudeCode)
            .into_iter()
            .find(|s| s.id == target && pro(s))
            .map(|s| s.id)
    }

    pub(crate) async fn claude_check(&self, params: Value) -> Result<Value, String> {
        let slots = self.read_slots(HarnessId::ClaudeCode);
        let key = slots
            .iter()
            .find(|s| s.profile.auth_kind == AgentAuthKind::ApiKey && params["account"] == s.id)
            .ok_or("Choose a saved Claude API key.")?;
        let op = params["op"].as_str().unwrap_or("");
        if op == "save" || op == "settings" {
            if op == "save" {
                let target = params["target"].as_str().ok_or("Choose a Pro account.")?;
                if !target.is_empty() && !slots.iter().any(|s| s.id == target && pro(s)) {
                    return Err("Choose a connected Claude Pro account.".into());
                }
                let path = self.fallback_path(key).ok_or("Invalid key selection.")?;
                write_file_atomic(&path, target.as_bytes(), true)
                    .map_err(|_| "Could not save fallback.")?;
            }
            let accounts = slots
                .iter()
                .filter(|s| pro(s))
                .map(|s| {
                    json!({"id":s.id, "label":s.profile.display_name.as_deref()
                    .filter(|s| !s.is_empty()).unwrap_or(&s.profile.email)})
                })
                .collect::<Vec<_>>();
            return Ok(
                json!({"accounts":accounts,"target":self.claude_pro_target(key).unwrap_or_default()}),
            );
        }
        let model = params["model"].as_str().unwrap_or("").trim();
        if op != "models" && !(op == "test" && model_id(model)) {
            return Err("Choose a model ID.".into());
        }
        let base = crate::cloud_client::claude_base_url(true, key.credentials["baseUrl"].as_str())
            .map_err(|_| "Invalid saved API URL.")?
            .unwrap_or_else(|| "https://api.anthropic.com".into());
        let key = str_field(&key.credentials, "key").ok_or("Missing API key.")?;
        probe(&base, &key, (op == "test").then_some(model)).await
    }
}

// Never follow a redirect with x-api-key. Only return model IDs and status,
// never a raw response, arbitrary provider diagnostics or request headers.
async fn probe(base: &str, key: &str, model: Option<&str>) -> Result<Value, String> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(25))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| "Cannot start check.")?;
    let req = match model {
        None => client.get(format!("{base}/v1/models")),
        Some(id) => client.post(format!("{base}/v1/messages")).json(&json!({
            "model":id,"max_tokens":8,"stream":true,
            "messages":[{"role":"user","content":"Reply with OK only."}]
        })),
    };
    let mut response = req
        .header("x-api-key", key)
        .header("anthropic-version", "2023-06-01")
        .send()
        .await
        .map_err(|e| {
            if e.is_timeout() {
                "Request timed out."
            } else {
                "Could not reach this API."
            }
        })?;
    let status = response.status();
    if !status.is_success() {
        let detail = match status.as_u16() {
            401 | 403 => "Access denied. Check the key and model access.",
            429 => "API rate limit or quota reached.",
            500..=599 => "Gateway or upstream server error.",
            300..=399 => "Redirect blocked. Check the base URL.",
            _ => "Request rejected. Check the endpoint and model ID.",
        };
        return Ok(json!({"message":format!("HTTP {} · {detail}",status.as_u16())}));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| "Incomplete response.")? {
        if bytes.len() + chunk.len() > 524288 {
            return Err("Response too large.".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    let body: Value = serde_json::from_slice(&bytes).unwrap_or_default();
    if model.is_none() {
        let ids = body["data"]
            .as_array()
            .ok_or("No model list. Enter an ID.")?
            .iter()
            .filter_map(|m| m["id"].as_str())
            .filter(|id| model_id(id) && !id.contains(key))
            .take(500)
            .collect::<std::collections::BTreeSet<_>>();
        return Ok(json!({"models":ids}));
    }
    let mut text = false;
    let mut stopped = false;
    for line in bytes.split(|b| *b == b'\n') {
        if let Some(data) = line.strip_prefix(b"data:")
            && let Ok(event) = serde_json::from_slice::<Value>(data)
        {
            match event["type"].as_str() {
                Some("content_block_delta") => {
                    text |= event["delta"]["text"]
                        .as_str()
                        .is_some_and(|s| !s.trim().is_empty())
                }
                Some("message_stop") => stopped = true,
                Some("error") => return Err("The API returned a stream error.".into()),
                _ => {}
            }
        }
    }
    if !(text && stopped) {
        return Err("No complete streaming reply from this model.".into());
    }
    Ok(json!({"message":format!("HTTP {} · Model replied successfully.",status.as_u16())}))
}
