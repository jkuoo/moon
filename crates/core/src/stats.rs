//! Task-manager readings for `llamactl stats`: CPU, memory, GPU, the busiest programs,
//! how busy the model server is, and the token tally.
//!
//! The Zeron plugin asks for these every couple of seconds, so every reading is cheap,
//! the slow ones run side by side, and each has its own time limit; a reading that
//! fails or runs out of time comes back as `null` instead of failing the rest.
//!
//! CPU figures are percent of the whole machine (every logical processor), 0 to 100,
//! as Task Manager shows them, measured over [`SAMPLE`].

use std::collections::HashMap;
use std::ffi::c_void;
use std::process::Command;
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::config::Config;
use crate::server::{self, Gpu, Status};
use crate::usage::{self, SessionUsage, Summary};

/// How long CPU use is measured for.
pub const SAMPLE: Duration = Duration::from_millis(250);
/// How many programs the list keeps.
pub const TOP_PROGRAMS: usize = 8;
/// nvidia-smi answers in about 50 ms; one that takes longer than this is stuck.
const GPU_LIMIT: Duration = Duration::from_millis(500);
/// How long the server gets to say whether it is ready, which model it serves and how
/// large its context is, all together. It answers each in a millisecond or two, even
/// while it generates. `llamactl status` allows more; here the next reading is only two
/// seconds away, so a late answer is better given up on.
const PROBE_LIMIT: Duration = Duration::from_millis(600);
/// `/slots` is answered by llama-server's HTTP thread even while it generates.
const SLOTS_LIMIT: Duration = Duration::from_millis(400);
/// The agent's program name, as the process list shows it.
const AGENT_PROCESS: &str = "harness-agent.exe";
const MB: u64 = 1024 * 1024;

#[derive(Debug, Clone, Serialize)]
pub struct Stats {
    pub ok: bool,
    /// When the readings were taken, in milliseconds since 1970 (UTC).
    pub at_ms: u64,
    pub server: ServerStats,
    pub system: System,
    pub gpu: Option<GpuStats>,
    pub processes: Vec<Program>,
    pub usage: Summary,
}

