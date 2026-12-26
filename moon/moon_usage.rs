//! Keep legacy totals, plus local daily buckets. Never store prompts, paths,
//! credentials or chat IDs. A stable short tag distinguishes accounts.
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::path::Path;

fn open(root: &Path) -> rusqlite::Result<Connection> {
    let db = Connection::open(root.join("token-usage.sqlite3"))?;
    db.busy_timeout(std::time::Duration::from_secs(3))?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS usage (
        provider TEXT NOT NULL, model TEXT NOT NULL,
        input INTEGER NOT NULL, output INTEGER NOT NULL,
        PRIMARY KEY(provider, model));
        CREATE TABLE IF NOT EXISTS daily (
        day TEXT, provider TEXT, model TEXT, account TEXT, project TEXT,
        input INTEGER, output INTEGER, elapsed INTEGER, first INTEGER, samples INTEGER,
        PRIMARY KEY(day,provider,model,account,project))",
    )?;
    Ok(db)
}

#[derive(Default)]
pub(crate) struct Meter {
    pub project: String,
    pub account: Option<String>,
    pub elapsed: i64,
    pub first: Option<i64>,
}

pub(super) fn tag(id: &str) -> String {
    format!("#{}", &crate::moon_rewind::hash(id.as_bytes())[..8])
}

pub(super) fn record(
    root: &Path,
    provider: &str,
    model: &str,
    input: u64,
    output: u64,
    m: Meter,
) -> rusqlite::Result<()> {
    if input == 0 && output == 0 {
        return Ok(());
    }
    let project = Path::new(&m.project)
        .file_name()
        .and_then(|s| s.to_str())
        .map(|n| format!("{n} {}", tag(&m.project)))
        .unwrap_or_else(|| "Other".into());
    let account = m
        .account
        .as_deref()
        .map(tag)
        .unwrap_or_else(|| "Unreported".into());
    open(root)?.execute(
        "INSERT INTO daily VALUES(date('now','localtime'),?1,?2,?3,?4,?5,?6,?7,?8,?9)
        ON CONFLICT(day,provider,model,account,project) DO UPDATE SET
        input=input+excluded.input,output=output+excluded.output,elapsed=elapsed+excluded.elapsed,
        first=first+excluded.first,samples=samples+excluded.samples",
        params![
            provider,
            model,
            account,
            project,
            input,
            output,
            m.elapsed.max(0),
            m.first.unwrap_or_default().max(0),
            i64::from(m.first.is_some())
        ],
    )?;
    Ok(())
}

pub(super) fn summary(root: &Path, days: u64) -> rusqlite::Result<Value> {
    let db = open(root)?;
    let days = match days {
        1 | 7 | 30 => days,
        _ => 0,
    };
    let mut stmt=db.prepare("SELECT provider,model,account,project,SUM(input),SUM(output),SUM(elapsed),SUM(first),SUM(samples) FROM (
      SELECT provider,model,account,project,input,output,elapsed,first,samples FROM daily
      WHERE ?1=0 OR day>=date('now','localtime',printf('%d days',1-?1))
      UNION ALL SELECT provider,model,'Earlier','Earlier',input,output,0,0,0 FROM usage WHERE ?1=0)
      GROUP BY provider,model,account,project ORDER BY SUM(input)+SUM(output) DESC,provider,model")?;
    let mut rows = stmt.query([days])?;
    let mut groups = Vec::new();
    let mut models = std::collections::BTreeMap::new();
    let mut sums = [0u64; 5];
    let mut timed = 0;
    while let Some(row) = rows.next()? {
        let p: String = row.get(0)?;
        let m: String = row.get(1)?;
        let counts: [u64; 5] = [
            row.get(4)?,
            row.get(5)?,
            row.get(6)?,
            row.get(7)?,
            row.get(8)?,
        ];
        for (sum, n) in sums.iter_mut().zip(counts) {
            *sum += n;
        }
        let [i, o, ms, _, _] = counts;
        if ms > 0 {
            timed += o
        }
        let agg = models.entry((p.clone(), m.clone())).or_insert((0u64, 0u64));
        agg.0 += i;
        agg.1 += o;
        groups.push(
            json!({"provider":p,"model":m,"account":row.get::<_,String>(2)?,
            "project":row.get::<_,String>(3)?,"input":i,"output":o}),
        );
    }
    let mut models: Vec<_> = models.into_iter().collect();
    models.sort_by_key(|(_, (i, o))| std::cmp::Reverse(i + o));
    let models: Vec<_> = models
        .into_iter()
        .map(|((p, m), (i, o))| json!({"provider":p,"model":m,"input":i,"output":o}))
        .collect();
    let [input, output, ms, first, samples] = sums;
    Ok(
        json!({"input":input,"output":output,"models":models,"groups":groups,
        "tps":(ms>0).then(|| timed as f64*1000./ms as f64),"firstMs":first.checked_div(samples)}),
    )
}

#[test]
fn moon_usage_preserves_legacy_and_bounds_dates() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path();
    let db = open(root).unwrap();
    db.execute("INSERT INTO usage VALUES('p','m',12,3)", [])
        .unwrap();
    record(
        root,
        "p",
        "m",
        5,
        10,
        Meter {
            account: Some("sample-id".into()),
            project: "/test/example".into(),
            elapsed: 2000,
            first: Some(550),
        },
    )
    .unwrap();
    let today = summary(root, 1).unwrap();
    assert_eq!(today["input"], 5);
    assert_eq!(today["firstMs"], 550);
    assert_eq!(today["tps"], 5.0);
    assert!(!today.to_string().contains("sample-id"));
    assert_eq!(summary(root, 0).unwrap()["models"][0]["input"], 17);
    db.execute("UPDATE daily SET day=date('now','localtime','-9 days')", [])
        .unwrap();
    assert_eq!(summary(root, 7).unwrap()["input"], 0);
    assert_eq!(summary(root, 30).unwrap()["input"], 5);
}
#[test]
fn moon_usage_persists_and_groups_reports_by_provider_and_model() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    assert_eq!(summary(root, 0).unwrap()["models"], json!([]));
    record(root, "codex", "one", 10, 2, Meter::default()).unwrap();
    record(root, "codex", "one", 12, 3, Meter::default()).unwrap();
    record(root, "devin", "one", 3, 1, Meter::default()).unwrap();
    record(root, "devin", "two", 1, 0, Meter::default()).unwrap();
    record(root, "unused", "", 0, 0, Meter::default()).unwrap();
    let report = summary(root, 0).unwrap();
    assert_eq!(report["input"], 26);
    assert_eq!(report["output"], 6);
    assert_eq!(report["models"].as_array().unwrap().len(), 3);
    assert_eq!(report["models"][0]["input"], 22);
    assert_eq!(report["models"][0]["output"], 5);
}
