//! Shared pieces for the agent and `llamactl`: where files live, the config file,
//! and starting/stopping the local model server.

pub mod config;
pub mod gguf;
pub mod image;
pub mod server;
pub mod profiles;
pub mod strata;
pub mod setup;
pub mod stats;
pub mod usage;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// Folder that holds the config, saved sessions and logs.
/// `RUSTHARNESS_HOME` overrides it (used by tests); otherwise `%USERPROFILE%\.rustharness`.
pub fn home_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("RUSTHARNESS_HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(dir);
    }
    let base = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join(".rustharness")
}

pub fn sessions_dir() -> PathBuf {
    home_dir().join("sessions")
}

pub fn logs_dir() -> PathBuf {
    home_dir().join("logs")
}

/// Replaces `path` with `contents` in one step: the bytes go to a temporary file in the
/// same folder, which is then renamed over `path`. Another program reading `path` at
/// that moment sees the whole old file or the whole new one, never a part of either.
pub fn write_atomic(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let dir = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    std::fs::create_dir_all(dir)?;
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let temp = dir.join(format!(
        ".{name}.{}.{}.tmp",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let result = (|| {
        let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&temp)?;
        file.write_all(contents)?;
        file.sync_all()?;
        drop(file);
        rename_over(&temp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

/// Renames `from` over `to`. A virus scanner or a reader that holds `to` open in an
/// unsharing way makes Windows refuse for a moment, so a refusal is retried briefly.
fn rename_over(from: &Path, to: &Path) -> std::io::Result<()> {
    const ACCESS_DENIED: i32 = 5;
    const SHARING_VIOLATION: i32 = 32;
    const LOCK_VIOLATION: i32 = 33;
    let mut tries = 0;
    loop {
        match std::fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(e)
                if tries < 100
                    && matches!(
                        e.raw_os_error(),
                        Some(ACCESS_DENIED | SHARING_VIOLATION | LOCK_VIOLATION)
                    ) =>
            {
                tries += 1;
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(e) => return Err(e),
        }
    }
}

/// A lock shared by every process of this user's Windows session.
pub(crate) mod lock {
    use std::ffi::c_void;
    use std::time::Duration;

    type Handle = *mut c_void;
    const SYNCHRONIZE: u32 = 0x0010_0000;
    const MUTEX_MODIFY_STATE: u32 = 0x0001;
    const WAIT_OBJECT_0: u32 = 0;
    const WAIT_ABANDONED: u32 = 0x80;
    const WAIT_TIMEOUT: u32 = 0x102;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateMutexExW(attributes: *const c_void, name: *const u16, flags: u32, access: u32) -> Handle;
        fn WaitForSingleObject(handle: Handle, millis: u32) -> u32;
        fn ReleaseMutex(handle: Handle) -> i32;
        fn CloseHandle(handle: Handle) -> i32;
    }

    #[derive(Debug)]
    pub(crate) enum LockError {
        /// Somebody else still held the lock when the wait ran out.
        Busy,
        Os(std::io::Error),
    }

    /// A named Windows mutex, held until dropped.
    ///
    /// Windows releases it by itself when the holder exits or crashes (the next waiter
    /// is told the lock was abandoned and gets it), so it can never be left stale the
    /// way a lock file can. It belongs to the thread that took it; the raw handle
    /// inside keeps this type from being sent to another thread.
    #[derive(Debug)]
    pub(crate) struct NamedLock(Handle);

    impl NamedLock {
        /// `name` must not contain a backslash; it is looked up in the `Local\` namespace.
        pub(crate) fn acquire(name: &str, wait: Duration) -> Result<Self, LockError> {
            let wide: Vec<u16> =
                format!("Local\\{name}").encode_utf16().chain(std::iter::once(0)).collect();
            // SAFETY: `wide` is a NUL-terminated UTF-16 string that outlives the call.
            let handle = unsafe {
                CreateMutexExW(std::ptr::null(), wide.as_ptr(), 0, SYNCHRONIZE | MUTEX_MODIFY_STATE)
            };
            if handle.is_null() {
                return Err(LockError::Os(std::io::Error::last_os_error()));
            }
            let millis = u32::try_from(wait.as_millis()).unwrap_or(u32::MAX - 1).min(u32::MAX - 1);
            // SAFETY: `handle` is a mutex handle we own.
            match unsafe { WaitForSingleObject(handle, millis) } {
                WAIT_OBJECT_0 | WAIT_ABANDONED => Ok(Self(handle)),
                other => {
                    let error = if other == WAIT_TIMEOUT {
                        LockError::Busy
                    } else {
                        LockError::Os(std::io::Error::last_os_error())
                    };
                    // SAFETY: closing the handle we opened above; we do not own the mutex.
                    unsafe { CloseHandle(handle) };
                    Err(error)
                }
            }
        }
    }

    impl Drop for NamedLock {
        fn drop(&mut self) {
            // SAFETY: this thread owns the mutex (the type cannot leave its thread).
            unsafe {
                ReleaseMutex(self.0);
                CloseHandle(self.0);
            }
        }
    }
}

/// A short, stable name for a path, for use in lock names (FNV-1a).
pub(crate) fn path_tag(path: &Path) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in path.to_string_lossy().to_lowercase().bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

#[cfg(test)]
pub(crate) fn test_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("rh-core-test-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A stand-in for the model server in tests. It listens on 127.0.0.1 only (IPv4, like
/// llama-server) and answers each request the way `route` says, which lets a test play
/// a server that is healthy, one that goes quiet, and one that sends a byte at a time.
#[cfg(test)]
pub(crate) mod fake_server {
    use std::io::{Read, Write};
    use std::net::{Shutdown, TcpListener, TcpStream};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    pub(crate) enum Reply {
        /// These bytes, and then the connection is closed.
        Bytes(Vec<u8>),
        /// Nothing, with the connection left open.
        Stall,
        /// These bytes one at a time, this far apart.
        Drip(Vec<u8>, Duration),
    }

    fn response_bytes(status: u16, body: &str) -> Vec<u8> {
        format!("HTTP/1.1 {status} Fake\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
            .into_bytes()
    }

    /// A complete answer with this status and body.
    pub(crate) fn response(status: u16, body: &str) -> Reply {
        Reply::Bytes(response_bytes(status, body))
    }

    /// The same answer as [`response`], a byte every `gap`.
    pub(crate) fn dripped(status: u16, body: &str, gap: Duration) -> Reply {
        Reply::Drip(response_bytes(status, body), gap)
    }

    pub(crate) struct FakeServer {
        port: u16,
        requests: Arc<Mutex<Vec<String>>>,
        closed: Arc<AtomicBool>,
    }

    impl FakeServer {
        /// `route` is given the path and the whole head of each request.
        pub(crate) fn start(route: impl Fn(&str, &str) -> Reply + Send + Sync + 'static) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let requests = Arc::new(Mutex::new(Vec::new()));
            let closed = Arc::new(AtomicBool::new(false));
            let route = Arc::new(route);
            let (seen, stop) = (requests.clone(), closed.clone());
            std::thread::spawn(move || {
                for stream in listener.incoming().flatten() {
                    if stop.load(Ordering::SeqCst) {
                        break;
                    }
                    let (route, seen, stop) = (route.clone(), seen.clone(), stop.clone());
                    std::thread::spawn(move || serve(stream, &*route, &seen, &stop));
                }
            });
            Self { port, requests, closed }
        }

        pub(crate) fn port(&self) -> u16 {
            self.port
        }

        /// A config whose model server is this one.
        pub(crate) fn config(&self) -> crate::config::Config {
            let mut cfg = crate::config::Config::default();
            cfg.provider.base_url = format!("http://127.0.0.1:{}/v1", self.port);
            cfg.server.port = self.port;
            cfg
        }

        /// The head of every request so far, in the order they arrived.
        pub(crate) fn requests(&self) -> Vec<String> {
            self.requests.lock().unwrap().clone()
        }
    }

    impl Drop for FakeServer {
        fn drop(&mut self) {
            self.closed.store(true, Ordering::SeqCst);
            // Wakes the thread that waits for the next connection, so that it ends.
            let _ = TcpStream::connect(("127.0.0.1", self.port));
        }
    }

    fn serve(mut stream: TcpStream, route: &dyn Fn(&str, &str) -> Reply, seen: &Mutex<Vec<String>>, stop: &AtomicBool) {
        let _ = stream.set_nodelay(true);
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        // The whole head, in however many pieces it arrives.
        let mut head = Vec::new();
        let mut piece = [0u8; 1024];
        while !head.windows(4).any(|w| w == b"\r\n\r\n") {
            match stream.read(&mut piece) {
                Ok(n) if n > 0 => head.extend_from_slice(&piece[..n]),
                _ => return,
            }
        }
        let head = String::from_utf8_lossy(&head).into_owned();
        let path = head.split_whitespace().nth(1).unwrap_or_default().to_owned();
        seen.lock().unwrap().push(head.clone());
        match route(&path, &head) {
            Reply::Bytes(bytes) => {
                let _ = stream.write_all(&bytes);
                let _ = stream.shutdown(Shutdown::Write);
            }
            Reply::Stall => {}
            Reply::Drip(bytes, gap) => {
                for byte in bytes {
                    if stop.load(Ordering::SeqCst) || stream.write_all(&[byte]).is_err() {
                        return;
                    }
                    std::thread::sleep(gap);
                }
                let _ = stream.shutdown(Shutdown::Write);
            }
        }
        // A stalled connection stays open, and a finished one goes away only after the
        // client has read all of it: either way, wait here for the client to hang up.
        let _ = stream.set_read_timeout(Some(Duration::from_millis(50)));
        let began = Instant::now();
        while !stop.load(Ordering::SeqCst) && began.elapsed() < Duration::from_secs(30) {
            match stream.read(&mut piece) {
                Ok(0) => return,
                Ok(_) => {}
                Err(e) if matches!(e.kind(), std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock) => {}
                Err(_) => return,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::lock::{LockError, NamedLock};
    use super::*;
    use std::sync::mpsc;

    fn lock_name(tag: &str) -> String {
        format!("rh-core-test.{}.{tag}", std::process::id())
    }

    #[test]
    fn named_lock_keeps_a_second_thread_out_until_released() {
        let name = lock_name("exclusive");
        let held = NamedLock::acquire(&name, Duration::from_secs(5)).unwrap();
        let other = name.clone();
        let blocked = std::thread::spawn(move || {
            matches!(NamedLock::acquire(&other, Duration::from_millis(150)), Err(LockError::Busy))
        });
        assert!(blocked.join().unwrap(), "a second thread got the lock while it was held");
        drop(held);
        let other = name.clone();
        let free = std::thread::spawn(move || NamedLock::acquire(&other, Duration::from_secs(5)).is_ok());
        assert!(free.join().unwrap(), "the lock was not released on drop");
    }

    #[test]
    fn named_lock_is_not_left_stale_by_a_holder_that_dies() {
        let name = lock_name("abandoned");
        let other = name.clone();
        // The thread ends while still owning the mutex, as a crashed process would.
        std::thread::spawn(move || {
            std::mem::forget(NamedLock::acquire(&other, Duration::from_secs(5)).unwrap());
        })
        .join()
        .unwrap();
        assert!(NamedLock::acquire(&name, Duration::from_secs(5)).is_ok());
    }

    #[test]
    fn named_lock_serialises_many_threads() {
        let name = lock_name("many");
        let inside = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
        let (tx, rx) = mpsc::channel();
        let threads: Vec<_> = (0..8)
            .map(|_| {
                let (name, inside, tx) = (name.clone(), inside.clone(), tx.clone());
                std::thread::spawn(move || {
                    for _ in 0..20 {
                        let _lock = NamedLock::acquire(&name, Duration::from_secs(30)).unwrap();
                        let now = inside.fetch_add(1, Ordering::SeqCst) + 1;
                        std::thread::yield_now();
                        inside.fetch_sub(1, Ordering::SeqCst);
                        tx.send(now).unwrap();
                    }
                })
            })
            .collect();
        drop(tx);
        for t in threads {
            t.join().unwrap();
        }
        assert!(rx.iter().all(|n| n == 1), "two threads were inside the lock at once");
    }

    #[test]
    fn write_atomic_replaces_and_leaves_no_temp_file() {
        let dir = test_dir("write-atomic");
        let file = dir.join("a.txt");
        write_atomic(&file, b"one").unwrap();
        write_atomic(&file, b"two").unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), b"two");
        let names: Vec<_> =
            std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(names, vec![std::ffi::OsString::from("a.txt")]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn readers_never_see_a_partial_file() {
        let dir = test_dir("atomic-readers");
        let file = dir.join("big.txt");
        let a = vec![b'a'; 300_000];
        let b = vec![b'b'; 200_000];
        write_atomic(&file, &a).unwrap();
        let stop = std::sync::atomic::AtomicBool::new(false);
        let (reads, failures) = std::thread::scope(|s| {
            let readers: Vec<_> = (0..3)
                .map(|_| {
                    s.spawn(|| {
                        let (mut reads, mut failures) = (0u32, 0u32);
                        while !stop.load(Ordering::Relaxed) {
                            match std::fs::read(&file) {
                                Ok(bytes) => {
                                    assert!(bytes == a || bytes == b, "read {} bytes", bytes.len());
                                    reads += 1;
                                }
                                Err(_) => failures += 1,
                            }
                        }
                        (reads, failures)
                    })
                })
                .collect();
            for i in 0..150 {
                write_atomic(&file, if i % 2 == 0 { &b } else { &a }).unwrap();
            }
            stop.store(true, Ordering::Relaxed);
            readers.into_iter().map(|r| r.join().unwrap()).fold((0, 0), |t, r| (t.0 + r.0, t.1 + r.1))
        });
        assert!(reads > 0);
        // A read may be refused for an instant while the rename happens, but it must
        // never succeed with half a file; `Config::load` retries a refused read.
        eprintln!("atomic readers: {reads} whole reads, {failures} refused");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