/// Everything `llamactl status` reports, plus how hard the server is working.
#[derive(Debug, Clone, Serialize)]
pub struct ServerStats {
    #[serde(flatten)]
    pub status: Status,
    pub cpu_percent: Option<f64>,
    pub slots_total: Option<u64>,
    pub slots_busy: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct System {
    pub cpu_percent: Option<f64>,
    /// Logical processors.
    pub cpu_cores: u32,
    pub ram_used_mb: Option<u64>,
    pub ram_total_mb: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct GpuStats {
    pub name: String,
    pub used_mb: u64,
    pub total_mb: u64,
    pub util_percent: Option<u64>,
    pub temp_c: Option<u64>,
    pub power_w: Option<f64>,
}

impl GpuStats {
    fn basic(&self) -> Gpu {
        Gpu { name: self.name.clone(), used_mb: self.used_mb, total_mb: self.total_mb }
    }
}

/// All running copies of one program added together.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Program {
    pub name: String,
    pub count: u32,
    pub cpu_percent: f64,
    /// Working set: the memory the program's processes hold in RAM right now.
    pub ram_mb: u64,
}

/// Takes every reading. Takes about [`SAMPLE`] plus a few milliseconds; a model server
/// or an nvidia-smi that does not answer stretches that to [`PROBE_LIMIT`] or so, and
/// no further.
///
/// Nothing is run that would show up in the readings. The one helper program is
/// nvidia-smi; the model server's processes are picked out of the list of all
/// processes that is read here anyway, because asking `tasklist` for them wakes
/// Windows' management service, which then appears among the busiest programs.
pub fn collect(cfg: &Config) -> Stats {
    let local = cfg.provider.is_local();
    let (probe, gpu, slots, mut usage, sample) = std::thread::scope(|s| {
        let probe = s.spawn(|| server::probe(cfg, PROBE_LIMIT));
        let gpu = s.spawn(gpu_reading);
        let slots = s.spawn(|| if local { read_slots(cfg) } else { None });
        let usage = s.spawn(|| usage::summarize(&usage::read_all(), &usage::today()));
        let sample = sample();
        (
            // A probe that crashed is a server that gave no answer.
            probe.join().unwrap_or_else(|_| server::Probe::nothing()),
            gpu.join().ok().flatten(),
            slots.join().ok().flatten(),
            usage.join().unwrap_or_default(),
            sample,
        )
    });
    let servers = if sample.processes.is_empty() {
        // The list of all processes could not be read (it is never really empty). Ask
        // the slow way rather than report a running server as stopped.
        server::processes()
    } else {
        server_processes(&sample.processes)
    };
    let mut status = server::status_from(cfg, &servers, gpu.as_ref().map(GpuStats::basic), probe);
    if let Some(latest) = usage.latest.as_mut() {
        latest.working = still_working(latest, &sample.processes);
    }
    let server_cpu = status.pid.filter(|_| status.running).and_then(|pid| {
        if status.engine == "strata" {
            // The runtime owner, HTTP service, native engine and optional
            // image reader are separate processes. Ignore unrelated Python.
            let (cpu, bytes) = tree_usage(pid, &sample.processes, &sample.cpu)?;
            status.server_ram_mb = Some(bytes / MB);
            Some(round1(cpu))
        } else {
            sample.processes.iter().zip(&sample.cpu).find(|(p, _)| p.pid == pid).map(|(_, cpu)| round1(*cpu))
        }
    });
    // Slots are only meaningful from a server that has finished loading.
    let slots = slots.or_else(|| {
        let work = &status.telemetry.as_ref()?["work"];
        Some((work["slots_effective"].as_u64()?, work["active"].as_u64()?))
    }).filter(|_| status.healthy);
    let own_name = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.file_name().map(|n| n.to_string_lossy().into_owned()))
        .unwrap_or_else(|| "llamactl.exe".to_owned());
    Stats {
        ok: true,
        at_ms: usage::now_ms(),
        server: ServerStats {
            status,
            cpu_percent: server_cpu,
            slots_total: slots.map(|(total, _)| total),
            slots_busy: slots.map(|(_, busy)| busy),
        },
        system: System {
            cpu_percent: sample.system_cpu,
            cpu_cores: sample.cores,
            ram_used_mb: sample.memory.map(|(used, _)| used / MB),
            ram_total_mb: sample.memory.map(|(_, total)| total / MB),
        },
        gpu,
        processes: top_programs(&sample.processes, &sample.cpu, &own_name, TOP_PROGRAMS),
        usage,
    }
}

/// The running llama-server processes as (pid, memory in KB), the way
/// [`server::status_from`] takes them.
fn server_processes(processes: &[ProcessTimes]) -> Vec<(u32, u64)> {
    processes
        .iter()
        .filter(|p| p.name.eq_ignore_ascii_case(server::PROCESS_NAME))
        .map(|p| (p.pid, p.working_set / 1024))
        .collect()
}

/// Whether the chat this tally belongs to is being worked on right now. The tally says
/// so itself, but an agent that was killed in the middle of a turn never took the mark
/// back, so the agent that wrote it must still be running as well. A pid that belongs
/// to some other program by now does not count. Without a process list to check
/// against (it could not be read) the tally is taken at its word.
fn still_working(latest: &SessionUsage, processes: &[ProcessTimes]) -> bool {
    let agent_runs =
        || processes.iter().any(|p| p.pid == latest.pid && p.name.eq_ignore_ascii_case(AGENT_PROCESS));
    latest.working && (processes.is_empty() || agent_runs())
}

fn round1(x: f64) -> f64 {
    (x * 10.0).round() / 10.0
}

// ----- GPU -----

/// One nvidia-smi call for everything the card reports; `None` when there is no
/// nvidia-smi, it fails, or it does not answer within [`GPU_LIMIT`].
fn gpu_reading() -> Option<GpuStats> {
    let mut cmd = Command::new("nvidia-smi");
    cmd.args([
        "--query-gpu=name,memory.used,memory.total,utilization.gpu,temperature.gpu,power.draw",
        "--format=csv,noheader,nounits",
    ]);
    parse_gpu(&server::output_within(&mut cmd, GPU_LIMIT)?)
}

