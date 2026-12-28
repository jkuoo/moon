//! The one config file shared by the agent, `llamactl` and the Zeron plugin.

use std::net::{IpAddr, SocketAddr, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub provider: Provider,
    pub server: Server,
    pub agent: Agent,
}

/// Where the model is reached. Any OpenAI-compatible endpoint works.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Provider {
    pub name: String,
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub context_window: u64,
    pub max_output_tokens: u64,
    /// What to send as `reasoning_effort` for the lowest level. llama-server accepts "off".
    pub minimal_effort: String,
    /// Reasoning levels offered in the app, lowest first. They must be levels the model's
    /// chat template accepts; Qwen4 on llama-server accepts off, low, high and xhigh
    /// (not medium). "minimal" stands for off.
    pub reasoning_levels: Vec<String>,
}

impl Default for Provider {
    fn default() -> Self {
        Self {
            name: "local".into(),
            base_url: "http://127.0.0.1:8080/v1".into(),
            api_key: "none".into(),
            model: String::new(),
            context_window: 65536,
            max_output_tokens: 16384,
            minimal_effort: "off".into(),
            reasoning_levels: ["minimal", "low", "high", "xhigh"].iter().map(|s| s.to_string()).collect(),
        }
    }
}

/// How to launch the local `llama-server`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Server {
    /// Inference backend for this profile. Older configurations use llama.cpp.
    pub engine: String,
    /// Start the server when a chat needs it and it is not running.
    pub autostart: bool,
    pub exe: String,
    pub model_path: String,
    /// Image-input file; empty to leave image support off.
    pub mmproj_path: String,
    pub host: String,
    pub port: u16,
    pub alias: String,
    /// Never add `-ngl` or `-ot` here: `--fit` only adjusts unset options and
    /// gives up if `-ot` is set, which ends in a GPU out-of-memory crash.
    pub extra_args: Vec<String>,
}

