//! Token tally: what each chat has sent to and received from the model.
//!
//! The agent keeps one small file per chat (`<home>/usage/<chat id>.json`) current
//! while it works; `llamactl stats` reads them all and adds them up.
//!
//! The file is the record. Every change reads it, alters it and writes it back while
//! holding a lock that all processes share ([`update`]), so two agents that have the
//! same chat open add to each other's counts instead of replacing them. Each write
//! replaces the file in one step, so a reader never sees half a file and needs no lock.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::lock::NamedLock;

/// How many days of per-day counts one chat keeps.
pub const DAYS_KEPT: usize = 60;
/// Longest chat title kept, in characters.
pub const TITLE_CHARS: usize = 80;
/// How long a change waits for another process to finish its own change to the same
/// tally. Changes take a few milliseconds, so a longer wait means that process is stuck.
const LOCK_WAIT: Duration = Duration::from_secs(2);
/// How many times a refused read of a tally is tried again, and how far apart.
const READ_RETRIES: u32 = 20;
const READ_RETRY_PAUSE: Duration = Duration::from_millis(10);

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(default)]
pub struct Counts {
    /// Tokens sent to the model (prompt), summed over requests.
    pub input_tokens: u64,
    /// Tokens the model produced, reasoning included.
    pub output_tokens: u64,
    /// Model requests that got an answer.
    pub requests: u64,
}

impl Counts {
    pub fn add(&mut self, other: Counts) {
        self.input_tokens = self.input_tokens.saturating_add(other.input_tokens);
        self.output_tokens = self.output_tokens.saturating_add(other.output_tokens);
        self.requests = self.requests.saturating_add(other.requests);
    }
}

/// The most recent model reply of a chat.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq)]
#[serde(default)]
pub struct LastReply {
    pub input_tokens: u64,
    pub output_tokens: u64,
    /// Tokens per second while reading the prompt; 0 when unknown.
    pub prompt_per_second: f64,
    /// Tokens per second while writing the answer; 0 when unknown.
    pub output_per_second: f64,
    /// When the reply finished, in milliseconds since 1970 (UTC).
    pub at_ms: u64,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct SessionUsage {
    pub id: String,
    /// The chat's first message, shortened to `TITLE_CHARS`.
    pub title: String,
    pub cwd: String,
    pub model: String,
    pub effort: String,
    /// Tokens the conversation takes up right now.
    pub context_used: u64,
    pub context_window: u64,
    /// True while a turn is running. An agent that was killed leaves it true, so a reader
    /// also checks that process `pid` is still an agent (`llamactl stats` does).
    pub working: bool,
    /// The agent process that wrote this file last.
    pub pid: u32,
    pub updated_ms: u64,
    pub last: LastReply,
    pub total: Counts,
    /// Counts per local day, keyed `YYYY-MM-DD`; only the newest `DAYS_KEPT` days.
    pub days: BTreeMap<String, Counts>,
}

/// Everything added up, as `llamactl stats` reports it.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Summary {
    pub today: Counts,
    pub all_time: Counts,
    /// Chats with a tally file.
    pub sessions: u64,
    /// The chat that was updated last, without its per-day counts.
    pub latest: Option<SessionUsage>,
}

pub fn usage_dir() -> PathBuf {
    crate::home_dir().join("usage")
}

/// The tally file of chat `id`, or `None` when `id` cannot be a file name.
pub fn file_for(id: &str) -> Option<PathBuf> {
    let ok = !id.is_empty()
        && id.len() <= 128
        && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    ok.then(|| usage_dir().join(format!("{id}.json")))
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Today's date on this computer's clock, as `YYYY-MM-DD`.
pub fn today() -> String {
    #[cfg(windows)]
    {
        #[repr(C)]
        #[derive(Default)]
        struct SystemTime {
            year: u16,
            month: u16,
            day_of_week: u16,
            day: u16,
            hour: u16,
            minute: u16,
            second: u16,
            millis: u16,
        }
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetLocalTime(time: *mut SystemTime);
        }
        let mut t = SystemTime::default();
        // SAFETY: `t` is a valid SYSTEMTIME for the call to fill in.
        unsafe { GetLocalTime(&mut t) };
        format!("{:04}-{:02}-{:02}", t.year, t.month, t.day)
    }
    #[cfg(not(windows))]
    {
        // Days since 1970 to a calendar date (UTC), after Howard Hinnant's algorithm.
        let days = (now_ms() / 86_400_000) as i64;
        let z = days + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z.rem_euclid(146_097);
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let day = doy - (153 * mp + 2) / 5 + 1;
        let month = if mp < 10 { mp + 3 } else { mp - 9 };
        let year = yoe + era * 400 + i64::from(month <= 2);
        format!("{year:04}-{month:02}-{day:02}")
    }
}

