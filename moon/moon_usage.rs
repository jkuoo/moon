//! Device-local counts only. Importing, forking or rewinding a transcript cannot
//! replay a usage event. Do not store prompts, chat IDs or account identifiers.
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::path::Path;

fn open(root: &Path) -> rusqlite::Result<Connection> {
    let db = Connection::open(root.join("token-usage.sqlite3"))?;
    db.busy_timeout(std::time::Duration::from_secs(3))?;
    db.execute_batch("CREATE TABLE IF NOT EXISTS usage (
        provider TEXT NOT NULL, model TEXT NOT NULL,
        input INTEGER NOT NULL, output INTEGER NOT NULL,
        PRIMARY KEY(provider, model)
    )")?;
    Ok(db)
}

pub(super) fn record(root: &Path, provider: &str, model: &str, input: u64, output: u64) -> rusqlite::Result<()> {
    if input == 0 && output == 0 {
        return Ok(());
    }
    open(root)?.execute(
        "INSERT INTO usage(provider,model,input,output) VALUES (?1,?2,?3,?4)
         ON CONFLICT(provider,model) DO UPDATE SET
         input=input+excluded.input, output=output+excluded.output",
        params![provider, model, input, output],
    )?;
    Ok(())
}

pub(super) fn summary(root: &Path) -> rusqlite::Result<Value> {
    let db = open(root)?;
    let mut stmt = db.prepare("SELECT provider, model, input, output FROM usage
                                ORDER BY input+output DESC, provider, model")?;
    let mut rows = stmt.query([])?;
    let mut models = Vec::new();
    let (mut input, mut output) = (0u64, 0u64);
    while let Some(row) = rows.next()? {
        let i: u64 = row.get(2)?;
        let o: u64 = row.get(3)?;
        input = input.saturating_add(i);
        output = output.saturating_add(o);
        models.push(json!({"provider": row.get::<_,String>(0)?, "model": row.get::<_,String>(1)?,
                           "input": i, "output": o}));
    }
    Ok(json!({"input":input,"output":output,"models":models}))
}

#[test]
fn moon_usage_persists_and_groups_reports_by_provider_and_model() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    assert_eq!(summary(root).unwrap()["models"], json!([]));
    record(root, "codex", "one", 10, 2).unwrap();
    record(root, "codex", "one", 12, 3).unwrap();
    record(root, "devin", "one", 3, 1).unwrap();
    record(root, "devin", "two", 1, 0).unwrap();
    record(root, "unused", "", 0, 0).unwrap();
    let report = summary(root).unwrap();
    assert_eq!(report["input"], 26);
    assert_eq!(report["output"], 6);
    assert_eq!(report["models"].as_array().unwrap().len(), 3);
    assert_eq!(report["models"][0]["input"], 22);
    assert_eq!(report["models"][0]["output"], 5);
}