impl Default for Server {
    fn default() -> Self {
        Self {
            engine: "llama.cpp".into(),
            autostart: true,
            exe: r"C:\llama\llama-server.exe".into(),
            model_path: String::new(),
            mmproj_path: String::new(),
            host: "127.0.0.1".into(),
            port: 8080,
            alias: String::new(),
            extra_args: [
                "--fit", "on", "-fa", "on", "-ctk", "q8_0", "-ctv", "q8_0", "--jinja",
                "--spec-type", "draft-mtp",
            ]
            .iter()
            .map(|s| s.to_string())
            .collect(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Agent {
    pub command_timeout_secs: u64,
    /// Tool-bearing replies per turn. Zero means unlimited.
    pub max_tool_rounds: u32,
    /// Start summarising older conversation above this share of the context window.
    pub compact_at_percent: u8,
}

impl Default for Agent {
    fn default() -> Self {
        Self { command_timeout_secs: 120, max_tool_rounds: 0, compact_at_percent: 75 }
    }
}

pub fn path() -> PathBuf {
    crate::home_dir().join("config.toml")
}

/// The text of the config file; a missing file reads as empty.
fn read_text(path: &Path) -> Result<String> {
    let mut tries = 0;
    loop {
        match std::fs::read(path) {
            Ok(bytes) => {
                let text = String::from_utf8(bytes)
                    .map_err(|_| anyhow!("{} is not UTF-8 text", path.display()))?;
                // Editors on Windows like to put a byte-order mark first; it is not TOML.
                return Ok(text.strip_prefix('\u{feff}').map(str::to_owned).unwrap_or(text));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(String::new()),
            // Windows can refuse a read for an instant while another process swaps
            // the file for a new one.
            Err(e) if tries < 20 && e.kind() == std::io::ErrorKind::PermissionDenied => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(e) => return Err(e).with_context(|| format!("could not read {}", path.display())),
        }
    }
}

fn parse(text: &str, path: &Path) -> Result<Config> {
    toml::from_str(text).map_err(|e| {
        let why = e.to_string();
        anyhow!(
            "{} is not valid config: {}",
            path.display(),
            why.lines().find(|l| !l.trim().is_empty()).unwrap_or("it could not be read").trim()
        )
    })
}

impl Config {
    /// Reads the config file; a missing file means defaults.
    pub fn load() -> Result<Self> {
        Self::load_from(&path())
    }

    fn load_from(path: &Path) -> Result<Self> {
        parse(&read_text(path)?, path)
    }

    /// Writes the whole config, replacing the file in one step. This writes only the
    /// settings this program knows; to change one setting and keep everything else in
    /// the file (comments, settings of newer versions), use [`Config::set_in_file`].
    pub fn save(&self) -> Result<()> {
        self.save_to(&path())
    }

    fn save_to(&self, path: &Path) -> Result<()> {
        let text = toml::to_string_pretty(self)?;
        crate::write_atomic(path, text.as_bytes())
            .with_context(|| format!("could not write {}", path.display()))
    }

    /// Reads one value by dotted key, such as `provider.base_url`.
    pub fn get(&self, key: &str) -> Result<String> {
        let root = toml::Value::try_from(self)?;
        Ok(match lookup(&root, key)? {
            toml::Value::String(s) => s.clone(),
            other => other.to_string(),
        })
    }

    /// Sets one value by dotted key, in memory. The text is read as the type the
    /// setting already has. To change the file as well, use [`Config::set_in_file`].
    pub fn set(&mut self, key: &str, value: &str) -> Result<()> {
        let mut root = toml::Value::try_from(&*self)?;
        let parts: Vec<&str> = key.split('.').collect();
        let (last, parents) = parts.split_last().ok_or_else(|| anyhow!("empty setting name"))?;
        let mut node = &mut root;
        for part in parents {
            node = node.get_mut(*part).ok_or_else(|| anyhow!("unknown setting: {key}"))?;
        }
        let table = node.as_table_mut().ok_or_else(|| anyhow!("unknown setting: {key}"))?;
        let current = table.get(*last).ok_or_else(|| anyhow!("unknown setting: {key}"))?;
        let parsed = match current {
            toml::Value::String(_) => toml::Value::String(value.to_owned()),
            toml::Value::Integer(_) => toml::Value::Integer(whole_number(key, value)?),
            toml::Value::Boolean(_) => match value.trim().to_ascii_lowercase().as_str() {
                "true" | "on" | "yes" | "1" => toml::Value::Boolean(true),
                "false" | "off" | "no" | "0" => toml::Value::Boolean(false),
                _ => bail!("{key} needs true or false"),
            },
            toml::Value::Array(_) => {
                let items: Vec<String> = serde_json::from_str(value)
                    .map_err(|_| anyhow!("{key} needs a JSON list of strings"))?;
                toml::Value::Array(items.into_iter().map(toml::Value::String).collect())
            }
            _ => bail!("{key} cannot be set from the command line"),
        };
        table.insert((*last).to_owned(), parsed);
        *self = root.try_into().map_err(|e: toml::de::Error| {
            let why = e.to_string();
            anyhow!("{key} cannot be {value}: {}", why.lines().next().unwrap_or("out of range"))
        })?;
        Ok(())
    }

    /// Changes one setting in the config file and returns the config as it now is.
    ///
    /// Only that one value is touched: comments, the order of the file and settings
    /// this version does not know are kept as they were. A missing file is created
    /// holding just this setting (everything else stays at its default). The key and
    /// the value are checked exactly as [`Config::set`] checks them, and nothing is
    /// written when they are refused. The file is replaced in one step, so a program
    /// reading it at the same moment never sees half of it.
    pub fn set_in_file(key: &str, value: &str) -> Result<Self> {
        Self::set_in_file_at(&path(), key, value)
    }

    fn set_in_file_at(path: &Path, key: &str, value: &str) -> Result<Self> {
        Self::set_many_in_file_at(path, &[(key.to_owned(), value.to_owned())])
    }

    /// Like [`Config::set_in_file`] for several settings at once: either all of them
    /// are written, in one replacement of the file, or none is.
    pub fn set_many_in_file(changes: &[(String, String)]) -> Result<Self> {
        Self::set_many_in_file_at(&path(), changes)
    }

    pub(crate) fn set_many_in_file_at(path: &Path, changes: &[(String, String)]) -> Result<Self> {
        // Two writers at once would each start from the old file and one change would
        // be lost; take turns. If the lock cannot be had, carry on without it.
        let _turn = crate::lock::NamedLock::acquire(
            &format!("RustHarness.config.{}", crate::path_tag(path)),
            Duration::from_secs(5),
        )
        .ok();
        let mut text = read_text(path)?;
        let mut cfg = parse(&text, path)?;
        for (key, value) in changes {
            (cfg, text) = set_in_text(&text, key, value, path)?;
        }
        crate::write_atomic(path, text.as_bytes())
            .with_context(|| format!("could not write {}", path.display()))?;
        Ok(cfg)
    }

    /// The config as TOML text for people to read, with the API key hidden.
    pub fn to_display_toml(&self) -> Result<String> {
        let mut copy = self.clone();
        if !copy.provider.api_key.is_empty() {
            copy.provider.api_key = "(hidden)".into();
        }
        Ok(toml::to_string_pretty(&copy)?)
    }
}

fn lookup<'a>(root: &'a toml::Value, key: &str) -> Result<&'a toml::Value> {
    let mut node = root;
    for part in key.split('.') {
        node = node.get(part).ok_or_else(|| anyhow!("unknown setting: {key}"))?;
    }
    Ok(node)
}

/// The smallest and largest whole number a setting can hold.
fn whole_number_range(key: &str) -> (u64, u64) {
    match key {
        "server.port" => (1, u64::from(u16::MAX)),
        "agent.compact_at_percent" => (0, 100),
        "agent.max_tool_rounds" => (0, u64::from(u32::MAX)),
        // The file format stores whole numbers in 64 signed bits.
        _ => (0, i64::MAX as u64),
    }
}

/// Reads `value` as a whole number that `key` can hold.
fn whole_number(key: &str, value: &str) -> Result<i64> {
    let text = value.trim();
    let (min, max) = whole_number_range(key);
    let out_of_range = || anyhow!("{key} cannot be {text}: it must be between {min} and {max}");
    let n: u64 = match text.parse::<u64>() {
        Ok(n) => n,
        Err(_) => {
            // Sliders may hand back "65536.0"; accept that as a whole number.
            let f: f64 = text.parse().map_err(|_| anyhow!("{key} needs a number"))?;
            if !f.is_finite() || f < 0.0 || f.fract() != 0.0 {
                bail!("{key} needs a whole number");
            }
            // Above 2^53 a decimal number no longer names one exact whole number.
            if f > 9_007_199_254_740_992.0 {
                return Err(out_of_range());
            }
            f as u64
        }
    };
    if n < min || n > max {
        return Err(out_of_range());
    }
    Ok(n as i64)
}

/// Applies `set key value` to the text of a config file. Returns the resulting config
/// and the new text, in which only that one value differs.
fn set_in_text(text: &str, key: &str, value: &str, path: &Path) -> Result<(Config, String)> {
    let mut cfg = parse(text, path)?;
    cfg.set(key, value)?;
    let typed = toml::Value::try_from(&cfg)?;
    let new_value = editable(lookup(&typed, key)?)
        .ok_or_else(|| anyhow!("{key} cannot be set from the command line"))?;
    let mut doc: toml_edit::DocumentMut = text
        .parse()
        .map_err(|_| anyhow!("{} is not valid config", path.display()))?;
    let parts: Vec<&str> = key.split('.').collect();
    let (last, parents) = parts.split_last().ok_or_else(|| anyhow!("empty setting name"))?;
    let mut table: &mut dyn toml_edit::TableLike = doc.as_table_mut();
    for part in parents {
        if table.get(part).is_none() {
            table.insert(part, toml_edit::Item::Table(toml_edit::Table::new()));
        }
        table = table
            .get_mut(part)
            .and_then(toml_edit::Item::as_table_like_mut)
            .ok_or_else(|| anyhow!("{part} in {} is not a group of settings", path.display()))?;
    }
    match table.get_mut(last).and_then(toml_edit::Item::as_value_mut) {
        Some(old) => {
            // Keep what surrounds the old value, such as a comment at the end of its line.
            let decor = old.decor().clone();
            *old = new_value;
            *old.decor_mut() = decor;
        }
        None => {
            table.insert(last, toml_edit::Item::Value(new_value));
        }
    }
    let new_text = doc.to_string();
    // Read the result back the way every reader will, to be sure the edit landed.
    let written = parse(&new_text, path)?;
    if written.get(key)? != cfg.get(key)? {
        bail!("{key} could not be changed in {}", path.display());
    }
    Ok((written, new_text))
}

fn editable(value: &toml::Value) -> Option<toml_edit::Value> {
    Some(match value {
        toml::Value::String(s) => s.as_str().into(),
        toml::Value::Integer(n) => (*n).into(),
        toml::Value::Boolean(b) => (*b).into(),
        toml::Value::Float(f) => (*f).into(),
        toml::Value::Array(items) => {
            let mut array = toml_edit::Array::new();
            for item in items {
                array.push(editable(item)?);
            }
            toml_edit::Value::Array(array)
        }
        _ => return None,
    })
}

/// The parts of an `http://host:port/...` address.
pub(crate) struct Endpoint {
    pub https: bool,
    /// Host name or address, without the brackets of an IPv6 address.
    pub host: String,
    pub port: u16,
    /// `host` or `host:port` exactly as written, for the HTTP `Host` header.
    pub authority: String,
}

pub(crate) fn parse_endpoint(url: &str) -> Option<Endpoint> {
    let url = url.trim();
    let (https, rest) = match url.split_once("://") {
        Some((scheme, rest)) if scheme.eq_ignore_ascii_case("http") => (false, rest),
        Some((scheme, rest)) if scheme.eq_ignore_ascii_case("https") => (true, rest),
        Some(_) => return None,
        None => (false, url),
    };
    let authority = rest.split(['/', '?', '#']).next()?;
    let authority = authority.rsplit_once('@').map_or(authority, |(_, host)| host);
    let (host, port) = if let Some(bracketed) = authority.strip_prefix('[') {
        let (host, after) = bracketed.split_once(']')?;
        (host, after.strip_prefix(':'))
    } else {
        match authority.rsplit_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (authority, None),
        }
    };
    let port = match port {
        Some(text) => text.parse().ok()?,
        None if https => 443,
        None => 80,
    };
    if host.is_empty() {
        return None;
    }
    Some(Endpoint { https, host: host.to_owned(), port, authority: authority.to_owned() })
}

/// Every address `host` resolves to, IPv4 first.
///
/// On Windows `localhost` resolves to `[::1]` before `127.0.0.1`, while llama-server
/// listens on `127.0.0.1` only, and a refused IPv6 connection takes about two seconds
/// to fail. Trying IPv4 first reaches the server at once.
pub(crate) fn resolve(host: &str, port: u16) -> Vec<SocketAddr> {
    let found: Vec<SocketAddr> = (host, port).to_socket_addrs().map(Iterator::collect).unwrap_or_default();
    ipv4_first(found)
}

fn ipv4_first(addrs: Vec<SocketAddr>) -> Vec<SocketAddr> {
    let mut sorted: Vec<SocketAddr> = Vec::with_capacity(addrs.len());
    for wanted_v4 in [true, false] {
        for addr in &addrs {
            if addr.is_ipv4() == wanted_v4 && !sorted.contains(addr) {
                sorted.push(*addr);
            }
        }
    }
    sorted
}

impl Provider {
    /// The server root without the trailing `/v1`.
    pub fn root_url(&self) -> String {
        let trimmed = self.base_url.trim_end_matches('/');
        trimmed.strip_suffix("/v1").unwrap_or(trimmed).to_owned()
    }

    /// The key the server's own pages (status, slots) are asked with, or `None` when
    /// the server has none: `api_key` is then empty or the placeholder "none". A key
    /// that could not be one header line is not sent either.
    pub fn key_to_send(&self) -> Option<&str> {
        let key = self.api_key.trim();
        let usable = !key.is_empty() && !key.eq_ignore_ascii_case("none") && !key.contains(char::is_control);
        usable.then_some(key)
    }

    /// True when the endpoint is on this PC, so we may start and stop it.
    pub fn is_local(&self) -> bool {
        let Some((host, _)) = self.host_port() else {
            return false;
        };
        host.eq_ignore_ascii_case("localhost")
            || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
    }

    /// The host and port `base_url` names, without looking the host up. The port is 80
    /// for `http://` and 443 for `https://` when the address does not give one.
    pub fn host_port(&self) -> Option<(String, u16)> {
        parse_endpoint(&self.base_url).map(|e| (e.host, e.port))
    }

    /// Every address `base_url`'s host resolves to, IPv4 addresses first. Empty when
    /// the address cannot be read or the host is unknown. Try them in this order.
    pub fn socket_addrs(&self) -> Vec<SocketAddr> {
        self.host_port().map(|(host, port)| resolve(&host, port)).unwrap_or_default()
    }

    /// The address to connect to: `base_url`'s host looked up, IPv4 preferred (see
    /// [`Provider::socket_addrs`] for why), with the port taken from the address or
    /// from its scheme.
    pub fn socket_addr(&self) -> Option<SocketAddr> {
        self.socket_addrs().into_iter().next()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn provider(base_url: &str) -> Provider {
        Provider { base_url: base_url.into(), ..Provider::default() }
    }

    #[test]
    fn tool_rounds_default_to_unlimited_and_respect_existing_caps() {
        let mut cfg: Config = toml::from_str("[agent]\ncompact_at_percent = 75").unwrap();
        assert_eq!(cfg.agent.max_tool_rounds, 0);
        cfg.set("agent.max_tool_rounds", "60").unwrap();
        assert_eq!(cfg.agent.max_tool_rounds, 60);
        cfg.set("agent.max_tool_rounds", "0").unwrap();
        assert_eq!(cfg.agent.max_tool_rounds, 0);
        assert!(cfg.set("agent.max_tool_rounds", "-1").is_err());
    }

    #[test]
    fn set_and_get_keep_types() {
        let mut cfg = Config::default();
        cfg.set("provider.base_url", "http://localhost:9000/v1").unwrap();
        cfg.set("provider.context_window", "131072.0").unwrap();
        cfg.set("server.autostart", "off").unwrap();
        assert_eq!(cfg.provider.base_url, "http://localhost:9000/v1");
        assert_eq!(cfg.provider.context_window, 131072);
        assert!(!cfg.server.autostart);
        assert_eq!(cfg.get("provider.context_window").unwrap(), "131072");
        assert!(cfg.set("provider.nope", "x").is_err());
        assert!(cfg.set("provider.context_window", "lots").is_err());
    }

    #[test]
    fn a_key_is_sent_only_when_one_is_set() {
        let key = |api_key: &str| Provider { api_key: api_key.into(), ..Provider::default() };
        assert_eq!(Provider::default().key_to_send(), None);
        for unset in ["", "  ", "none", "None", " NONE "] {
            assert_eq!(key(unset).key_to_send(), None, "{unset:?}");
        }
        assert_eq!(key("sk-local-123").key_to_send(), Some("sk-local-123"));
        assert_eq!(key("  sk-local-123\n").key_to_send(), Some("sk-local-123"));
        assert_eq!(key("nonesuch").key_to_send(), Some("nonesuch"));
        // It would end the header line and start another.
        assert_eq!(key("sk\r\nX-Other: 1").key_to_send(), None);
    }

    #[test]
    fn whole_numbers_outside_the_range_are_refused() {
        let mut cfg = Config::default();
        for (key, value) in [
            ("provider.context_window", "1e30"),
            ("provider.context_window", "9223372036854775808"),
            ("provider.context_window", "18446744073709551616"),
            ("provider.max_output_tokens", "1e19"),
            ("provider.context_window", "-1"),
            ("provider.context_window", "1.5"),
            ("provider.context_window", "inf"),
            ("provider.context_window", "NaN"),
            ("provider.context_window", ""),
            ("server.port", "70000"),
            ("server.port", "65536"),
            ("server.port", "0"),
            ("agent.compact_at_percent", "101"),
            ("agent.compact_at_percent", "256"),
            ("agent.max_tool_rounds", "4294967296"),
        ] {
            let before = cfg.get(key).unwrap();
            let err = cfg.set(key, value).expect_err(&format!("{key} = {value:?} was accepted"));
            let message = format!("{err:#}");
            assert!(message.starts_with(key), "{message}");
            assert!(!message.contains('\n'), "{message}");
            assert_eq!(cfg.get(key).unwrap(), before, "{key} changed after a refused value");
        }
        let err = cfg.set("provider.context_window", "1e30").unwrap_err();
        assert_eq!(
            err.to_string(),
            "provider.context_window cannot be 1e30: it must be between 0 and 9223372036854775807"
        );
        let err = cfg.set("server.port", "70000").unwrap_err();
        assert_eq!(err.to_string(), "server.port cannot be 70000: it must be between 1 and 65535");
    }

    #[test]
    fn whole_numbers_at_the_edges_are_kept_exactly() {
        let mut cfg = Config::default();
        cfg.set("provider.context_window", "9223372036854775807").unwrap();
        assert_eq!(cfg.provider.context_window, i64::MAX as u64);
        cfg.set("provider.context_window", "9007199254740993").unwrap();
        assert_eq!(cfg.provider.context_window, 9_007_199_254_740_993);
        cfg.set("provider.context_window", " 65536.0 ").unwrap();
        assert_eq!(cfg.provider.context_window, 65536);
        cfg.set("provider.context_window", "1e5").unwrap();
        assert_eq!(cfg.provider.context_window, 100_000);
        cfg.set("server.port", "65535").unwrap();
        assert_eq!(cfg.server.port, 65535);
        cfg.set("agent.compact_at_percent", "100").unwrap();
        assert_eq!(cfg.agent.compact_at_percent, 100);
        cfg.set("agent.max_tool_rounds", "4294967295").unwrap();
        assert_eq!(cfg.agent.max_tool_rounds, u32::MAX);
    }

    #[test]
    fn root_url_and_locality() {
        let p = Provider::default();
        assert_eq!(p.root_url(), "http://127.0.0.1:8080");
        assert!(p.is_local());
        let remote = provider("https://api.example.com/v1/");
        assert_eq!(remote.root_url(), "https://api.example.com");
        assert!(!remote.is_local());
        for local in [
            "http://localhost:8080/v1",
            "http://LocalHost/v1",
            "http://[::1]:8080/v1",
            "http://127.0.0.2:9000",
            "127.0.0.1:8080/v1",
        ] {
            assert!(provider(local).is_local(), "{local}");
        }
        for other in ["http://192.168.1.20:8080/v1", "http://localhost.example.com/v1", "ftp://localhost/", ""] {
            assert!(!provider(other).is_local(), "{other}");
        }
    }

    #[test]
    fn host_and_port_come_from_the_address_or_its_scheme() {
        let hp = |url: &str| provider(url).host_port();
        assert_eq!(hp("http://127.0.0.1:8080/v1"), Some(("127.0.0.1".into(), 8080)));
        assert_eq!(hp("http://localhost/v1"), Some(("localhost".into(), 80)));
        assert_eq!(hp("https://api.example.com/v1"), Some(("api.example.com".into(), 443)));
        assert_eq!(hp("HTTPS://api.example.com:8443"), Some(("api.example.com".into(), 8443)));
        assert_eq!(hp("http://[::1]:9000/v1"), Some(("::1".into(), 9000)));
        assert_eq!(hp("http://[::1]/v1"), Some(("::1".into(), 80)));
        assert_eq!(hp("http://user:secret@host.example:81/v1"), Some(("host.example".into(), 81)));
        assert_eq!(hp("http://localhost:99999/v1"), None);
        assert_eq!(hp("http://:8080/v1"), None);
        assert_eq!(hp("gopher://localhost/"), None);
    }

    #[test]
    fn addresses_are_resolved_with_ipv4_first() {
        let v4: SocketAddr = "127.0.0.1:8080".parse().unwrap();
        let v6: SocketAddr = "[::1]:8080".parse().unwrap();
        let other: SocketAddr = "[fe80::1]:8080".parse().unwrap();
        assert_eq!(ipv4_first(vec![v6, v4]), vec![v4, v6]);
        assert_eq!(ipv4_first(vec![v6, other, v4, v6]), vec![v4, v6, other]);
        assert_eq!(ipv4_first(vec![v6]), vec![v6]);
        assert!(ipv4_first(Vec::new()).is_empty());

        // The real lookup on this PC: `localhost` must come back as 127.0.0.1.
        let local = provider("http://localhost:8080/v1");
        assert_eq!(local.socket_addr(), Some(v4));
        assert!(local.socket_addrs().iter().skip(1).all(|a| a.is_ipv6()));
        assert_eq!(provider("http://[::1]:8080/v1").socket_addr(), Some(v6));
        assert_eq!(provider("http://127.0.0.1/v1").socket_addr(), Some("127.0.0.1:80".parse().unwrap()));
        assert_eq!(provider("https://127.0.0.1/v1").socket_addr(), Some("127.0.0.1:443".parse().unwrap()));
        assert_eq!(provider("not a url at all").socket_addr(), None);
    }

    const HAND_WRITTEN: &str = "\
# My notes: the big model lives on the second drive.
future_top_level = \"keep me\"

[provider]
# which server to talk to
base_url = \"http://127.0.0.1:8080/v1\" # the local one
context_window = 65536
experimental_flag = true

[server]
port = 8080

[plugins.fancy]
colour = \"teal\"
sizes = [1, 2, 3]
";

    #[test]
    fn set_keeps_unknown_keys_tables_and_comments() {
        let path = Path::new("config.toml");
        let (cfg, text) =
            set_in_text(HAND_WRITTEN, "provider.base_url", "http://localhost:8080/v1", path).unwrap();
        assert_eq!(cfg.provider.base_url, "http://localhost:8080/v1");
        // Exactly one line differs, and the comment at its end is still there.
        assert_eq!(
            text,
            HAND_WRITTEN.replace(
                "base_url = \"http://127.0.0.1:8080/v1\" # the local one",
                "base_url = \"http://localhost:8080/v1\" # the local one"
            )
        );

        let (cfg, text) = set_in_text(&text, "provider.context_window", "32768.0", path).unwrap();
        assert_eq!(cfg.provider.context_window, 32768);
        // A setting that was not in the file yet, in a group that was.
        let (cfg, text) = set_in_text(&text, "server.autostart", "off", path).unwrap();
        assert!(!cfg.server.autostart);
        // A setting in a group that was not in the file yet.
        let (cfg, text) = set_in_text(&text, "agent.max_tool_rounds", "12", path).unwrap();
        assert_eq!(cfg.agent.max_tool_rounds, 12);
        let (cfg, text) =
            set_in_text(&text, "server.extra_args", r#"["--fit", "on", "it's"]"#, path).unwrap();
        assert_eq!(cfg.server.extra_args, ["--fit", "on", "it's"]);
        assert_eq!(cfg.provider.base_url, "http://localhost:8080/v1");

        for kept in [
            "# My notes: the big model lives on the second drive.",
            "future_top_level = \"keep me\"",
            "# which server to talk to",
            "# the local one",
            "experimental_flag = true",
            "[plugins.fancy]",
            "colour = \"teal\"",
            "sizes = [1, 2, 3]",
            "context_window = 32768",
            "autostart = false",
            "max_tool_rounds = 12",
        ] {
            assert!(text.contains(kept), "lost {kept:?} in:\n{text}");
        }
        let raw: toml::Value = toml::from_str(&text).unwrap();
        assert_eq!(raw["future_top_level"].as_str(), Some("keep me"));
        assert_eq!(raw["provider"]["experimental_flag"].as_bool(), Some(true));
        assert_eq!(raw["plugins"]["fancy"]["colour"].as_str(), Some("teal"));
    }

    #[test]
    fn set_handles_other_ways_of_writing_the_file() {
        let path = Path::new("config.toml");
        // Windows line endings.
        let crlf = HAND_WRITTEN.replace('\n', "\r\n");
        let (cfg, text) = set_in_text(&crlf, "server.port", "9090", path).unwrap();
        assert_eq!(cfg.server.port, 9090);
        assert!(text.contains("# the local one") && text.contains("[plugins.fancy]"), "{text}");
        // A group written on one line, and dotted names.
        let inline = "provider = { base_url = \"http://a/v1\", mystery = 1 }\nserver.port = 1234 # mine\n";
        let (cfg, text) = set_in_text(inline, "provider.base_url", "http://b/v1", path).unwrap();
        let (cfg2, text) = set_in_text(&text, "server.port", "4321", path).unwrap();
        assert_eq!((cfg.provider.base_url.as_str(), cfg2.server.port), ("http://b/v1", 4321));
        assert!(text.contains("mystery = 1") && text.contains("# mine"), "{text}");
        // Backslashes and quotes in a value survive the trip.
        let (cfg, text) = set_in_text("", "server.exe", r#"C:\Dan’s "PC"\llama-server.exe"#, path).unwrap();
        assert_eq!(cfg.server.exe, r#"C:\Dan’s "PC"\llama-server.exe"#);
        assert_eq!(parse(&text, path).unwrap().server.exe, cfg.server.exe);
    }

    #[test]
    fn a_refused_set_changes_nothing() {
        let path = Path::new("config.toml");
        assert!(set_in_text(HAND_WRITTEN, "provider.nope", "x", path).is_err());
        assert!(set_in_text(HAND_WRITTEN, "plugins.fancy.colour", "red", path).is_err());
        assert!(set_in_text(HAND_WRITTEN, "future_top_level", "x", path).is_err());
        assert!(set_in_text(HAND_WRITTEN, "server.port", "1e30", path).is_err());
        assert!(set_in_text("this is not toml", "server.port", "1", path).is_err());

        let dir = crate::test_dir("refused-set");
        let file = dir.join("config.toml");
        std::fs::write(&file, HAND_WRITTEN).unwrap();
        let err = Config::set_in_file_at(&file, "server.port", "70000").unwrap_err();
        assert_eq!(err.to_string(), "server.port cannot be 70000: it must be between 1 and 65535");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), HAND_WRITTEN);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn several_settings_are_written_together_or_not_at_all() {
        let dir = crate::test_dir("set-many");
        let file = dir.join("config.toml");
        std::fs::write(&file, HAND_WRITTEN).unwrap();
        let pairs = |list: &[(&str, &str)]| -> Vec<(String, String)> {
            list.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
        };
        let cfg = Config::set_many_in_file_at(
            &file,
            &pairs(&[("server.port", "9002"), ("provider.reasoning_levels", "[]"), ("server.alias", "tiny")]),
        )
        .unwrap();
        assert_eq!((cfg.server.port, cfg.server.alias.as_str()), (9002, "tiny"));
        assert!(cfg.provider.reasoning_levels.is_empty());
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.contains("# the local one") && text.contains("[plugins.fancy]"), "{text}");
        // The last one is refused, so the first is not written either.
        let err = Config::set_many_in_file_at(&file, &pairs(&[("server.port", "9003"), ("server.port", "0")]));
        assert!(err.is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn set_on_a_missing_file_writes_just_that_value() {
        let dir = crate::test_dir("missing-file");
        let file = dir.join("deeper").join("config.toml");
        let cfg = Config::set_in_file_at(&file, "provider.model", "other-model").unwrap();
        assert_eq!(cfg.provider.model, "other-model");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "[provider]\nmodel = \"other-model\"\n");
        // Everything else is still the default.
        let loaded = Config::load_from(&file).unwrap();
        assert_eq!(loaded.provider.model, "other-model");
        assert_eq!(loaded.provider.base_url, Provider::default().base_url);
        assert_eq!(loaded.server.port, Server::default().port);
        assert_eq!(loaded.agent.max_tool_rounds, Agent::default().max_tool_rounds);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn set_in_file_keeps_the_rest_of_a_real_file_and_uses_a_rename() {
        let dir = crate::test_dir("set-in-file");
        let file = dir.join("config.toml");
        // With a byte-order mark, as Windows PowerShell and Notepad write it.
        std::fs::write(&file, format!("\u{feff}{HAND_WRITTEN}")).unwrap();
        assert_eq!(Config::load_from(&file).unwrap().server.port, 8080);
        let cfg = Config::set_in_file_at(&file, "server.port", "9001").unwrap();
        assert_eq!(cfg.server.port, 9001);
        let text = std::fs::read_to_string(&file).unwrap();
        assert_eq!(text, HAND_WRITTEN.replace("port = 8080", "port = 9001"));
        // The temporary file was renamed over the config, not left beside it.
        let names: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["config.toml"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn readers_only_ever_load_a_whole_config() {
        let dir = crate::test_dir("config-readers");
        let file = dir.join("config.toml");
        // Padding makes a half-written file easy to catch: the last line would be missing.
        let padding: String = (0..4000).map(|i| format!("# line {i} of padding\n")).collect();
        std::fs::write(&file, format!("{padding}[server]\nport = 1000\n")).unwrap();
        let stop = std::sync::atomic::AtomicBool::new(false);
        let loads = std::thread::scope(|s| {
            let readers: Vec<_> = (0..3)
                .map(|_| {
                    s.spawn(|| {
                        let mut loads = 0u32;
                        while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                            let cfg = Config::load_from(&file).expect("a reader could not load the config");
                            assert!((1000..2000).contains(&cfg.server.port), "port {}", cfg.server.port);
                            loads += 1;
                        }
                        loads
                    })
                })
                .collect();
            for port in 1001..1100 {
                Config::set_in_file_at(&file, "server.port", &port.to_string()).unwrap();
            }
            stop.store(true, std::sync::atomic::Ordering::Relaxed);
            readers.into_iter().map(|r| r.join().unwrap()).sum::<u32>()
        });
        assert!(loads > 0);
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.starts_with(&padding) && text.ends_with("[server]\nport = 1099\n"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn two_writers_do_not_lose_each_others_change() {
        let dir = crate::test_dir("config-writers");
        let file = dir.join("config.toml");
        std::thread::scope(|s| {
            s.spawn(|| {
                for n in 1..=40 {
                    Config::set_in_file_at(&file, "agent.max_tool_rounds", &n.to_string()).unwrap();
                }
            });
            s.spawn(|| {
                for n in 1..=40 {
                    Config::set_in_file_at(&file, "agent.command_timeout_secs", &n.to_string()).unwrap();
                }
            });
        });
        let cfg = Config::load_from(&file).unwrap();
        assert_eq!((cfg.agent.max_tool_rounds, cfg.agent.command_timeout_secs), (40, 40));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_writes_a_whole_file_that_loads_back() {
        let dir = crate::test_dir("save");
        let file = dir.join("config.toml");
        let mut cfg = Config::default();
        cfg.server.port = 8123;
        cfg.save_to(&file).unwrap();
        cfg.server.port = 8124;
        cfg.save_to(&file).unwrap();
        assert_eq!(Config::load_from(&file).unwrap().server.port, 8124);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
