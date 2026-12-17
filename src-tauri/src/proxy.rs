//! Network proxy runtime.
//!
//! One setting drives every outbound path:
//!   - market HTTP (curl) and GitHub clone/fetch (git) get the proxy through
//!     environment variables on the child process;
//!   - the Tauri updater plugin gets it as the `proxy` argument of `check()`
//!     (see src/updater.ts).
//!
//! Empty custom URL = auto mode: probe common local proxy ports at startup
//! (Clash/V2Ray/Surge/Privoxy/...). A probe must actually answer an HTTP
//! CONNECT or a SOCKS5 handshake, so an unrelated dev server on 8080 is not
//! mistaken for a proxy.

use crate::state::AppState;
use parking_lot::RwLock;
use serde::Serialize;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;
use tauri::State;

/// Common local proxy ports, in preference order. HTTP-capable ports come
/// first because the updater's reqwest build has no SOCKS support.
const CANDIDATES: &[u16] = &[7890, 7897, 1087, 6152, 8118, 7891, 1080, 1086, 8080, 8888];
const CONNECT_TIMEOUT: Duration = Duration::from_millis(220);
const IO_TIMEOUT: Duration = Duration::from_millis(450);

#[derive(Debug, Clone, Serialize)]
pub struct DetectedProxy {
    pub url: String,
    pub port: u16,
    /// "http" | "socks5"
    pub kind: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProxySettings {
    pub enabled: bool,
    pub configured_url: String,
    /// 实际生效地址；空串 = 直连（或启用但尚未检测到）。
    pub effective_url: String,
    pub detected: Vec<DetectedProxy>,
    pub detected_ready: bool,
}

struct Runtime {
    enabled: bool,
    configured: String,
    detected: Vec<DetectedProxy>,
    detected_ready: bool,
}

static RUNTIME: once_cell::sync::Lazy<RwLock<Runtime>> =
    once_cell::sync::Lazy::new(|| RwLock::new(Runtime {
        enabled: true,
        configured: String::new(),
        detected: Vec::new(),
        detected_ready: false,
    }));

/// Load the persisted preference and kick off a background probe. Called from
/// `lib.rs` startup, before the first network operation.
pub fn init(enabled: bool, configured: String) {
    {
        let mut rt = RUNTIME.write();
        rt.enabled = enabled;
        rt.configured = configured;
        rt.detected.clear();
        rt.detected_ready = false;
    }
    spawn_detect();
}

/// Update the runtime after the settings command persisted a new value.
pub fn set(enabled: bool, configured: String) {
    let need_probe = {
        let mut rt = RUNTIME.write();
        rt.enabled = enabled;
        rt.configured = configured;
        !rt.detected_ready
    };
    if need_probe {
        spawn_detect();
    }
}

fn spawn_detect() {
    std::thread::spawn(|| {
        let detected = detect_proxies();
        let mut rt = RUNTIME.write();
        rt.detected = detected;
        rt.detected_ready = true;
    });
}

/// Run the probe synchronously (used by the settings page's "重新检测").
pub fn detect_now() -> ProxySettings {
    let detected = detect_proxies();
    {
        let mut rt = RUNTIME.write();
        rt.detected = detected;
        rt.detected_ready = true;
    }
    settings()
}

pub fn settings() -> ProxySettings {
    let rt = RUNTIME.read();
    let effective = effective_locked(&rt).unwrap_or_default();
    ProxySettings {
        enabled: rt.enabled,
        configured_url: rt.configured.clone(),
        effective_url: effective,
        detected: rt.detected.clone(),
        detected_ready: rt.detected_ready,
    }
}

fn effective_locked(rt: &Runtime) -> Option<String> {
    if !rt.enabled {
        return None;
    }
    let configured = rt.configured.trim();
    if !configured.is_empty() {
        match normalize_proxy(configured) {
            Ok(url) => return Some(url),
            // 手工编辑过的坏值：不要让整个网络不可用，退回自动探测。
            Err(e) => log::warn!("proxy: ignoring invalid configured url {configured}: {e}"),
        }
    }
    rt.detected.first().map(|p| p.url.clone())
}

// The updater plugin only accepts HTTP(S) proxies (its reqwest build has no
// SOCKS feature); src/prefs.ts filters `effective_url` before passing it.

/// Apply the effective proxy to a child curl/git process. Disabling the proxy
/// explicitly removes inherited proxy variables so the child really goes
/// direct; enabling with no detected/custom proxy leaves the environment as-is
/// (system proxy still works).
pub fn apply_to_command(cmd: &mut Command) {
    let rt = RUNTIME.read();
    apply_with(&rt, cmd);
}

fn apply_with(rt: &Runtime, cmd: &mut Command) {
    const KEYS: &[&str] = &[
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "http_proxy",
        "https_proxy",
        "all_proxy",
    ];
    let effective = effective_locked(rt);
    if let Some(url) = effective {
        for key in KEYS {
            cmd.env(key, &url);
        }
    } else if !rt.enabled {
        for key in KEYS {
            cmd.env_remove(key);
        }
    }
}

/// Normalize a user-entered proxy. Empty means "auto-detect".
pub fn normalize_proxy(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    let (scheme, rest) = match trimmed.split_once("://") {
        Some((scheme, rest)) => (scheme.to_ascii_lowercase(), rest),
        None => ("http".to_string(), trimmed),
    };
    if !matches!(scheme.as_str(), "http" | "https" | "socks5" | "socks5h") {
        return Err(format!("不支持的代理协议：{scheme}（可用 http/https/socks5）"));
    }
    let rest = rest.trim_end_matches('/');
    if rest.is_empty() {
        return Err("代理地址缺少主机名".to_string());
    }
    let (host, port_text) = split_host_port(rest)?;
    if host.is_empty() {
        return Err("代理地址缺少主机名".to_string());
    }
    let port: u16 = port_text
        .parse()
        .map_err(|_| format!("代理端口不合法：{port_text}"))?;
    if port == 0 {
        return Err("代理端口不合法：0".to_string());
    }
    Ok(format!("{scheme}://{host}:{port}"))
}

fn split_host_port(rest: &str) -> Result<(String, String), String> {
    // [::1]:7890 / 127.0.0.1:7890 / localhost:7890
    if let Some(stripped) = rest.strip_prefix('[') {
        let (host, tail) = stripped.split_once(']').ok_or("IPv6 地址缺少 ]")?;
        let port = tail.strip_prefix(':').ok_or("代理地址缺少端口")?;
        return Ok((format!("[{host}]"), port.to_string()));
    }
    let (host, port) = rest
        .rsplit_once(':')
        .ok_or("代理地址需要包含端口，如 127.0.0.1:7890")?;
    Ok((host.to_string(), port.to_string()))
}

fn detect_proxies() -> Vec<DetectedProxy> {
    let mut out = Vec::new();
    for &port in CANDIDATES {
        if let Some(proxy) = probe_port(port) {
            out.push(proxy);
        }
    }
    out
}

fn probe_port(port: u16) -> Option<DetectedProxy> {
    if probe_http(port) {
        return Some(DetectedProxy {
            url: format!("http://127.0.0.1:{port}"),
            port,
            kind: "http".to_string(),
        });
    }
    if probe_socks(port) {
        return Some(DetectedProxy {
            url: format!("socks5h://127.0.0.1:{port}"),
            port,
            kind: "socks5".to_string(),
        });
    }
    None
}

fn connect(port: u16) -> Option<TcpStream> {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let stream = TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT).ok()?;
    let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
    Some(stream)
}

