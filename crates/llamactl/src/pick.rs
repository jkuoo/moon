//! The Windows open-file dialog, for choosing the server program and model files.
//! The app's plugins cannot show one, so `llamactl pick` does.

use std::ffi::c_void;
use std::path::{Path, PathBuf};

use anyhow::{Result, bail};

type Hwnd = *mut c_void;

#[repr(C)]
struct OpenFileName {
    struct_size: u32,
    owner: Hwnd,
    instance: *mut c_void,
    filter: *const u16,
    custom_filter: *mut u16,
    max_custom_filter: u32,
    filter_index: u32,
    file: *mut u16,
    max_file: u32,
    file_title: *mut u16,
    max_file_title: u32,
    initial_dir: *const u16,
    title: *const u16,
    flags: u32,
    file_offset: u16,
    file_extension: u16,
    default_ext: *const u16,
    cust_data: isize,
    hook: *mut c_void,
    template_name: *const u16,
    reserved: *mut c_void,
    reserved_2: u32,
    flags_ex: u32,
}

const OFN_PATHMUSTEXIST: u32 = 0x0800;
const OFN_FILEMUSTEXIST: u32 = 0x1000;
const OFN_HIDEREADONLY: u32 = 0x0004;
const OFN_NOCHANGEDIR: u32 = 0x0008;
const OFN_EXPLORER: u32 = 0x0008_0000;
const OFN_DONTADDTORECENT: u32 = 0x0200_0000;

const WS_POPUP: u32 = 0x8000_0000;
const WS_VISIBLE: u32 = 0x1000_0000;
const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
const WS_EX_TOPMOST: u32 = 0x0000_0008;
const SM_CXSCREEN: i32 = 0;
const SM_CYSCREEN: i32 = 1;
const COINIT_APARTMENTTHREADED: u32 = 0x2;

#[link(name = "comdlg32")]
unsafe extern "system" {
    fn GetOpenFileNameW(ofn: *mut OpenFileName) -> i32;
    fn CommDlgExtendedError() -> u32;
}

#[link(name = "user32")]
unsafe extern "system" {
    fn CreateWindowExW(
        ex_style: u32,
        class: *const u16,
        name: *const u16,
        style: u32,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        parent: Hwnd,
        menu: *mut c_void,
        instance: *mut c_void,
        param: *mut c_void,
    ) -> Hwnd;
    fn DestroyWindow(hwnd: Hwnd) -> i32;
    fn GetSystemMetrics(index: i32) -> i32;
    fn GetForegroundWindow() -> Hwnd;
    fn GetWindowThreadProcessId(hwnd: Hwnd, pid: *mut u32) -> u32;
    fn AttachThreadInput(attach: u32, to: u32, on: i32) -> i32;
    fn SetForegroundWindow(hwnd: Hwnd) -> i32;
    fn BringWindowToTop(hwnd: Hwnd) -> i32;
    fn SetProcessDPIAware() -> i32;
}

#[repr(C)]
struct ProcessEntry {
    size: u32,
    usage: u32,
    pid: u32,
    heap_id: usize,
    module_id: u32,
    threads: u32,
    parent_pid: u32,
    priority: i32,
    flags: u32,
    exe: [u16; 260],
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct FileTime {
    low: u32,
    high: u32,
}

impl FileTime {
    fn value(self) -> u64 {
        (u64::from(self.high) << 32) | u64::from(self.low)
    }
}

const TH32CS_SNAPPROCESS: u32 = 0x2;
const SYNCHRONIZE: u32 = 0x0010_0000;
const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
const INFINITE: u32 = u32::MAX;
const ERROR_ALREADY_EXISTS: u32 = 183;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetCurrentThreadId() -> u32;
    fn GetCurrentProcessId() -> u32;
    fn GetCurrentProcess() -> *mut c_void;
    fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> *mut c_void;
    fn Process32FirstW(snapshot: *mut c_void, entry: *mut ProcessEntry) -> i32;
    fn Process32NextW(snapshot: *mut c_void, entry: *mut ProcessEntry) -> i32;
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
    fn GetProcessTimes(p: *mut c_void, created: *mut FileTime, exited: *mut FileTime, kernel: *mut FileTime, user: *mut FileTime) -> i32;
    fn WaitForSingleObject(handle: *mut c_void, millis: u32) -> u32;
    fn CloseHandle(handle: *mut c_void) -> i32;
    fn CreateMutexW(attributes: *const c_void, owned: i32, name: *const u16) -> *mut c_void;
    fn GetLastError() -> u32;
}

