//! Windows stdio MCP server. Each request needs an independent, local
//! confirmation. No background listener, saved captures or clipboard access.
use crate::{Result, V, bail, json, word};
use std::io::{self, BufRead, Write};

#[derive(Debug, PartialEq)]
enum Action {
    View,
    Click(i32, i32),
    Type(String),
    Key(String),
    Scroll(i32),
}
fn parse(name: &str, p: &V) -> Result<Action> {
    let coord = |key: &str| -> Result<i32> {
        match p[key].as_i64() {
            Some(n @ 0..=16384) => Ok(n as i32),
            _ => bail!("Invalid window coordinate"),
        }
    };
    Ok(match name {
        "window_image" => Action::View,
        "click" => Action::Click(coord("x")?, coord("y")?),
        "type_text" => {
            let text = word(p, "text");
            if text.is_empty()
                || text.chars().count() > 256
                || text.chars().any(|c| {
                    c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
                })
            {
                bail!("Use a short single line of plain text")
            }
            Action::Type(text.to_string())
        }
        "key" => match word(p, "key") {
            k @ ("Tab" | "Enter" | "Escape" | "Up" | "Down" | "Left" | "Right" | "Backspace") => {
                Action::Key(k.to_owned())
            }
            _ => bail!("Unsupported key"),
        },
        "scroll" => match p["steps"].as_i64() {
            Some(n @ -8..=8) if n != 0 => Action::Scroll(n as i32),
            _ => bail!("Use 1 to 8 steps, negative for down"),
        },
        _ => bail!("Unknown tool"),
    })
}
fn catalog() -> V {
    let tool = |name: &str, description: &str, properties: V, required: &[&str]| json!({"name":name,"description":description,"inputSchema":{"type":"object","properties":properties,"required":required,"additionalProperties":false}});
    json!({"tools":[
        tool("window_image","Ask to share an image of the foreground window with this model. Check the window before every action.",json!({}),&[]),
        tool("click","Left click within the window last shared. Coordinates in original image pixels.",json!({"x":{"type":"integer"},"y":{"type":"integer"}}),&["x","y"]),
        tool("type_text","Type a short line into the focused control. Never provide secrets.",json!({"text":{"type":"string","maxLength":256}}),&["text"]),
        tool("key","Press one navigation key.",json!({"key":{"type":"string","enum":["Tab","Enter","Escape","Up","Down","Left","Right","Backspace"]}}),&["key"]),
        tool("scroll","Scroll at the current pointer. Positive is up.",json!({"steps":{"type":"integer","minimum":-8,"maximum":8}}),&["steps"])
    ]})
}
fn response(req: &V, mut run: impl FnMut(Action) -> Result<V>) -> Option<V> {
    let id = req.get("id")?;
    let params = &req["params"];
    let result = match word(req, "method") {
        "initialize" => {
            let version = match word(params, "protocolVersion") {
                v @ ("2024-11-05" | "2025-03-26" | "2025-06-18" | "2025-11-25") => v,
                _ => "2025-06-18",
            };
            json!({"protocolVersion":version,"capabilities":{"tools":{}},"serverInfo":{"name":"moon-computer","version":env!("CARGO_PKG_VERSION")}})
        }
        "ping" => json!({}),
        "tools/list" => catalog(),
        "tools/call" => {
            match parse(word(params, "name"), &params["arguments"]).and_then(&mut run) {
                Ok(content) => json!({"content":[content]}),
                Err(e) => json!({"isError":true,"content":[{"type":"text","text":e.to_string()}]}),
            }
        }
        _ => {
            return Some(
                json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Unknown method"}}),
            );
        }
    };
    Some(json!({"jsonrpc":"2.0","id":id,"result":result}))
}

pub fn serve() -> Result<()> {
    #[cfg(windows)]
    let mut desktop = windows::Desktop::default();
    for input in io::stdin().lock().lines() {
        let input = input?;
        let Ok(req) = serde_json::from_str::<V>(&input) else {
            continue;
        };
        let reply = response(&req, |action| {
            #[cfg(windows)]
            return desktop.act(action);
            #[cfg(not(windows))]
            {
                let _ = action;
                bail!("Computer use requires Windows")
            }
        });
        if let Some(reply) = reply {
            let mut out = io::stdout().lock();
            writeln!(out, "{reply}")?;
            out.flush()?;
        }
    }
    Ok(())
}

