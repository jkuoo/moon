//! A chat's token tally (`rh_core::usage`): queuing changes to it and writing its file.
//!
//! The file only feeds a small on-screen card, so keeping it current must never get in
//! a turn's way: a change is queued and made on a blocking thread, and a write that
//! fails is reported on stderr and made again together with the next change.
//!
//! What is queued are changes, not copies of the tally. Another agent process can have
//! the same chat open, so only the file knows the counts; every write reads it, makes
//! the queued changes and writes it back (`usage::update`).

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use rh_core::usage::{self, LastReply, SessionUsage};
use tokio::sync::watch;

/// Longest a turn's answer is held back for the tally file.
const SETTLE_LIMIT: Duration = Duration::from_secs(1);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// Something to change in a chat's tally. What is left `None` stays as the file has it.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Change {
    pub working: Option<bool>,
    /// Only used while the chat has no title.
    pub title: Option<String>,
    pub cwd: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub context_used: Option<u64>,
    pub context_window: Option<u64>,
    /// Answered model requests to count, each with the local day it was answered on.
    pub replies: Vec<(LastReply, String)>,
}

impl Change {
    fn is_empty(&self) -> bool {
        *self == Change::default()
    }

    /// Takes in a change made after this one: what it sets replaces what this one
    /// sets, and its replies come after this one's.
    fn merge(&mut self, later: Change) {
        fn newer<T>(earlier: &mut Option<T>, later: Option<T>) {
            if later.is_some() {
                *earlier = later;
            }
        }
        newer(&mut self.working, later.working);
        newer(&mut self.title, later.title);
        newer(&mut self.cwd, later.cwd);
        newer(&mut self.model, later.model);
        newer(&mut self.effort, later.effort);
        newer(&mut self.context_used, later.context_used);
        newer(&mut self.context_window, later.context_window);
        self.replies.extend(later.replies);
    }

    fn apply(&self, usage: &mut SessionUsage) {
        if let Some(working) = self.working {
            usage.working = working;
        }
        if let Some(title) = self.title.as_ref().filter(|_| usage.title.is_empty()) {
            usage.title = title.clone();
        }
        if let Some(cwd) = &self.cwd {
            usage.cwd = cwd.clone();
        }
        if let Some(model) = &self.model {
            usage.model = model.clone();
        }
        if let Some(effort) = &self.effort {
            usage.effort = effort.clone();
        }
        if let Some(context_used) = self.context_used {
            usage.context_used = context_used;
        }
        if let Some(context_window) = self.context_window {
            usage.context_window = context_window;
        }
        for (reply, day) in &self.replies {
            usage.record(*reply, day);
        }
    }
}

/// Says on stderr that the tally could not be written. Each reason is said once: the
/// writes that follow nearly always fail the same way.
fn report(error: &std::io::Error) {
    static REPORTED: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
    let reason = error.to_string();
    if lock(&REPORTED).insert(reason.clone()) {
        eprintln!("harness-agent: could not write the token tally: {reason}");
    }
}

/// One chat's changes on their way to its file.
struct Outbox {
    chat: String,
    /// Everything not in the file yet, as one change.
    waiting: Mutex<Change>,
    /// Whether a writer is running. There is never more than one, so the changes reach
    /// the file in the order they were made.
    writing: watch::Sender<bool>,
}

impl Outbox {
    fn post(self: &Arc<Self>, change: Change) {
        {
            let mut waiting = lock(&self.waiting);
            waiting.merge(change);
            // Decided under the lock: a writer that is about to stop has either seen
            // this change or has not yet said that it stopped.
            if self.writing.send_replace(true) {
                return;
            }
        }
        let outbox = self.clone();
        match tokio::runtime::Handle::try_current() {
            Ok(runtime) => drop(runtime.spawn_blocking(move || outbox.write_all())),
            // No runtime to lend a thread (the agent is closing down): write right here.
            Err(_) => outbox.write_all(),
        }
    }