/// The pid of the program that started this one, from the process list.
pub fn parent_pid() -> Option<u32> {
    // SAFETY: the snapshot handle is checked and closed; `entry` is sized as the API asks.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot.is_null() || snapshot as isize == -1 {
            return None;
        }
        let me = GetCurrentProcessId();
        let mut entry: ProcessEntry = std::mem::zeroed();
        entry.size = std::mem::size_of::<ProcessEntry>() as u32;
        let mut found = None;
        let mut more = Process32FirstW(snapshot, &mut entry) != 0;
        while more {
            if entry.pid == me {
                found = Some(entry.parent_pid);
                break;
            }
            more = Process32NextW(snapshot, &mut entry) != 0;
        }
        CloseHandle(snapshot);
        found
    }
}

fn created_at(process: *mut c_void) -> Option<u64> {
    let (mut created, mut other) = (FileTime::default(), [FileTime::default(); 3]);
    let [a, b, c] = &mut other;
    // SAFETY: `process` is a handle with query rights; the four out-pointers are valid.
    (unsafe { GetProcessTimes(process, &mut created, a, b, c) } != 0).then(|| created.value())
}

/// Ends this program when the one that started it goes away, so an open dialog
/// nobody is waiting for does not stay on screen. Nothing happens if the starter
/// can't be found or watched.
fn end_with_parent() {
    let Some(parent) = parent_pid() else { return };
    // SAFETY: the handle is checked before use and kept by the watching thread.
    let handle = unsafe { OpenProcess(SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION, 0, parent) };
    if handle.is_null() {
        std::process::exit(2);
    }
    // A starter that has already gone may have left its pid to a newer program.
    // SAFETY: GetCurrentProcess returns a pseudo-handle that needs no closing.
    let mine = created_at(unsafe { GetCurrentProcess() });
    if let (Some(theirs), Some(mine)) = (created_at(handle), mine) {
        if theirs > mine {
            std::process::exit(2);
        }
    }
    let handle = handle as usize;
    std::thread::spawn(move || {
        // SAFETY: the handle stays open for as long as this thread waits on it.
        unsafe { WaitForSingleObject(handle as *mut c_void, INFINITE) };
        std::process::exit(2);
    });
}

/// Held while a dialog is open; a second `llamactl pick` is refused instead of
/// opening another dialog. Windows lets it go when this program ends.
pub struct OneDialog(*mut c_void);

impl OneDialog {
    pub fn claim() -> Result<Self> {
        let name = wide("Local\\RustHarness.llamactl.pick");
        // SAFETY: `name` is NUL-terminated and outlives the call.
        let (handle, error) = unsafe { (CreateMutexW(std::ptr::null(), 0, name.as_ptr()), GetLastError()) };
        if handle.is_null() {
            bail!("the file dialog could not be opened (error {error})");
        }
        if error == ERROR_ALREADY_EXISTS {
            // SAFETY: closing the handle opened above.
            unsafe { CloseHandle(handle) };
            bail!("A file dialog is already open. Choose a file there, or close it, first.");
        }
        Ok(Self(handle))
    }
}

impl Drop for OneDialog {
    fn drop(&mut self) {
        // SAFETY: closing the handle this value owns.
        unsafe { CloseHandle(self.0) };
    }
}

#[link(name = "ole32")]
unsafe extern "system" {
    fn CoInitializeEx(reserved: *mut c_void, flags: u32) -> i32;
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// What is being chosen: the dialog's title and the kinds of file it lists.
pub fn kind(what: &str) -> Option<(&'static str, &'static [(&'static str, &'static str)])> {
    Some(match what {
        "server" => (
            "Choose llama-server.exe or Strata Terminal's strata.py",
            &[("Inference engines", "llama-server.exe;strata.py;strata.cmd"), ("Programs (*.exe)", "*.exe")],
        ),
        "model" => ("Choose the model file", &[("Model files", "*.gguf;*.strata;*.json")]),
        "mmproj" => (
            "Choose the image file for the model (mmproj .gguf)",
            &[("Image files (*mmproj*.gguf)", "*mmproj*.gguf"), ("All model files (*.gguf)", "*.gguf")],
        ),
        _ => return None,
    })
}

/// A small window of our own, in front of everything, for the dialog to belong to.
/// A program started without a window would otherwise open the dialog behind the app.
struct Owner(Hwnd);

impl Owner {
    fn new() -> Self {
        let class = wide("STATIC");
        let name = wide("");
        // SAFETY: plain Win32 calls with valid NUL-terminated strings; a null result is handled.
        unsafe {
            let (w, h) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
                class.as_ptr(),
                name.as_ptr(),
                WS_POPUP | WS_VISIBLE,
                w / 2,
                h / 3,
                0,
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            if !hwnd.is_null() {
                // Windows lets a program take the foreground only while it shares input
                // with the program that has it; join that for a moment.
                let front = GetForegroundWindow();
                let theirs = if front.is_null() { 0 } else { GetWindowThreadProcessId(front, std::ptr::null_mut()) };
                let ours = GetCurrentThreadId();
                let joined = theirs != 0 && theirs != ours && AttachThreadInput(ours, theirs, 1) != 0;
                BringWindowToTop(hwnd);
                SetForegroundWindow(hwnd);
                if joined {
                    AttachThreadInput(ours, theirs, 0);
                }
            }
            Owner(hwnd)
        }
    }
}

impl Drop for Owner {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: the window was made by this thread above.
            unsafe { DestroyWindow(self.0) };
        }
    }
}

