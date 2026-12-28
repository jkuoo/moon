//! Run bounded, synthetic local prompts; no chat history or provider credentials leave localhost.
use anyhow::{Context, Result, ensure};
use rh_core::{config::Config, profiles, server};
use serde_json::{Value, json};
use std::{
    fs,
    io::BufRead,
    time::{Duration, Instant},
};

fn measure(c: &Config, n: usize) -> Result<Value> {
    let mut req=reqwest::blocking::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none()).timeout(Duration::from_secs(150)).build()?
        .post(format!("{}/chat/completions",c.provider.base_url.trim_end_matches('/')))
        .json(&json!({"model":c.provider.model,"stream":true,"stream_options":{"include_usage":true},
            "messages":[{"role":"user","content":format!("{} List the numbers from one to twenty."," test".repeat(n))}],"max_tokens":48}));
    if let Some(k) = c.provider.key_to_send() {
        req = req.bearer_auth(k)
    }
    let start = Instant::now();
    let response = req.send()?.error_for_status()?;
    let mut first = None;
    let mut usage = Value::Null;
    let mut timings = Value::Null;
    let mut complete = false;
    for line in std::io::BufReader::new(response).lines() {
        let line = line?;
        let Some(chunk) = line.strip_prefix("data:") else {
            continue;
        };
        if chunk.trim() == "[DONE]" {
            complete = true;
            break;
        }
        let v: Value = serde_json::from_str(chunk)?;
        ensure!(
            v.get("error").is_none(),
            "Server reported a generation error."
        );
        let delta = &v["choices"][0]["delta"];
        if ["content", "reasoning_content", "reasoning"]
            .iter()
            .any(|k| delta[*k].as_str().is_some_and(|s| !s.is_empty()))
        {
            first.get_or_insert(start.elapsed());
        }
        if v["timings"].is_object() {
            timings = v["timings"].clone()
        }
        if v["usage"].is_object() {
            usage = v["usage"].clone()
        }
        if v["choices"][0]["finish_reason"].is_string() {
            complete = true
        }
    }
    let elapsed = start.elapsed();
    ensure!(complete, "Stream ended before completion.");
    let ttft = first.context("No generated tokens returned.")?;
    // Only the system sampler measures the entire Strata process tree.
    let stats = rh_core::stats::collect(c).server.status;
    let vram = stats.gpu.map(|g| g.used_mb);
    let rate = timings["predicted_per_second"]
        .as_f64()
        .filter(|n| *n > 0.)
        .or_else(|| {
            let duration = elapsed.saturating_sub(ttft).as_secs_f64();
            let tokens = usage["completion_tokens"].as_u64()?;
            (duration > 0. && tokens > 1).then(|| (tokens - 1) as f64 / duration)
        });
    Ok(
        json!({"ok":stats.healthy,"context":usage["prompt_tokens"],"requested":n,"latency_ms":ttft.as_millis(),
        "generation_tps":rate,"prompt_tps":timings["prompt_per_second"],"ram_mb":stats.server_ram_mb,"vram_mb":vram,
        "duration_ms":elapsed.as_millis(),"message":if stats.healthy{"Completed"}else{"Health check failed"}}),
    )
}
pub fn command(args: &[String]) -> Result<()> {
    let dir = rh_core::home_dir();
    let cancel = dir.join("benchmark.cancel");
    if args.first().is_some_and(|s| s == "cancel") {
        rh_core::write_atomic(&cancel, b"stop")?;
        println!(
            "{}",
            json!({"ok":true,"message":"Benchmark cancellation requested."})
        );
        return Ok(());
    }
    let _lock = profiles::switching()?;
    let _ = fs::remove_file(&cancel);
    let c = Config::load()?;
    ensure!(
        c.provider.is_local() && server::status(&c).healthy,
        "Start a local model first."
    );
    let list = args
        .windows(2)
        .find(|p| p[0] == "--contexts")
        .map_or("512,2048", |p| p[1].as_str());
    let sizes: Vec<usize> = list
        .split(',')
        .map(|n| n.trim().parse())
        .collect::<Result<_, _>>()?;
    ensure!(
        !sizes.is_empty()
            && sizes.len() <= 6
            && sizes
                .iter()
                .all(|n| *n > 0 && *n <= 1_048_576 && *n as u64 + 128 < c.provider.context_window),
        "Choose up to six prompt lengths that fit the context window."
    );
    let mut rows = vec![];
    let start = Instant::now();
    for n in sizes {
        let cfg = c.clone();
        let worker = std::thread::spawn(move || measure(&cfg, n));
        while !worker.is_finished() {
            if cancel.exists() || start.elapsed() > Duration::from_secs(265) {
                println!(
                    "{}",
                    json!({"ok":true,"message":if cancel.exists(){"Benchmark cancelled."}else{"Benchmark timed out."},"results":rows})
                );
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(100))
        }
        let v = worker
            .join()
            .map_err(|_| anyhow::anyhow!("Benchmark worker stopped"))?
            .unwrap_or_else(|e| json!({"context":n,"ok":false,"message":e.to_string()}));
        rows.push(v);
    }
    println!(
        "{}",
        json!({"ok":true,"message":"Benchmark finished.","results":rows})
    );
    Ok(())
}
