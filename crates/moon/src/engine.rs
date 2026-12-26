//! One local connection. Subscriptions used for snapshots are explicitly cancelled.
//! Never retry a mutation on disconnect: the engine might have accepted it.
use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value as V, json};
use std::{
    env, fs,
    net::{SocketAddr, TcpStream},
    path::PathBuf,
    process::{Command, Stdio},
    thread,
    time::Duration,
};
use tungstenite::{Message, WebSocket, client::IntoClientRequest};

pub struct Engine {
    ws: WebSocket<TcpStream>,
    seq: u64,
}

pub fn data() -> Result<PathBuf> {
    if let Some(p) = env::var_os("ZERON_DATA_DIR") {
        return Ok(p.into());
    }
    Ok(
        PathBuf::from(env::var_os("LOCALAPPDATA").context("Moon needs a Windows user profile")?)
            .join("Moon"),
    )
}

pub fn window() -> Result<PathBuf> {
    let bin = env::current_exe()?;
    let mut paths = vec![];
    if let Some(dir) = bin.parent().and_then(|p| p.parent())
        && bin.parent().is_some_and(|p| p.ends_with("bin"))
        && dir.join("beta").is_dir()
    {
        paths.push(dir.join("zeron.exe"));
    }
    if let Some(local) = env::var_os("LOCALAPPDATA") {
        paths.push(PathBuf::from(local).join("Programs/Moon/zeron.exe"));
    }
    paths
        .into_iter()
        .find(|p| p.is_file())
        .context("Open the Moon desktop app first")
}

impl Engine {
    pub fn connect() -> Result<Self> {
        // A custom test profile must never fall through to the user's running engine.
        let port = match (
            env::var("ZERON_IPC_PORT").ok(),
            env::var_os("ZERON_DATA_DIR"),
        ) {
            (Some(port), Some(_)) => port.parse::<u16>()?,
            (None, None) => 27754,
            _ => bail!("Set both ZERON_IPC_PORT and ZERON_DATA_DIR for an isolated Moon profile"),
        };
        let addr = SocketAddr::from(([127, 0, 0, 1], port));
        if let Ok(socket) = TcpStream::connect_timeout(&addr, Duration::from_millis(300)) {
            return Self::handshake(socket, addr);
        }
        // Use the same managed engine as the desktop so the next IDE launch
        // can attach, handle quit checks and preserve jobs running in either UI.
        let app = window()?;
        let mut cmd = Command::new(&app);
        cmd.env("ZERON_MANAGED_ENGINE", "1")
            .env("ZERON_APP", &app)
            .env("ZERON_DATA_DIR", data()?)
            .env("ZERON_IPC_PORT", port.to_string())
            .env_remove("ZERON_IPC_TOKEN")
            .env_remove("ZERON_IPC_TOKEN_FILE")
            .env_remove("ZERON_ORIGIN");
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle;
            use std::os::windows::process::CommandExt;
            use windows_sys::Win32::Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation};
            // Windows inherits other inheritable handles even with all three child
            // streams redirected. Don't leave a PowerShell pipeline open for the
            // lifetime of the background engine.
            for handle in [
                std::io::stdin().as_raw_handle(),
                std::io::stdout().as_raw_handle(),
                std::io::stderr().as_raw_handle(),
            ] {
                // SAFETY: These are our own standard streams. Clear only the
                // inheritance flag. No handles are taken or closed here.
                unsafe {
                    SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0);
                }
            }
            cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
        }
        let mut child = cmd
            .arg("engine")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        for _ in 0..80 {
            thread::sleep(Duration::from_millis(150));
            if let Ok(socket) = TcpStream::connect_timeout(&addr, Duration::from_millis(150)) {
                return Self::handshake(socket, addr);
            }
            if child.try_wait()?.is_some_and(|s| !s.success()) {
                break;
            }
        }
        bail!("Moon's engine did not start. Open Moon and try again.")
    }
    fn handshake(socket: TcpStream, addr: SocketAddr) -> Result<Self> {
        socket.set_read_timeout(Some(Duration::from_secs(30)))?;
        socket.set_write_timeout(Some(Duration::from_secs(10)))?;
        socket.set_nodelay(true)?;
        let mut request = format!("ws://{addr}/").into_client_request()?;
        let key = fs::read_to_string(data()?.join("ipc-token"))
            .context("Open Moon to initialize the local engine")?;
        let mut auth = tungstenite::http::HeaderValue::from_str(&format!("Bearer {}", key.trim()))?;
        auth.set_sensitive(true);
        request.headers_mut().insert("Authorization", auth);
        let (ws, _) = tungstenite::client(request, socket)
            .map_err(|_| anyhow!("Could not connect to Moon. Reopen the IDE and try again."))?;
        Ok(Self { ws, seq: 0 })
    }
    pub fn call(&mut self, method: &str, params: V) -> Result<V> {
        self.seq += 1;
        let id = self.seq;
        self.ws.send(Message::text(
            json!({"method":method,"id":id,"params":params}).to_string(),
        ))?;
        loop {
            let msg = self
                .ws
                .read()
                .context("Lost connection to Moon. Check the chat before retrying.")?;
            if !msg.is_text() && !msg.is_binary() {
                continue;
            }
            let mut frame: V = serde_json::from_slice(&msg.into_data())?;
            if frame["id"] != id {
                continue;
            }
            if let Some(error) = frame["err"].as_str() {
                bail!("{method} failed. {}", super::clean(error))
            }
            if let Some(item) = frame.get_mut("item") {
                self.ws
                    .send(Message::text(json!({"id":id,"cancel":true}).to_string()))?;
                return Ok(item.take());
            }
            if let Some(value) = frame.get_mut("ok") {
                return Ok(value.take());
            }
            if frame["done"] == true {
                bail!("{method} ended without returning data")
            }
        }
    }
    pub fn list(&mut self, method: &str, params: V) -> Result<Vec<V>> {
        serde_json::from_value(self.call(method, params)?)
            .with_context(|| format!("Unexpected {method} response"))
    }
    pub fn command(&mut self, id: &str, cmd: V) -> Result<()> {
        self.call("QueueCommand", json!({"chatId":id,"command":cmd}))?;
        Ok(())
    }
}
impl Drop for Engine {
    fn drop(&mut self) {
        let _ = self.ws.close(None);
    }
}