/// Shortens a chat's first message into a one-line title.
pub fn title_from(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= TITLE_CHARS {
        return line;
    }
    let mut short: String = line.chars().take(TITLE_CHARS - 1).collect();
    short.push('…');
    short
}

impl SessionUsage {
    /// The tally saved at `path` for chat `id`, or an empty one when there is no file.
    ///
    /// A file that is there but does not hold a tally is set aside as
    /// `<id>.json.corrupt` (in place of an older one) before the empty tally is
    /// returned, so the write that follows cannot destroy what might be mended by hand.
    /// A file that cannot be read at all is an error: it may be whole and only held
    /// open by another program, and must not be mistaken for an empty or a broken one.
    fn load(path: &Path, id: &str) -> io::Result<Self> {
        let empty = || SessionUsage { id: id.to_owned(), ..SessionUsage::default() };
        let bytes = match read_patiently(path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(empty()),
            Err(e) => return Err(e),
        };
        match serde_json::from_slice::<SessionUsage>(&bytes) {
            Ok(mut usage) => {
                usage.id = id.to_owned();
                Ok(usage)
            }
            Err(_) => {
                std::fs::rename(path, path.with_extension("json.corrupt"))?;
                Ok(empty())
            }
        }
    }

    /// Adds one answered model request, on local day `day` (see [`today`]).
    pub fn record(&mut self, reply: LastReply, day: &str) {
        let add = Counts {
            input_tokens: reply.input_tokens,
            output_tokens: reply.output_tokens,
            requests: 1,
        };
        self.total.add(add);
        self.days.entry(day.to_owned()).or_default().add(add);
        while self.days.len() > DAYS_KEPT {
            self.days.pop_first();
        }
        self.last = reply;
    }

    /// Writes the tally to `path`, stamping the time and this process.
    fn save(&mut self, path: &Path) -> io::Result<()> {
        self.updated_ms = now_ms();
        self.pid = std::process::id();
        let bytes = serde_json::to_vec(self).map_err(io::Error::other)?;
        crate::write_atomic(path, &bytes)
    }
}

/// Reads a file that another program may have open for a moment (a virus scanner, a
/// backup), which makes Windows refuse the read: a refusal is tried again for a fifth
/// of a second before it counts. A file that is not there is reported at once.
fn read_patiently(path: &Path) -> io::Result<Vec<u8>> {
    let mut retries = 0;
    loop {
        match std::fs::read(path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound && retries < READ_RETRIES => {
                retries += 1;
                std::thread::sleep(READ_RETRY_PAUSE);
            }
            result => return result,
        }
    }
}

/// Changes the saved tally of chat `id`: reads the file, lets `change` alter the
/// tally, and writes it back stamped with the time and this process.
///
/// The three steps are taken under a lock shared by every process on this PC, so a
/// change by another agent with the same chat open is neither missed nor undone. If
/// that lock is not free within [`LOCK_WAIT`] the change is made without it: whoever
/// holds it is stuck, and a count that may be lost is better than a tally that stops.
///
/// Fails, leaving the file as it was, when the file cannot be read or written just
/// now. `change` has then either not run or run for nothing, and can be made again.
pub fn update(id: &str, change: impl FnOnce(&mut SessionUsage)) -> io::Result<()> {
    let path = file_for(id)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "the chat id cannot be a file name"))?;
    update_file(&path, id, change)
}

fn update_file(path: &Path, id: &str, change: impl FnOnce(&mut SessionUsage)) -> io::Result<()> {
    let name = format!("RustHarness.usage.{}", crate::path_tag(path));
    let _lock = NamedLock::acquire(&name, LOCK_WAIT).ok();
    let mut usage = SessionUsage::load(path, id)?;
    change(&mut usage);
    usage.save(path)
}

/// Every chat's tally. Files that cannot be read or parsed are skipped.
pub fn read_all() -> Vec<SessionUsage> {
    read_all_in(&usage_dir())
}

/// A tally counts only from the file named after its own chat, `<id>.json`. That
/// leaves out a half-written or set-aside file, and a copy somebody made of a tally
/// ("abc - Copy.json"), which would count that chat twice.
fn read_all_in(dir: &Path) -> Vec<SessionUsage> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name();
            let id = name.to_str()?.strip_suffix(".json").filter(|id| !id.is_empty())?;
            let usage: SessionUsage = serde_json::from_slice(&std::fs::read(entry.path()).ok()?).ok()?;
            (usage.id == id).then_some(usage)
        })
        .collect()
}