/// Shows the open-file dialog. `None` when the person cancels it.
pub fn pick(what: &str, start_in: Option<&Path>) -> Result<Option<PathBuf>> {
    let Some((title, filters)) = kind(what) else {
        bail!("pick what? Use: llamactl pick server | model | mmproj");
    };
    let mut filter: Vec<u16> = Vec::new();
    for (name, pattern) in filters {
        filter.extend(name.encode_utf16().chain(std::iter::once(0)));
        filter.extend(pattern.encode_utf16().chain(std::iter::once(0)));
    }
    filter.push(0);
    let title = wide(title);
    let start = start_in.filter(|d| d.is_dir()).map(|d| wide(&d.to_string_lossy()));
    let mut file = vec![0u16; 32768];
    let _one = OneDialog::claim()?;
    end_with_parent();

    // SAFETY: COM must be set up on this thread for the dialog; a second call is harmless.
    unsafe {
        SetProcessDPIAware();
        CoInitializeEx(std::ptr::null_mut(), COINIT_APARTMENTTHREADED);
    }
    let owner = Owner::new();
    let mut ofn = OpenFileName {
        struct_size: std::mem::size_of::<OpenFileName>() as u32,
        owner: owner.0,
        instance: std::ptr::null_mut(),
        filter: filter.as_ptr(),
        custom_filter: std::ptr::null_mut(),
        max_custom_filter: 0,
        filter_index: 1,
        file: file.as_mut_ptr(),
        max_file: file.len() as u32,
        file_title: std::ptr::null_mut(),
        max_file_title: 0,
        initial_dir: start.as_ref().map_or(std::ptr::null(), |s| s.as_ptr()),
        title: title.as_ptr(),
        flags: OFN_EXPLORER
            | OFN_PATHMUSTEXIST
            | OFN_FILEMUSTEXIST
            | OFN_HIDEREADONLY
            | OFN_NOCHANGEDIR
            | OFN_DONTADDTORECENT,
        file_offset: 0,
        file_extension: 0,
        default_ext: std::ptr::null(),
        cust_data: 0,
        hook: std::ptr::null_mut(),
        template_name: std::ptr::null(),
        reserved: std::ptr::null_mut(),
        reserved_2: 0,
        flags_ex: 0,
    };
    // SAFETY: every pointer in `ofn` points at a buffer that lives until after the call.
    let chosen = unsafe { GetOpenFileNameW(&mut ofn) } != 0;
    drop(owner);
    if !chosen {
        // SAFETY: no arguments.
        let code = unsafe { CommDlgExtendedError() };
        if code != 0 {
            bail!("the file dialog could not be shown (error {code:#x})");
        }
        return Ok(None);
    }
    let len = file.iter().position(|&c| c == 0).unwrap_or(file.len());
    Ok(Some(PathBuf::from(String::from_utf16_lossy(&file[..len]))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_one_dialog_at_a_time() {
        let first = OneDialog::claim().unwrap();
        let second = OneDialog::claim().err().expect("a second dialog was allowed");
        assert!(second.to_string().contains("already open"), "{second}");
        drop(first);
        assert!(OneDialog::claim().is_ok(), "the claim was not let go");
    }

    #[test]
    fn the_parent_is_found() {
        // Some program (cargo's test runner) started this one.
        assert!(parent_pid().is_some_and(|p| p != 0));
    }
}