    /// Makes the queued changes in the file until none is left.
    fn write_all(&self) {
        loop {
            let change = {
                let mut waiting = lock(&self.waiting);
                if waiting.is_empty() {
                    self.writing.send_replace(false);
                    return;
                }
                std::mem::take(&mut *waiting)
            };
            if let Err(e) = usage::update(&self.chat, |usage| change.apply(usage)) {
                report(&e);
                // Nothing reached the file. Keep the change, ahead of any made since,
                // and leave it for the writer that the next change starts: trying
                // again at once would fail the same way.
                let mut waiting = lock(&self.waiting);
                let later = std::mem::replace(&mut *waiting, change);
                waiting.merge(later);
                self.writing.send_replace(false);
                return;
            }
        }
    }
}

pub struct Tally(Arc<Outbox>);

impl Tally {
    pub fn new(chat: &str) -> Self {
        Self(Arc::new(Outbox {
            chat: chat.to_owned(),
            waiting: Mutex::default(),
            writing: watch::Sender::default(),
        }))
    }

    /// Queues a change for the chat's tally file and returns at once.
    pub fn change(&self, change: Change) {
        self.0.post(change);
    }

    /// Waits until what was queued is in the file, but not for long.
    pub async fn settle(&self) {
        let mut writing = self.0.writing.subscribe();
        let _ = tokio::time::timeout(SETTLE_LIMIT, writing.wait_for(|busy| !busy)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(input: u64, output: u64) -> LastReply {
        LastReply { input_tokens: input, output_tokens: output, ..LastReply::default() }
    }

    #[test]
    fn a_later_change_wins_field_by_field_and_no_reply_is_dropped() {
        let mut queued = Change {
            working: Some(true),
            title: Some("first words".into()),
            model: Some("qwen4".into()),
            context_used: Some(100),
            replies: vec![(reply(100, 10), "2026-12-14".into())],
            ..Change::default()
        };
        queued.merge(Change { context_used: Some(900), ..Change::default() });
        queued.merge(Change { replies: vec![(reply(200, 20), "2026-12-14".into())], ..Change::default() });
        queued.merge(Change {
            working: Some(false),
            replies: vec![(reply(300, 30), "2026-12-15".into())],
            ..Change::default()
        });
        assert_eq!(
            queued,
            Change {
                working: Some(false),
                title: Some("first words".into()),
                model: Some("qwen4".into()),
                context_used: Some(900),
                replies: vec![
                    (reply(100, 10), "2026-12-14".into()),
                    (reply(200, 20), "2026-12-14".into()),
                    (reply(300, 30), "2026-12-15".into()),
                ],
                ..Change::default()
            }
        );
        assert!(!queued.is_empty());
        assert!(Change::default().is_empty());
    }

    #[test]
    fn a_change_adds_to_what_the_file_holds() {
        // What another agent process with the same chat open has written meanwhile.
        let mut usage = SessionUsage {
            id: "chat".into(),
            title: "the chat's first message".into(),
            cwd: "C:\\old".into(),
            context_used: 5000,
            working: true,
            ..SessionUsage::default()
        };
        usage.record(reply(1000, 100), "2026-12-13");

        let change = Change {
            working: Some(false),
            title: Some("a later message".into()),
            cwd: Some("C:\\new".into()),
            context_used: Some(700),
            replies: vec![(reply(200, 20), "2026-12-14".into()), (reply(300, 30), "2026-12-14".into())],
            ..Change::default()
        };
        change.apply(&mut usage);

        assert_eq!((usage.total.input_tokens, usage.total.output_tokens, usage.total.requests), (1500, 150, 3));
        assert_eq!(usage.days["2026-12-14"].requests, 2);
        assert_eq!(usage.last.input_tokens, 300, "`last` is the newest reply");
        assert_eq!(usage.title, "the chat's first message", "a chat keeps its title");
        assert_eq!((usage.cwd.as_str(), usage.context_used, usage.working), ("C:\\new", 700, false));
        // Left alone by this change.
        assert_eq!((usage.model.as_str(), usage.context_window), ("", 0));

        let mut untitled = SessionUsage::default();
        change.apply(&mut untitled);
        assert_eq!(untitled.title, "a later message");
    }
}