/// The first card's line of nvidia-smi's CSV answer. Columns that a card cannot
/// report read "[N/A]" and become `None`; the memory columns are required.
fn parse_gpu(text: &str) -> Option<GpuStats> {
    // Split from the right, so a comma in the card's name cannot shift the numbers.
    let mut cols: Vec<&str> = text.lines().next()?.rsplitn(6, ',').map(str::trim).collect();
    if cols.len() != 6 {
        return None;
    }
    cols.reverse();
    Some(GpuStats {
        name: cols[0].to_owned(),
        used_mb: cols[1].parse().ok()?,
        total_mb: cols[2].parse().ok()?,
        util_percent: cols[3].parse().ok(),
        temp_c: cols[4].parse().ok(),
        power_w: cols[5].parse().ok().map(round1),
    })
}

// ----- model server slots -----

/// (slots, busy slots) from llama-server's `/slots`, asked with the configured key: a
/// server started with `--api-key` answers this page to nobody else.
fn read_slots(cfg: &Config) -> Option<(u64, u64)> {
    let (code, body) = server::get(cfg, "/slots", Instant::now() + SLOTS_LIMIT)?;
    if code != 200 {
        return None;
    }
    count_slots(&body)
}

fn count_slots(body: &str) -> Option<(u64, u64)> {
    let json: serde_json::Value = serde_json::from_str(body).ok()?;
    let slots = json.as_array()?;
    let busy = slots.iter().filter(|slot| slot["is_processing"].as_bool() == Some(true)).count();
    Some((slots.len() as u64, busy as u64))
}

// ----- CPU, memory and processes -----

/// One process as seen in one snapshot.
#[derive(Debug, Clone, PartialEq)]
struct ProcessTimes {
    pid: u32,
    parent: u32,
    /// When the process started; with the pid it tells a process from a later one
    /// that got the same pid.
    created: i64,
    name: String,
    /// User plus kernel time so far, in 100 ns units.
    cpu: u64,
    working_set: u64,
}

fn tree_usage(pid: u32, processes: &[ProcessTimes], loads: &[f64]) -> Option<(f64, u64)> {
    let root = processes.iter().find(|p| p.pid == pid)?;
    let mut tree = std::collections::HashMap::from([(pid, root.created)]);
    loop {
        let count = tree.len();
        for p in processes {
            if tree.get(&p.parent).is_some_and(|created| *created <= p.created) {
                tree.insert(p.pid, p.created);
            }
        }
        if count == tree.len() { break; }
    }
    Some(processes.iter().zip(loads).filter(|(p, _)| tree.contains_key(&p.pid))
        .fold((0.0, 0), |(cpu, bytes), (p, load)| (cpu + *load, bytes + p.working_set)))
}

struct Sample {
    system_cpu: Option<f64>,
    cores: u32,
    /// (used, total) bytes of RAM.
    memory: Option<(u64, u64)>,
    /// The processes at the end of the sample...
    processes: Vec<ProcessTimes>,
    /// ...and the CPU percent each used during it.
    cpu: Vec<f64>,
}

/// Looks at the processor and the processes twice, [`SAMPLE`] apart.
fn sample() -> Sample {
    let cores = win::logical_processors();
    let first = (win::system_times(), win::processes(), Instant::now());
    std::thread::sleep(SAMPLE);
    let second = (win::system_times(), win::processes(), Instant::now());
    let system_cpu = first.0.zip(second.0).and_then(|(a, b)| busy_percent(a, b)).map(round1);
    let (processes, cpu) = match (first.1, second.1) {
        (Some(before), Some(after)) => {
            let capacity = second.2.duration_since(first.2).as_nanos() as f64 / 100.0 * f64::from(cores);
            let cpu = process_cpu(&before, &after, capacity);
            (after, cpu)
        }
        _ => (Vec::new(), Vec::new()),
    };
    Sample { system_cpu, cores, memory: win::memory(), processes, cpu }
}

