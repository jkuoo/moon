//! A local image turn has no LLM, tool loop or prompt rewriting. Publish the
//! saved file through the same chat-scoped show_image tool as other providers.
use super::{LlmError, Turn, chunk};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::Command,
};

pub fn context(params: &Value) -> Vec<(String, String)> {
    params["mcpServers"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|s| s["name"] == "zeron" || s["name"] == "moon")
        .and_then(|s| s["env"].as_array())
        .into_iter()
        .flatten()
        .filter_map(|pair| {
            let key = pair["name"].as_str()?;
            matches!(
                key,
                "ZERON_CHAT_ID"
                    | "ZERON_DEVICE_ID"
                    | "ZERON_MCP_TOKEN"
                    | "ZERON_MCP_URL"
                    | "ZERON_IPC_TOKEN_FILE"
                    | "ZERON_IPC_PORT"
            )
            .then_some((key.to_owned(), pair["value"].as_str()?.to_owned()))
        })
        .collect()
}

async fn publish(env: Vec<(String, String)>, path: &Path) -> Result<()> {
    ensure!(
        env.iter().any(|(k, _)| k == "ZERON_CHAT_ID"),
        "Missing chat context"
    );
    let proxy = env.iter().any(|(k, _)| k == "ZERON_MCP_TOKEN");
    // Use the packaged engine, never a command supplied by a remote client.
    let exe = std::env::current_exe()?
        .parent()
        .and_then(Path::parent)
        .context("Missing package")?
        .join("engine/zeron.exe");
    let mut cmd = Command::new(exe);
    #[cfg(windows)]
    cmd.creation_flags(0x08000000);
    let mut proc = cmd
        .arg(if proxy { "mcp-proxy" } else { "mcp" })
        .envs(env)
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut input = proc.stdin.take().unwrap();
    let mut lines = BufReader::new(proc.stdout.take().unwrap()).lines();
    for req in [
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"Moon","version":"1"}}}),
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"show_image","arguments":{"path":path}}}),
    ] {
        input.write_all(format!("{req}\n").as_bytes()).await?;
        if req["id"].is_null() {
            continue;
        }
        loop {
            let line = lines
                .next_line()
                .await?
                .context("Image publication ended early")?;
            let reply: Value = serde_json::from_str(&line)?;
            if reply["id"] == req["id"] {
                ensure!(
                    reply.get("result").is_some() && reply["result"]["isError"] != true,
                    "Image publication failed"
                );
                break;
            }
        }
    }
    Ok(())
}

async fn generate(turn: &Turn<'_>, prompt: &str) -> Result<PathBuf> {
    ensure!(
        !prompt.is_empty()
            && prompt.chars().count() <= 4000
            && !prompt.to_ascii_lowercase().contains("<lora:"),
        "Enter a plain description of 1–4,000 characters."
    );
    let cfg = turn.cfg.clone();
    tokio::task::spawn_blocking(move || rh_core::image::prepare(&cfg)).await??;
    ensure!(!turn.token.is_cancelled(), "Cancelled");
    let mut cmd = Command::from(rh_core::image::python()?);
    let mut child = cmd
        .args(["-c", include_str!("image_worker.py")])
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut input = child.stdin.take().unwrap();
    input
        .write_all(format!("{}\n", json!(prompt)).as_bytes())
        .await?;
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut steps = 0;
    loop {
        let line = tokio::select! {
            _=turn.token.cancelled()=>{
                drop(input);
                let _=tokio::time::timeout(Duration::from_secs(9),child.wait()).await;
                anyhow::bail!("Cancelled")
            },
            data=lines.next_line()=>data?.context("Image worker exited. Check Moon-Image/worker.log.")?
        };
        let event: Value = serde_json::from_str(&line)?;
        if let Some(error) = event["error"].as_str() {
            anyhow::bail!("{error}")
        }
        if let Some(path) = event["path"].as_str() {
            let file = PathBuf::from(path).canonicalize()?;
            let folder = PathBuf::from(std::env::var_os("USERPROFILE").context("No home folder")?)
                .join("Pictures/Moon")
                .canonicalize()?;
            ensure!(
                file.parent() == Some(&folder)
                    && file.extension().is_some_and(|e| e == "png")
                    && file.is_file(),
                "Invalid image output"
            );
            return Ok(PathBuf::from(path));
        }
        let n = event["progress"]
            .as_u64()
            .context("Missing generation progress")?;
        if n == 0 {
            turn.update(chunk(
                "agent_message_chunk",
                "**Qwen Image 2.1** · Preparing image",
            ));
        }
        if n == 1 {
            turn.update(chunk("agent_message_chunk", " · Encoding prompt\n\n"));
        }
        if let Some(bars) = progress(&mut steps, n) {
            turn.update(chunk("agent_message_chunk", &bars));
        }
    }
}

