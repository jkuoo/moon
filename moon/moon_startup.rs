//! Windows sign-in preference. The Run entry is the source of truth.
use std::path::Path;
use windows_sys::Win32::{
    Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS},
    System::Registry::{
        HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW,
    },
};
use zgx_script::{ScriptHost, Value};

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const NAME: &str = "Moon";

fn command(dir: &Path) -> Option<String> {
    let exe = dir.join("zeron.exe");
    let path = exe.to_str()?;
    let cmd = format!("\"{path}\"");
    (dir.is_absolute() && !path.contains('"') && cmd.encode_utf16().count() < 260).then_some(cmd)
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

// Never overwrite an unrelated program's entry, even if it uses the same name.
fn current(key: &[u16], name: &[u16], cmd: &str) -> Result<bool, &'static str> {
    let mut data = [0u16; 512];
    let mut len = size_of_val(&data) as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            data.as_mut_ptr().cast(),
            &mut len,
        )
    };
    match status {
        ERROR_FILE_NOT_FOUND => Ok(false),
        ERROR_SUCCESS => {
            let end = data.iter().position(|&c| c == 0).unwrap_or(data.len());
            let value = String::from_utf16_lossy(&data[..end]);
            if value.eq_ignore_ascii_case(cmd) {
                Ok(true)
            } else {
                Err("Another startup entry already uses the name Moon.")
            }
        }
        _ => Err("Windows couldn't read Moon's startup setting."),
    }
}

fn setting(key: &str, name: &str, cmd: &str, desired: Option<bool>) -> Result<bool, &'static str> {
    let (key, name) = (wide(key), wide(name));
    let on = current(&key, &name, cmd)?;
    let Some(next) = desired.filter(|v| *v != on) else {
        return Ok(on);
    };
    let status = if next {
        let value = wide(cmd);
        unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                name.as_ptr(),
                REG_SZ,
                value.as_ptr().cast(),
                (value.len() * 2) as u32,
            )
        }
    } else {
        unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr()) }
    };
    if status != ERROR_SUCCESS || current(&key, &name, cmd)? != next {
        return Err("Windows couldn't save Moon's startup setting.");
    }
    Ok(next)
}

pub fn install(host: &ScriptHost) {
    let Some(dir) = crate::moon_update::installed_dir() else {
        return;
    };
    let Some(cmd) = command(&dir) else { return };
    let read = move |desired| {
        let result = setting(RUN, NAME, &cmd, desired);
        Value::record([
            ("available", Value::Bool(true)),
            ("enabled", Value::Bool(result == Ok(true))),
            ("error", Value::from(result.err().unwrap_or(""))),
        ])
    };
    let state = host.shared("moon.startup", read(None));
    host.action("moon.startup_enable", move |value| {
        if crate::plugins::preview::current().is_none()
            && let Value::Bool(on) = value
        {
            state.set(read(Some(on)));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moon_sign_in_quotes_paths_and_requires_an_absolute_install() {
        assert_eq!(
            command(Path::new(r"C:\Moon Test")).unwrap(),
            r#""C:\Moon Test\zeron.exe""#
        );
        assert!(command(Path::new("relative")).is_none());
    }

    #[test]
    fn moon_sign_in_round_trip_outside_the_startup_key() {
        // Use a unique, inert test value. No actual startup entry is registered.
        let name = format!("MoonStartupTest-{}", std::process::id());
        let set = |v| setting("Software", &name, "test command", v);
        assert_eq!(set(None), Ok(false));
        assert_eq!(set(Some(true)), Ok(true));
        assert_eq!(set(None), Ok(true));
        assert_eq!(set(Some(true)), Ok(true));
        assert!(setting("Software", &name, "unrelated", Some(false)).is_err());
        assert_eq!(set(Some(false)), Ok(false));
        assert_eq!(set(None), Ok(false));
    }
}