/// Idle, kernel and user time of all processors together, in 100 ns units; kernel
/// time includes idle time.
#[derive(Debug, Clone, Copy, PartialEq)]
struct SystemTimes {
    idle: u64,
    kernel: u64,
    user: u64,
}

/// Percent of the time between two readings that the processors were not idle.
fn busy_percent(a: SystemTimes, b: SystemTimes) -> Option<f64> {
    let total = (b.kernel + b.user).checked_sub(a.kernel + a.user)?;
    let idle = b.idle.checked_sub(a.idle)?;
    if total == 0 {
        return None;
    }
    Some((total.saturating_sub(idle) as f64 / total as f64 * 100.0).clamp(0.0, 100.0))
}

/// The CPU percent each process in `after` used since `before`. `capacity` is what
/// all processors together could have done in the interval, in 100 ns units. A
/// process that started in between used all of its time in the interval.
fn process_cpu(before: &[ProcessTimes], after: &[ProcessTimes], capacity: f64) -> Vec<f64> {
    let earlier: HashMap<(u32, i64), u64> = before.iter().map(|p| ((p.pid, p.created), p.cpu)).collect();
    after
        .iter()
        .map(|p| {
            let used = p.cpu.saturating_sub(earlier.get(&(p.pid, p.created)).copied().unwrap_or(0));
            if capacity > 0.0 { (used as f64 / capacity * 100.0).clamp(0.0, 100.0) } else { 0.0 }
        })
        .collect()
}

/// Processes grouped by program name (ignoring case), the busiest `n` first, by CPU
/// and then by memory. The idle process and the program named `skip` are left out.
fn top_programs(processes: &[ProcessTimes], cpu: &[f64], skip: &str, n: usize) -> Vec<Program> {
    let mut groups: HashMap<String, (Program, f64)> = HashMap::new();
    for (p, cpu) in processes.iter().zip(cpu) {
        if p.pid == 0 || p.name.is_empty() || p.name.eq_ignore_ascii_case(skip) {
            continue;
        }
        let (program, total_cpu) = groups.entry(p.name.to_lowercase()).or_insert_with(|| {
            (Program { name: p.name.clone(), count: 0, cpu_percent: 0.0, ram_mb: 0 }, 0.0)
        });
        program.count += 1;
        program.ram_mb += p.working_set;
        *total_cpu += cpu;
    }
    let mut programs: Vec<Program> = groups
        .into_values()
        .map(|(mut program, cpu)| {
            program.cpu_percent = round1(cpu.min(100.0));
            program.ram_mb /= MB;
            program
        })
        .collect();
    programs.sort_by(|a, b| {
        b.cpu_percent
            .total_cmp(&a.cpu_percent)
            .then(b.ram_mb.cmp(&a.ram_mb))
            .then_with(|| a.name.cmp(&b.name))
    });
    programs.truncate(n);
    programs
}

/// The Win32 and NT calls behind the readings. They ask the kernel directly, so no
/// helper program runs and every process is seen, protected ones included, without
/// opening any of them.
mod win {
    use super::{ProcessTimes, SystemTimes, c_void};

    const SYSTEM_PROCESS_INFORMATION: u32 = 5;
    const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC000_0004_u32 as i32;
    const ALL_PROCESSOR_GROUPS: u16 = 0xFFFF;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct UnicodeString {
        /// Length of the text in bytes.
        length: u16,
        _maximum_length: u16,
        buffer: *const u16,
    }

    /// The start of `SYSTEM_PROCESS_INFORMATION`, as far as the working set. Each
    /// entry is followed by per-thread records, which are skipped.
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct ProcessEntry {
        next_entry_offset: u32,
        _number_of_threads: u32,
        _working_set_private_size: i64,
        _hard_fault_count: u32,
        _number_of_threads_high_watermark: u32,
        _cycle_time: u64,
        create_time: i64,
        user_time: i64,
        kernel_time: i64,
        image_name: UnicodeString,
        _base_priority: i32,
        unique_process_id: usize,
        inherited_from_unique_process_id: usize,
        _handle_count: u32,
        _session_id: u32,
        _unique_process_key: usize,
        _peak_virtual_size: usize,
        _virtual_size: usize,
        _page_fault_count: u32,
        _peak_working_set_size: usize,
        working_set_size: usize,
    }

