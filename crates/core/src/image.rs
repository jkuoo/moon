//! Shared lease and controller for the local image slot. Never pass a model
//! path or arbitrary command supplied by a chat to the controller.
use crate::{config::Config, server};
use anyhow::{Context, Result, bail, ensure};
use std::{path::PathBuf, process::Command};

pub const NAME: &str = "Qwen Image 2.1";
pub const ID: &str = "lm-7177656e696d6732";
pub const ENGINE: &str = "image";

pub fn selected(model: &str) -> bool {
    matches!(model, NAME | ID)
}

pub fn home() -> Option<PathBuf> {
    let root = PathBuf::from(std::env::var_os("USERPROFILE")?).join("Moon-Image");
    [
        "bin/sd-server.exe",
        "models/image.gguf",
        "models/text.gguf",
        "models/vae.safetensors",
        "control.py",
        "moon_image_mcp.py",
        "loras/f23gg.safetensors",
    ]
    .iter()
    .all(|p| root.join(p).is_file())
    .then_some(root)
}

pub fn python() -> Result<Command> {
    let root = home().context("Qwen Image 2.1 is missing files in Moon-Image.")?;
    let programs = root.parent().unwrap().join("AppData/Local/Programs/Python");
    let exe = ["Python313", "Python312", "Python311", "Python314"]
        .iter()
        .map(|v| programs.join(v).join("python.exe"))
        .find(|p| p.is_file())
        .context("Install Python 3 in the Windows user profile to use Qwen Image.")?;
    let mut cmd = Command::new(exe);
    cmd.current_dir(root).args(["-I", "-u", "-X", "utf8"]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    Ok(cmd)
}

pub fn control(action: &str) -> Result<String> {
    ensure!(
        matches!(action, "status" | "load" | "restart" | "stop" | "unload"),
        "Invalid image operation."
    );
    let out = python()?.args(["control.py", action]).output()?;
    let status = final_status(&String::from_utf8(out.stdout)?).to_owned();
    ensure!(
        out.status.success()
            && matches!(
                status.as_str(),
                "Loaded" | "Loading" | "Unloaded" | "Generating" | "Stopped"
            ),
        "Qwen Image could not {action}. Check Moon-Image/worker.log and available GPU memory."
    );
    Ok(status)
}

fn final_status(output: &str) -> &str {
    // Restart prints Unloaded before the worker's final readiness line.
    output.trim().lines().next_back().unwrap_or("").trim()
}

pub fn status() -> Option<String> {
    let root = home()?;
    if !root.join("worker.json").exists() {
        return Some("Unloaded".into());
    }
    Some(control("status").unwrap_or_else(|_| "Unavailable".into()))
}

/// Caller owns the exclusive switch lease, or a shared text inference lease.
pub fn release() -> Result<bool> {
    match status().as_deref() {
        None | Some("Unloaded") => Ok(false),
        Some("Loaded") => {
            ensure!(
                control("unload")? == "Unloaded",
                "Could not unload Qwen Image."
            );
            Ok(true)
        }
        Some("Unavailable") => {
            bail!("Cannot check the image worker. Check the Moon-Image installation.")
        }
        _ => bail!("Qwen Image is busy. Finish or stop generation before switching."),
    }
}

/// Called under profiles::switching(). External servers are never terminated.
pub fn prepare(cfg: &Config) -> Result<bool> {
    ensure!(
        cfg.provider.is_local(),
        "Image generation needs a local provider."
    );
    python()?;
    ensure!(
        matches!(status().as_deref(), Some("Unloaded" | "Loaded")),
        "Image worker is busy or unavailable."
    );
    let state = server::status(cfg);
    ensure!(
        !state.running || state.tracked,
        "An external server is running. Stop it before switching."
    );
    if state.tracked {
        server::stop_for(cfg)?;
    }
    Ok(state.tracked)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn restart_reports_last_state() {
        assert_eq!(final_status("Unloaded\r\nLoaded\r\n"), "Loaded");
        assert_eq!(final_status("Loaded\nLoading\n"), "Loading");
        assert_eq!(final_status(""), "");
    }
    #[test]
    fn selection_is_exact() {
        assert!(selected(ID) && selected(NAME));
        assert!(!selected("Qwen Image 2.1 beta"));
        assert!(!selected("llama.cpp"));
        assert_eq!(ID.len(), 19);
        assert!(control("render").is_err());
    }
}