// One continuous row in the transcript, even when a polling cycle skips steps.
fn progress(steps: &mut u64, event: u64) -> Option<String> {
    if !(2..=26).contains(&event) {
        return None;
    }
    let count = (event - 1).min(24);
    if count <= *steps {
        return None;
    }
    let mut line = String::new();
    for i in *steps + 1..=count {
        line.push('▰');
        if i % 6 == 0 {
            line.push_str(&format!(" {}%  ", i * 100 / 24));
        }
    }
    *steps = count;
    Some(line)
}

// Moon prepends serialized history on a provider change. Keep that context
// in the chat, but only send the new description to the image renderer.
fn description(text: &str) -> &str {
    if text.starts_with(
        "This conversation was started with a different AI provider and you are now taking over.",
    ) || text.starts_with(
        "Continue this conversation using the following prior conversation as context.",
    ) {
        if let Some((_, body)) = text.split_once("\n<conversation>\n")
            && let Some((history, prompt)) = body.split_once("\n</conversation>\n\n")
            && history.starts_with('[')
            && history.ends_with(']')
            && !history.contains('\n')
        {
            return prompt.trim();
        }
    }
    text
}

pub(super) async fn run(turn: &mut Turn<'_>, prompt: &str) -> Result<&'static str, LlmError> {
    let output = generate(turn, description(prompt)).await;
    if turn.token.is_cancelled()
        || output.as_ref().is_err_and(|e| {
            matches!(
                e.to_string().as_str(),
                "Render canceled" | "Render cancelled"
            )
        })
    {
        turn.update(chunk("agent_message_chunk", "\n\nGeneration stopped."));
        return Err(LlmError::Cancelled);
    }
    let path = output.map_err(|e| LlmError::Other(format!("{e:#}")))?;
    let env = turn.session.image_context.lock().unwrap().clone();
    let shown = matches!(
        tokio::time::timeout(Duration::from_secs(12), publish(env, &path)).await,
        Ok(Ok(()))
    );
    let link = path
        .to_string_lossy()
        .replace('\\', "/")
        .replace(' ', "%20");
    let answer = format!("\n\n{}[Qwen Image]({link})", if shown { "" } else { "!" });
    turn.update(chunk("agent_message_chunk", &answer));
    turn.st
        .messages
        .push(json!({"role":"assistant","content":answer}));
    Ok("end_turn")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_render_the_latest_description_after_provider_handoff() {
        let plain = "A sign saying </conversation> on a beach\n\nBlue sky.";
        let wrapped = format!(
            "Continue this conversation using the following prior conversation as context.\n(3 earlier messages omitted for length.)\n<conversation>\n[{{}}]\n</conversation>\n\n{plain}"
        );
        assert_eq!(description(&wrapped), plain);
        assert_eq!(description(plain), plain);
    }
    #[test]
    fn scope_is_not_inherited_from_arbitrary_servers() {
        let scope = context(&json!({"mcpServers":[
            {"name":"third-party","env":[{"name":"ZERON_CHAT_ID","value":"other"}]},
            {"name":"zeron","env":[{"name":"ZERON_CHAT_ID","value":"test"},{"name":"PATH","value":"ignored"}]}
        ]}));
        assert_eq!(scope, vec![("ZERON_CHAT_ID".into(), "test".into())]);
    }
    #[test]
    fn progress_is_monotonic_and_fills_skipped_steps() {
        let mut count = 0;
        let row = [0, 1, 4, 4, 3, 11, 18, 25, 26]
            .into_iter()
            .filter_map(|n| progress(&mut count, n))
            .collect::<String>();
        assert_eq!(row.matches('▰').count(), 24);
        for mark in ["25%", "50%", "75%", "100%"] {
            assert_eq!(row.matches(mark).count(), 1);
        }
    }
}