/// Adds the tallies up. `day` is the local day that counts as today.
pub fn summarize(all: &[SessionUsage], day: &str) -> Summary {
    let mut summary = Summary { sessions: all.len() as u64, ..Summary::default() };
    for usage in all {
        summary.all_time.add(usage.total);
        if let Some(counts) = usage.days.get(day) {
            summary.today.add(*counts);
        }
    }
    summary.latest = all.iter().max_by_key(|u| u.updated_ms).map(|u| {
        let mut latest = u.clone();
        latest.days.clear();
        latest
    });
    summary
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::fs::OpenOptionsExt;

    /// Opens a file so that nobody else can open it until the handle is dropped.
    fn hold_open(path: &Path) -> std::fs::File {
        std::fs::OpenOptions::new().read(true).share_mode(0).open(path).unwrap()
    }

    fn saved(path: &Path) -> SessionUsage {
        serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
    }

    #[test]
    fn an_update_reads_the_file_changes_it_and_writes_it_back() {
        let dir = crate::test_dir("usage-update");
        let path = dir.join("chat-1.json");
        let before = now_ms();
        update_file(&path, "chat-1", |usage| {
            assert_eq!(usage.id, "chat-1");
            usage.title = "first".into();
            usage.record(reply(100, 10), "2026-12-14");
        })
        .unwrap();
        update_file(&path, "chat-1", |usage| {
            // What the first change wrote is what the second one starts from.
            assert_eq!((usage.title.as_str(), usage.total.requests), ("first", 1));
            usage.record(reply(200, 20), "2026-12-14");
        })
        .unwrap();
        let usage = saved(&path);
        assert_eq!(usage.id, "chat-1");
        assert_eq!(usage.total, Counts { input_tokens: 300, output_tokens: 30, requests: 2 });
        assert_eq!(usage.pid, std::process::id());
        assert!(usage.updated_ms >= before && usage.updated_ms <= now_ms());
        let names: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(names, vec![std::ffi::OsString::from("chat-1.json")]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn updates_from_many_writers_all_count() {
        let dir = crate::test_dir("usage-writers");
        let path = dir.join("shared.json");
        std::thread::scope(|s| {
            for _ in 0..6 {
                s.spawn(|| {
                    for _ in 0..25 {
                        update_file(&path, "shared", |usage| usage.record(reply(3, 1), "2026-12-14")).unwrap();
                    }
                });
            }
        });
        assert_eq!(saved(&path).total, Counts { input_tokens: 450, output_tokens: 150, requests: 150 });
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_file_that_is_not_a_tally_is_set_aside_before_a_new_one_is_written() {
        let dir = crate::test_dir("usage-corrupt");
        let (path, aside) = (dir.join("chat-2.json"), dir.join("chat-2.json.corrupt"));
        std::fs::write(&aside, "set aside last month").unwrap();
        std::fs::write(&path, r#"{"id":"chat-2","total":{"input_tokens":98765,"#).unwrap();
        update_file(&path, "chat-2", |usage| {
            assert_eq!(usage.total, Counts::default());
            usage.record(reply(7, 3), "2026-12-14");
        })
        .unwrap();
        assert_eq!(saved(&path).total, Counts { input_tokens: 7, output_tokens: 3, requests: 1 });
        // The broken file is kept, in place of the one set aside earlier.
        assert_eq!(std::fs::read_to_string(&aside).unwrap(), r#"{"id":"chat-2","total":{"input_tokens":98765,"#);
        // A tally in a shape this version does not know is not thrown away either.
        std::fs::write(&path, "[1, 2, 3]").unwrap();
        update_file(&path, "chat-2", |_| {}).unwrap();
        assert_eq!(std::fs::read_to_string(&aside).unwrap(), "[1, 2, 3]");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_file_that_cannot_be_read_just_now_is_neither_reset_nor_set_aside() {
        let dir = crate::test_dir("usage-held");
        let path = dir.join("chat-3.json");
        update_file(&path, "chat-3", |usage| usage.record(reply(1000, 100), "2026-12-14")).unwrap();
        let before = std::fs::read(&path).unwrap();
        {
            let _held = hold_open(&path);
            let mut ran = false;
            let refused = update_file(&path, "chat-3", |usage| {
                ran = true;
                usage.record(reply(1, 1), "2026-12-14");
            });
            assert!(refused.is_err(), "the write went ahead without the history");
            assert!(!ran);
        }
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert!(!dir.join("chat-3.json.corrupt").exists());

        // Held only for a moment: the change waits and then adds to what is there.
        let held = hold_open(&path);
        let release = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(60));
            drop(held);
        });
        update_file(&path, "chat-3", |usage| usage.record(reply(1, 1), "2026-12-14")).unwrap();
        release.join().unwrap();
        assert_eq!(saved(&path).total, Counts { input_tokens: 1001, output_tokens: 101, requests: 2 });
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_a_file_named_after_its_chat_is_counted() {
        let dir = crate::test_dir("usage-read-all");
        let tally = |id: &str| serde_json::to_vec(&SessionUsage { id: id.into(), ..SessionUsage::default() }).unwrap();
        std::fs::write(dir.join("abc.json"), tally("abc")).unwrap();
        std::fs::write(dir.join("def.json"), tally("def")).unwrap();
        // A copy of a tally, a half-written one, one set aside, one that is not JSON,
        // and one that names another chat.
        std::fs::write(dir.join("abc - Copy.json"), tally("abc")).unwrap();
        std::fs::write(dir.join(".abc.json.4242.0.tmp"), tally("abc")).unwrap();
        std::fs::write(dir.join("ghi.json.corrupt"), tally("ghi")).unwrap();
        std::fs::write(dir.join("jkl.json"), "not json").unwrap();
        std::fs::write(dir.join("mno.json"), tally("def")).unwrap();
        std::fs::write(dir.join(".json"), tally("")).unwrap();
        let mut ids: Vec<String> = read_all_in(&dir).into_iter().map(|usage| usage.id).collect();
        ids.sort();
        assert_eq!(ids, ["abc", "def"]);
        assert!(read_all_in(&dir.join("missing")).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn reply(input: u64, output: u64) -> LastReply {
        LastReply { input_tokens: input, output_tokens: output, at_ms: 1, ..LastReply::default() }
    }

    #[test]
    fn record_adds_to_total_and_day_and_keeps_the_last_reply() {
        let mut usage = SessionUsage { id: "a".into(), ..SessionUsage::default() };
        usage.record(reply(100, 10), "2026-12-14");
        usage.record(reply(200, 20), "2026-12-14");
        usage.record(reply(5, 1), "2026-12-15");
        assert_eq!(usage.total, Counts { input_tokens: 305, output_tokens: 31, requests: 3 });
        assert_eq!(usage.days["2026-12-14"], Counts { input_tokens: 300, output_tokens: 30, requests: 2 });
        assert_eq!(usage.last.input_tokens, 5);
    }

    #[test]
    fn old_days_are_dropped() {
        let mut usage = SessionUsage::default();
        for day in 0..(DAYS_KEPT + 5) {
            usage.record(reply(1, 1), &format!("2026-{:04}", day));
        }
        assert_eq!(usage.days.len(), DAYS_KEPT);
        assert!(!usage.days.contains_key("2026-0000"));
        assert_eq!(usage.total.requests, (DAYS_KEPT + 5) as u64);
    }

    #[test]
    fn summarize_adds_chats_and_picks_the_newest() {
        let mut a = SessionUsage { id: "a".into(), updated_ms: 10, ..SessionUsage::default() };
        a.record(reply(100, 10), "2026-12-13");
        let mut b = SessionUsage { id: "b".into(), updated_ms: 20, ..SessionUsage::default() };
        b.record(reply(7, 3), "2026-12-14");
        let summary = summarize(&[a, b], "2026-12-14");
        assert_eq!(summary.sessions, 2);
        assert_eq!(summary.all_time, Counts { input_tokens: 107, output_tokens: 13, requests: 2 });
        assert_eq!(summary.today, Counts { input_tokens: 7, output_tokens: 3, requests: 1 });
        let latest = summary.latest.unwrap();
        assert_eq!(latest.id, "b");
        assert!(latest.days.is_empty());
    }

    #[test]
    fn ids_that_cannot_be_file_names_are_refused() {
        assert!(file_for("3f2a-b_c9").is_some());
        for bad in ["", "..", "a/b", "a\\b", "a.json", "a b", "c:x"] {
            assert!(file_for(bad).is_none(), "{bad:?} was accepted");
        }
    }

    #[test]
    fn titles_are_one_line_and_short() {
        assert_eq!(title_from("  hello\n  there  "), "hello there");
        let long = title_from(&"x".repeat(500));
        assert_eq!(long.chars().count(), TITLE_CHARS);
        assert!(long.ends_with('…'));
    }

    #[test]
    fn today_looks_like_a_date() {
        let day = today();
        assert_eq!(day.len(), 10);
        assert_eq!(day.as_bytes()[4], b'-');
        assert_eq!(day.as_bytes()[7], b'-');
        assert!(day[..4].parse::<u32>().unwrap() >= 2026);
    }
}