fn probe_http(port: u16) -> bool {
    let Some(mut stream) = connect(port) else {
        return false;
    };
    let request = b"CONNECT github.com:443 HTTP/1.1\r\nHost: github.com:443\r\nUser-Agent: skill-dock-proxy-probe\r\n\r\n";
    if stream.write_all(request).is_err() {
        return false;
    }
    let mut buf = [0u8; 64];
    let n = match stream.read(&mut buf) {
        Ok(n) => n,
        Err(_) => return false,
    };
    let text = String::from_utf8_lossy(&buf[..n]);
    let status = text.lines().next().unwrap_or("");
    // Only accept a tunnel (200). 407 means the proxy wants credentials we
    // don't have; auto-selecting it would break every request.
    status.starts_with("HTTP/1.") && status.contains(" 200")
}

fn probe_socks(port: u16) -> bool {
    let Some(mut stream) = connect(port) else {
        return false;
    };
    // SOCKS5 greeting: version=5, one method, no-auth.
    if stream.write_all(&[0x05, 0x01, 0x00]).is_err() {
        return false;
    }
    let mut resp = [0u8; 2];
    if stream.read_exact(&mut resp).is_err() {
        return false;
    }
    resp[0] == 0x05 && resp[1] == 0x00
}

// ---------------------------------------------------------------------------
// Tauri commands
// ---------------------------------------------------------------------------