    // The layout Windows uses on 64-bit; a mistake here would read the wrong numbers.
    #[cfg(target_pointer_width = "64")]
    const _: () = {
        assert!(std::mem::offset_of!(ProcessEntry, user_time) == 40);
        assert!(std::mem::offset_of!(ProcessEntry, image_name) == 56);
        assert!(std::mem::offset_of!(ProcessEntry, unique_process_id) == 80);
        assert!(std::mem::offset_of!(ProcessEntry, working_set_size) == 144);
    };

    #[repr(C)]
    struct MemoryStatus {
        length: u32,
        _memory_load: u32,
        total_phys: u64,
        avail_phys: u64,
        _total_page_file: u64,
        _avail_page_file: u64,
        _total_virtual: u64,
        _avail_virtual: u64,
        _avail_extended_virtual: u64,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        /// The three FILETIMEs are written as little-endian 64-bit counts.
        fn GetSystemTimes(idle: *mut u64, kernel: *mut u64, user: *mut u64) -> i32;
        fn GlobalMemoryStatusEx(status: *mut MemoryStatus) -> i32;
        fn GetActiveProcessorCount(group: u16) -> u32;
    }

    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn NtQuerySystemInformation(class: u32, info: *mut c_void, length: u32, returned: *mut u32) -> i32;
    }

    pub(super) fn logical_processors() -> u32 {
        // SAFETY: no pointers involved.
        let n = unsafe { GetActiveProcessorCount(ALL_PROCESSOR_GROUPS) };
        if n > 0 { n } else { std::thread::available_parallelism().map_or(1, |n| n.get() as u32) }
    }

    pub(super) fn system_times() -> Option<SystemTimes> {
        let (mut idle, mut kernel, mut user) = (0u64, 0u64, 0u64);
        // SAFETY: three valid out-pointers to 8-byte values, which FILETIME fits.
        let ok = unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) };
        (ok != 0).then_some(SystemTimes { idle, kernel, user })
    }

    /// (used, total) bytes of physical memory; "used" is what is not available, as
    /// Task Manager's "In use" counts it.
    pub(super) fn memory() -> Option<(u64, u64)> {
        let mut status = MemoryStatus {
            length: std::mem::size_of::<MemoryStatus>() as u32,
            _memory_load: 0,
            total_phys: 0,
            avail_phys: 0,
            _total_page_file: 0,
            _avail_page_file: 0,
            _total_virtual: 0,
            _avail_virtual: 0,
            _avail_extended_virtual: 0,
        };
        // SAFETY: `status` is a MEMORYSTATUSEX with its length set, as the call requires.
        let ok = unsafe { GlobalMemoryStatusEx(&mut status) };
        (ok != 0 && status.total_phys > 0)
            .then(|| (status.total_phys.saturating_sub(status.avail_phys), status.total_phys))
    }

    /// Every process on the PC, in one call.
    pub(super) fn processes() -> Option<Vec<ProcessTimes>> {
        // Room for a few hundred processes and their threads; grown when Windows asks.
        let mut buffer = vec![0u64; 1 << 17];
        for _ in 0..4 {
            let capacity = buffer.len() * 8;
            let mut needed = 0u32;
            // SAFETY: the buffer is ours, u64-aligned, and `capacity` bytes long.
            let status = unsafe {
                NtQuerySystemInformation(
                    SYSTEM_PROCESS_INFORMATION,
                    buffer.as_mut_ptr().cast(),
                    u32::try_from(capacity).ok()?,
                    &mut needed,
                )
            };
            if status == STATUS_INFO_LENGTH_MISMATCH {
                // The list grows between the two calls; leave room for that.
                let bytes = (needed as usize).max(capacity) * 3 / 2;
                buffer = vec![0u64; bytes.div_ceil(8)];
                continue;
            }
            if status < 0 {
                return None;
            }
            // SAFETY: the same buffer, viewed as the bytes Windows wrote into it.
            let bytes = unsafe { std::slice::from_raw_parts(buffer.as_ptr().cast::<u8>(), capacity) };
            return Some(parse(bytes));
        }
        None
    }

    /// Walks the chain of entries. Every offset and every name is checked to lie
    /// inside `bytes` before it is read.
    fn parse(bytes: &[u8]) -> Vec<ProcessTimes> {
        let base = bytes.as_ptr() as usize;
        let mut list = Vec::new();
        let mut offset = 0usize;
        while offset + std::mem::size_of::<ProcessEntry>() <= bytes.len() {
            // SAFETY: in bounds (checked above); every bit pattern is a valid
            // ProcessEntry, and the read does not need alignment.
            let entry = unsafe { std::ptr::read_unaligned(bytes[offset..].as_ptr().cast::<ProcessEntry>()) };
            let name = entry.image_name;
            let start = (name.buffer as usize).wrapping_sub(base);
            let end = start.wrapping_add(usize::from(name.length));
            let name = if !name.buffer.is_null() && start <= end && end <= bytes.len() {
                let units: Vec<u16> =
                    bytes[start..end].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
                String::from_utf16_lossy(&units)
            } else {
                String::new()
            };
            list.push(ProcessTimes {
                parent: u32::try_from(entry.inherited_from_unique_process_id).unwrap_or(u32::MAX),
                pid: u32::try_from(entry.unique_process_id).unwrap_or(u32::MAX),
                created: entry.create_time,
                name,
                cpu: (entry.user_time.max(0) as u64).saturating_add(entry.kernel_time.max(0) as u64),
                working_set: entry.working_set_size as u64,
            });
            if entry.next_entry_offset == 0 {
                break;
            }
            offset += entry.next_entry_offset as usize;
        }
        list
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake_server::{self, FakeServer, Reply};

    fn proc(pid: u32, created: i64, name: &str, cpu: u64, working_set: u64) -> ProcessTimes {
        ProcessTimes { pid, parent: 0, created, name: name.to_owned(), cpu, working_set }
    }

    #[test]
    fn strata_counts_only_the_owned_process_tree_in_any_order() {
        let p = [
            ProcessTimes { parent: 2, ..proc(3, 13, "strata.exe", 0, 400 * MB) },
            ProcessTimes { parent: 1, ..proc(2, 12, "python.exe", 0, 80 * MB) },
            proc(1, 10, "python.exe", 0, 10 * MB),
            proc(7, 11, "python.exe", 0, 100 * MB),
            ProcessTimes { parent: 1, ..proc(8, 5, "other.exe", 0, 60 * MB) },
        ];
        assert_eq!(tree_usage(1, &p, &[5., 2., 1., 9., 10.]), Some((8., 490 * MB)));
    }

    #[test]
    fn nvidia_smi_output_is_parsed() {
        let gpu = parse_gpu("NVIDIA GeForce RTX 5080, 15607, 16303, 37, 51, 142.53\n").unwrap();
        assert_eq!(
            gpu,
            GpuStats {
                name: "NVIDIA GeForce RTX 5080".into(),
                used_mb: 15607,
                total_mb: 16303,
                util_percent: Some(37),
                temp_c: Some(51),
                power_w: Some(142.5),
            }
        );
        // Only the first card is reported.
        assert_eq!(parse_gpu("A, 1, 2, 3, 4, 5\nB, 6, 7, 8, 9, 10").unwrap().name, "A");
    }

    #[test]
    fn columns_a_card_cannot_report_are_null() {
        let gpu = parse_gpu("Tesla, T4, 100, 15360, [N/A], 40, [N/A]").unwrap();
        assert_eq!(gpu.name, "Tesla, T4");
        assert_eq!((gpu.used_mb, gpu.total_mb), (100, 15360));
        assert_eq!((gpu.util_percent, gpu.temp_c, gpu.power_w), (None, Some(40), None));
        // Without memory figures there is nothing to show.
        assert_eq!(parse_gpu("X, [N/A], [N/A], 1, 2, 3"), None);
        assert_eq!(parse_gpu("NVIDIA-SMI has failed because it couldn't communicate"), None);
        assert_eq!(parse_gpu(""), None);
    }

    #[test]
    fn busy_slots_are_counted() {
        let body = r#"[{"id":0,"is_processing":true},{"id":1,"is_processing":false},{"id":2}]"#;
        assert_eq!(count_slots(body), Some((3, 1)));
        assert_eq!(count_slots("[]"), Some((0, 0)));
        assert_eq!(count_slots(r#"{"error":"slots disabled"}"#), None);
        assert_eq!(count_slots("not json"), None);
    }

    const SLOTS: &str =
        r#"[{"id":0,"is_processing":true},{"id":1,"is_processing":true},{"id":2,"is_processing":false}]"#;

    #[test]
    fn slots_are_read_from_the_server() {
        let server = FakeServer::start(|_, _| fake_server::response(200, SLOTS));
        assert_eq!(read_slots(&server.config()), Some((3, 2)));
        let requests = server.requests();
        assert_eq!(requests.len(), 1);
        assert!(requests[0].starts_with("GET /slots "), "{requests:?}");
    }

    #[test]
    fn slots_of_a_server_with_a_key_are_asked_for_with_that_key() {
        // What llama-server does when started with `--api-key sk-local-123`.
        let server = FakeServer::start(|_, head| {
            if head.contains("\r\nAuthorization: Bearer sk-local-123\r\n") {
                fake_server::response(200, SLOTS)
            } else {
                fake_server::response(401, r#"{"error":{"message":"Invalid API Key","code":401}}"#)
            }
        });
        let mut cfg = server.config();
        for no_key in ["none", ""] {
            cfg.provider.api_key = no_key.into();
            assert_eq!(read_slots(&cfg), None, "api_key {no_key:?}");
        }
        cfg.provider.api_key = "sk-local-123".into();
        assert_eq!(read_slots(&cfg), Some((3, 2)));
    }

    #[test]
    fn a_server_that_stops_answering_does_not_hold_the_readings_up() {
        let quiet_after_health = FakeServer::start(|path, _| match path {
            "/health" => fake_server::response(200, r#"{"status":"ok"}"#),
            _ => Reply::Stall,
        });
        let dripping = FakeServer::start(|_, _| fake_server::dripped(200, "[]", Duration::from_millis(300)));
        for (server, healthy) in [(&quiet_after_health, true), (&dripping, false)] {
            let began = Instant::now();
            let stats = collect(&server.config());
            let took = began.elapsed();
            // What was answered is reported; the rest is left empty.
            assert_eq!(stats.server.status.healthy, healthy);
            assert_eq!(stats.server.status.model, None);
            assert_eq!((stats.server.slots_total, stats.server.slots_busy), (None, None));
            assert!(stats.system.cpu_cores >= 1 && !stats.processes.is_empty());
            assert!(took < Duration::from_millis(1200), "took {took:?}");
        }
    }

    #[test]
    fn the_model_servers_processes_are_picked_out_of_the_list() {
        let processes = [
            proc(4, 0, "System", 0, 2 * MB),
            proc(100, 0, "llama-server.exe", 0, 18_000 * MB),
            proc(200, 0, "LLAMA-SERVER.EXE", 0, 3 * MB + 512 * 1024),
            proc(300, 0, "llama-server.exe.bak", 0, MB),
            proc(400, 0, "harness-agent.exe", 0, MB),
        ];
        // Memory in KB, as `tasklist` gives it to `llamactl status`.
        assert_eq!(server_processes(&processes), vec![(100, 18_000 * 1024), (200, 3 * 1024 + 512)]);
        assert_eq!(server_processes(&[]), vec![]);
    }

    #[test]
    fn a_chat_is_only_working_while_its_agent_runs() {
        let processes = [
            proc(4, 0, "System", 0, 0),
            proc(500, 0, "Harness-Agent.exe", 0, 0),
            proc(600, 0, "chrome.exe", 0, 0),
        ];
        let tally = |working: bool, pid: u32| SessionUsage { working, pid, ..SessionUsage::default() };
        assert!(still_working(&tally(true, 500), &processes));
        // The agent was killed in the middle of a turn: nothing has its pid...
        assert!(!still_working(&tally(true, 700), &processes));
        // ...or another program has got it since.
        assert!(!still_working(&tally(true, 600), &processes));
        // A turn that ended is not working, whether or not the agent still runs.
        assert!(!still_working(&tally(false, 500), &processes));
        // With no process list there is nothing to check the tally against.
        assert!(still_working(&tally(true, 700), &[]));
        assert!(!still_working(&tally(false, 700), &[]));
    }

    #[test]
    fn processor_busy_time_is_a_percent() {
        let a = SystemTimes { idle: 1000, kernel: 1500, user: 500 };
        let b = SystemTimes { idle: 1750, kernel: 2500, user: 500 };
        // 1000 units passed, 750 of them idle.
        assert_eq!(busy_percent(a, b), Some(25.0));
        assert_eq!(busy_percent(a, a), None);
        assert_eq!(busy_percent(b, a), None);
    }

    #[test]
    fn process_cpu_counts_only_the_interval() {
        let before = [proc(10, 1, "a.exe", 1_000, 0), proc(20, 1, "b.exe", 500, 0)];
        let after = [
            proc(10, 1, "a.exe", 1_500, 0),
            // pid 20 ended and a new process got its pid: all its time is new.
            proc(20, 2, "c.exe", 100, 0),
            proc(30, 3, "d.exe", 50, 0),
        ];
        assert_eq!(process_cpu(&before, &after, 1_000.0), vec![50.0, 10.0, 5.0]);
        assert_eq!(process_cpu(&before, &after, 0.0), vec![0.0, 0.0, 0.0]);
    }

    #[test]
    fn programs_are_grouped_sorted_and_cut() {
        let processes = [
            proc(0, 0, "", 0, 8 * MB),
            proc(4, 0, "System", 0, 2 * MB),
            proc(100, 0, "chrome.exe", 0, 100 * MB),
            proc(101, 0, "Chrome.exe", 0, 50 * MB),
            proc(200, 0, "llama-server.exe", 0, 18_000 * MB),
            proc(300, 0, "llamactl.exe", 0, 5 * MB),
            proc(400, 0, "idle.exe", 0, 1 * MB),
        ];
        let cpu = [90.0, 0.0, 1.25, 2.0, 3.1, 50.0, 0.0];
        let programs = top_programs(&processes, &cpu, "LLAMACTL.EXE", 3);
        assert_eq!(
            programs,
            vec![
                Program { name: "chrome.exe".into(), count: 2, cpu_percent: 3.3, ram_mb: 150 },
                Program { name: "llama-server.exe".into(), count: 1, cpu_percent: 3.1, ram_mb: 18_000 },
                // Equal CPU: the one with more memory first.
                Program { name: "System".into(), count: 1, cpu_percent: 0.0, ram_mb: 2 },
            ]
        );
    }

    #[test]
    fn every_process_is_seen_with_its_name_and_memory() {
        let list = win::processes().expect("the process list");
        let own = list.iter().find(|p| p.pid == std::process::id()).expect("this process");
        let exe = std::env::current_exe().unwrap();
        assert!(own.name.eq_ignore_ascii_case(&exe.file_name().unwrap().to_string_lossy()), "{own:?}");
        assert!(own.working_set > 0 && own.cpu > 0, "{own:?}");
        assert!(list.iter().any(|p| p.pid == 4), "the System process is missing");
        assert!(list.len() > 20);
    }

    #[test]
    fn machine_readings_are_plausible() {
        assert!(win::logical_processors() >= 1);
        let (used, total) = win::memory().unwrap();
        assert!(used > 0 && used <= total);
        let a = win::system_times().unwrap();
        std::thread::sleep(Duration::from_millis(50));
        let b = win::system_times().unwrap();
        let busy = busy_percent(a, b).unwrap();
        assert!((0.0..=100.0).contains(&busy));
    }
}