#[cfg(windows)]
mod windows {
    use super::*;
    use base64::prelude::*;
    use std::ptr::null_mut;
    use windows_sys::Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        Storage::Xps::PrintWindow,
        UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    };

    #[derive(Default)]
    pub(super) struct Desktop {
        last: Option<(usize, u32, i32, i32)>,
        disabled: bool,
    }
    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain([0]).collect()
    }
    fn foreground() -> Result<(HWND, u32, RECT)> {
        let mut rect = RECT::default();
        let mut pid = 0;
        // All pointers reference initialized storage for the duration of the calls.
        unsafe {
            let h = GetForegroundWindow();
            if h.is_null()
                || IsWindowVisible(h) == 0
                || IsIconic(h) != 0
                || GetWindowRect(h, &mut rect) == 0
                || GetWindowThreadProcessId(h, &mut pid) == 0
                || pid == std::process::id()
            {
                bail!("Choose a visible foreground window")
            }
            Ok((h, pid, rect))
        }
    }
    impl Desktop {
        pub(super) fn act(&mut self, a: Action) -> Result<V> {
            if self.disabled {
                bail!("Computer control stopped. Restart the MCP server to resume.")
            }
            let (hw, pid, rect) = foreground()?;
            let (w, h) = (rect.right - rect.left, rect.bottom - rect.top);
            let key = (hw as usize, pid, w, h);
            if w <= 0 || h <= 0 || i64::from(w) * i64::from(h) > 10_000_000 {
                bail!("Resize the window first.")
            }
            if a != Action::View && self.last != Some(key) {
                bail!("First share the current window.")
            }
            let mut title = [0u16; 161];
            let len = unsafe { GetWindowTextW(hw, title.as_mut_ptr(), 161) } as usize;
            let title = String::from_utf16_lossy(&title[..len]);
            let what=match &a {
                Action::View=>"Share a screenshot of this entire window with the connected AI provider. Check for private information.".into(),
                Action::Click(x,y)=>format!("Click at ({x}, {y}) within the window."),
                Action::Scroll(n)=>format!("Scroll {n} steps at the pointer."),
                Action::Type(s)=>format!("Type the following text into the focused control\n\n{s:?}"),
                Action::Key(k)=>format!("Press {k}."),
            };
            let message = wide(&format!(
                "Window  {title:?}  (PID {pid})\n\n{what}\n\nYes allows this request once. No denies. Cancel stops this server's computer controls."
            ));
            let choice = unsafe {
                MessageBoxW(
                    null_mut(),
                    message.as_ptr(),
                    wide("Moon · Computer use").as_ptr(),
                    MB_ICONWARNING | MB_YESNOCANCEL | MB_DEFBUTTON2 | MB_TOPMOST | MB_SETFOREGROUND,
                )
            };
            if choice != IDYES {
                self.disabled = choice != IDNO;
                self.last = None;
                bail!("User declined. Stop and wait for user instructions.")
            }
            let (focus, process, r) = foreground()?;
            if (focus, process, r.left, r.top, r.right, r.bottom)
                != (hw, pid, rect.left, rect.top, rect.right, rect.bottom)
            {
                bail!("Focus or bounds changed. No action taken.")
            }
            if a == Action::View {
                let png = capture(hw, w, h)?;
                self.last = Some(key);
                return Ok(
                    json!({"type":"image","mimeType":"image/png","data":BASE64_STANDARD.encode(png)}),
                );
            }
            // An image authorizes at most one separately confirmed action.
            self.last = None;
            let mut inputs = Vec::new();
            let keyboard = |vk: u16, scan: u16, flags: u32| INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: vk,
                        wScan: scan,
                        dwFlags: flags,
                        ..Default::default()
                    },
                },
            };
            let mouse = |flags: u32, data: u32| INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dwFlags: flags,
                        mouseData: data,
                        ..Default::default()
                    },
                },
            };
            // Check the target again immediately before a single SendInput batch.
            unsafe {
                if [VK_CONTROL, VK_MENU, VK_SHIFT, VK_LWIN, VK_RWIN]
                    .iter()
                    .any(|v| GetAsyncKeyState(*v as i32) < 0)
                {
                    bail!("Release modifier keys first")
                }
                match a {
                    Action::Type(s) => {
                        for c in s.encode_utf16() {
                            inputs.push(keyboard(0, c, KEYEVENTF_UNICODE));
                            inputs.push(keyboard(0, c, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP));
                        }
                    }
                    Action::Key(k) => {
                        let key = match k.as_str() {
                            "Enter" => VK_RETURN,
                            "Tab" => VK_TAB,
                            "Escape" => VK_ESCAPE,
                            "Left" => VK_LEFT,
                            "Right" => VK_RIGHT,
                            "Up" => VK_UP,
                            "Down" => VK_DOWN,
                            "Backspace" => VK_BACK,
                            _ => bail!("Unsupported key"),
                        };
                        inputs.push(keyboard(key, 0, 0));
                        inputs.push(keyboard(key, 0, KEYEVENTF_KEYUP));
                    }
                    Action::Click(x, y) => {
                        let p = POINT {
                            x: r.left + x,
                            y: r.top + y,
                        };
                        if x < 0
                            || y < 0
                            || x >= w
                            || y >= h
                            || GetAncestor(WindowFromPoint(p), GA_ROOT) != hw
                            || SetCursorPos(p.x, p.y) == 0
                        {
                            bail!("Click target unavailable")
                        }
                        inputs.push(mouse(MOUSEEVENTF_LEFTDOWN, 0));
                        inputs.push(mouse(MOUSEEVENTF_LEFTUP, 0));
                    }
                    Action::Scroll(n) => {
                        let mut p = POINT::default();
                        if GetCursorPos(&mut p) == 0
                            || GetAncestor(WindowFromPoint(p), GA_ROOT) != hw
                        {
                            bail!("Move the pointer onto the shared window")
                        }
                        inputs.push(mouse(MOUSEEVENTF_WHEEL, (n * 120) as u32))
                    }
                    Action::View => unreachable!(),
                }
                if GetForegroundWindow() != hw
                    || SendInput(
                        inputs.len() as u32,
                        inputs.as_ptr(),
                        size_of::<INPUT>() as i32,
                    ) != inputs.len() as u32
                {
                    bail!("Input not completed. Check the window before retrying.")
                }
            }
            Ok(
                json!({"type":"text","text":"Action sent. Request a fresh view before another action."}),
            )
        }
    }
    fn capture(hwnd: HWND, w: i32, h: i32) -> Result<Vec<u8>> {
        let mut info = BITMAPINFO::default();
        let header = &mut info.bmiHeader;
        header.biSize = size_of::<BITMAPINFOHEADER>() as u32;
        header.biWidth = w;
        header.biHeight = -h;
        header.biPlanes = 1;
        header.biBitCount = 32;
        header.biCompression = BI_RGB;
        let mut data = null_mut();
        // Render just this window. No desktop capture fallback. Restore the selected
        // object and release GDI handles before encoding or returning an error.
        let pixels = unsafe {
            let dc = CreateCompatibleDC(null_mut());
            if dc.is_null() {
                bail!("No capture device")
            }
            let bmp = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut data, null_mut(), 0);
            if bmp.is_null() {
                DeleteDC(dc);
                bail!("Unable to allocate image")
            }
            let old = SelectObject(dc, bmp);
            let len = (w * h * 4) as usize;
            std::ptr::write_bytes(data.cast::<u8>(), 0, len);
            let ok = !old.is_null() && PrintWindow(hwnd, dc, 2) != 0 && GdiFlush() != 0;
            let bytes = if ok {
                std::slice::from_raw_parts(data.cast::<u8>(), len).to_vec()
            } else {
                vec![]
            };
            SelectObject(dc, old);
            DeleteObject(bmp);
            DeleteDC(dc);
            bytes
        };
        if pixels.is_empty() {
            bail!("Window did not allow capture")
        }
        let rgb: Vec<_> = pixels
            .as_chunks::<4>()
            .0
            .iter()
            .flat_map(|p| [p[2], p[1], p[0]])
            .collect();
        let mut out = vec![];
        let mut enc = png::Encoder::new(&mut out, w as u32, h as u32);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        enc.write_header()?.write_image_data(&rgb)?;
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn invalid_actions_never_reach_the_desktop() {
        for (name, p) in [
            ("click", json!({"x":-1,"y":4})),
            ("key", json!({"key":"Win"})),
            ("type_text", json!({"text":"line\n"})),
            ("shell", json!({})),
        ] {
            assert!(parse(name, &p).is_err())
        }
        let req = json!({"id":2,"method":"tools/call","params":{"name":"window_image"}});
        let v = response(&req, |_| bail!("Declined")).unwrap();
        assert_eq!(v["result"]["isError"], true);
        assert_eq!(catalog()["tools"].as_array().unwrap().len(), 5);
    }
}