/// Current proxy state. If startup probing hasn't finished yet, finish it
/// synchronously on this (blocking) command thread so the settings page and
/// the first update check see a stable answer.
#[tauri::command(async)]
pub fn get_proxy_settings() -> ProxySettings {
    if !RUNTIME.read().detected_ready {
        return detect_now();
    }
    settings()
}

#[tauri::command(async)]
pub fn detect_proxy() -> ProxySettings {
    detect_now()
}

#[tauri::command(async)]
pub fn set_proxy_settings(
    enabled: bool,
    url: String,
    state: State<'_, Arc<AppState>>,
) -> Result<ProxySettings, String> {
    let normalized = normalize_proxy(&url)?;
    {
        let mut guard = state.inner.write();
        guard.ui.proxy_enabled = enabled;
        guard.ui.proxy_url = normalized.clone();
    }
    state.save().map_err(|e| e.to_string())?;
    set(enabled, normalized);
    Ok(settings())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn normalize_accepts_common_forms() {
        assert_eq!(normalize_proxy("").unwrap(), "");
        assert_eq!(
            normalize_proxy("127.0.0.1:7890").unwrap(),
            "http://127.0.0.1:7890"
        );
        assert_eq!(
            normalize_proxy("http://127.0.0.1:7890/").unwrap(),
            "http://127.0.0.1:7890"
        );
        assert_eq!(
            normalize_proxy("socks5://127.0.0.1:1080").unwrap(),
            "socks5://127.0.0.1:1080"
        );
        assert_eq!(
            normalize_proxy("https://[::1]:7890").unwrap(),
            "https://[::1]:7890"
        );
    }

    #[test]
    fn normalize_rejects_bad_input() {
        for bad in ["ftp://127.0.0.1:21", "127.0.0.1", "http://:7890", "http://127.0.0.1:0"] {
            assert!(normalize_proxy(bad).is_err(), "应拒绝 {bad}");
        }
    }

    #[test]
    fn probe_recognizes_http_connect_proxy() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 256];
                let _ = stream.read(&mut buf);
                let _ = stream.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n");
            }
        });
        assert!(probe_http(port));
    }

    #[test]
    fn probe_recognizes_socks_proxy() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 3];
                let _ = stream.read_exact(&mut buf);
                let _ = stream.write_all(&[0x05, 0x00]);
            }
        });
        assert!(probe_socks(port));
    }

    #[test]
    fn apply_sets_and_clears_proxy_env() {
        fn env_of(cmd: &Command) -> std::collections::HashMap<String, Option<String>> {
            cmd.get_envs()
                .map(|(k, v)| {
                    (
                        k.to_string_lossy().to_string(),
                        v.map(|v| v.to_string_lossy().to_string()),
                    )
                })
                .collect()
        }

        let mut rt = Runtime {
            enabled: true,
            configured: "http://127.0.0.1:7890".to_string(),
            detected: Vec::new(),
            detected_ready: true,
        };
        let mut cmd = Command::new("git");
        apply_with(&rt, &mut cmd);
        let envs = env_of(&cmd);
        assert_eq!(
            envs.get("HTTP_PROXY").and_then(|v| v.as_deref()),
            Some("http://127.0.0.1:7890")
        );

        rt.enabled = false;
        let mut cmd = Command::new("git");
        apply_with(&rt, &mut cmd);
        let envs = env_of(&cmd);
        assert_eq!(envs.get("HTTP_PROXY"), Some(&None), "关闭时应移除继承的代理变量");
    }
}
