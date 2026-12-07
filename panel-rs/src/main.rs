//! Ultra-low-memory zero-dependency Rust web dashboard & subscription server.
//! Shares `panel/index.html` at compile time via `include_str!`.

use std::collections::HashMap;
use std::env;
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const INDEX_HTML: &str = include_str!("../../panel/index.html");
const SESSION_TTL_SECS: u64 = 86400 * 7;

static SESSIONS: OnceLock<Mutex<HashMap<String, u64>>> = OnceLock::new();
static PUBKEY_CACHE: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
static CACHED_IP: OnceLock<Mutex<Option<String>>> = OnceLock::new();

fn sessions() -> &'static Mutex<HashMap<String, u64>> {
    SESSIONS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn pubkey_cache() -> &'static Mutex<HashMap<String, String>> {
    PUBKEY_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn cached_ip() -> &'static Mutex<Option<String>> {
    CACHED_IP.get_or_init(|| Mutex::new(None))
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn resolve_base_dir() -> PathBuf {
    if let Ok(dir) = env::var("VPN_BASE_DIR") {
        let p = PathBuf::from(dir);
        if p.exists() {
            return p;
        }
    }
    if let Ok(exe) = env::current_exe() {
        if let Some(parent) = exe.parent() {
            if parent.file_name().and_then(|s| s.to_str()) == Some("bin") {
                if let Some(root) = parent.parent() {
                    return root.to_path_buf();
                }
            }
        }
    }
    env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

fn load_env(base_dir: &Path) -> HashMap<String, String> {
    let mut map = HashMap::new();
    map.insert("NODE_PREFIX".into(), "SelfHosted".into());
    map.insert("REALITY_SNI".into(), "learn.microsoft.com".into());
    map.insert("HY2_SNI".into(), "www.bing.com".into());
    map.insert("PANEL_BIND".into(), "127.0.0.1".into());
    map.insert("PANEL_PORT".into(), "8090".into());
    map.insert("PANEL_PASS".into(), String::new());
    map.insert("SUB_TOKEN".into(), String::new());
    map.insert("PUBLIC_IP".into(), String::new());

    let env_file = base_dir.join(".env.local");
    if let Ok(content) = fs::read_to_string(&env_file) {
        for raw in content.lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some((k, v)) = line.split_once('=') {
                let val = v.trim().trim_matches('"').trim_matches('\'').to_string();
                map.insert(k.trim().to_string(), val);
            }
        }
    }
    map
}

fn save_env(base_dir: &Path, env_map: &HashMap<String, String>) {
    let env_file = base_dir.join(".env.local");
    let order = [
        "NODE_PREFIX",
        "REALITY_SNI",
        "HY2_SNI",
        "PANEL_BIND",
        "PANEL_PORT",
        "PANEL_PASS",
        "SUB_TOKEN",
        "PUBLIC_IP",
    ];
    let mut lines = Vec::new();
    for k in order {
        if let Some(v) = env_map.get(k) {
            if !v.is_empty() {
                lines.push(format!("{k}={v}"));
            }
        }
    }
    for (k, v) in env_map {
        if !order.contains(&k.as_str()) && !v.is_empty() {
            lines.push(format!("{k}={v}"));
        }
    }
    let body = lines.join("\n") + "\n";
    if fs::write(&env_file, body).is_ok() {
        let _ = fs::set_permissions(&env_file, fs::Permissions::from_mode(0o600));
    }
}

fn random_token(num_bytes: usize) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut buf = vec![0u8; num_bytes];
    let ok = OpenOptions::new()
        .read(true)
        .open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut buf))
        .is_ok();
    if !ok {
        let mut seed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x9e3779b97f4a7c15);
        for b in &mut buf {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            *b = (seed & 0xff) as u8;
        }
    }
    base64_encode_custom(&buf, TABLE, false)
}

fn base64_encode(data: &[u8]) -> String {
    const STD: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    base64_encode_custom(data, STD, true)
}

fn base64_encode_custom(data: &[u8], table: &[u8; 64], pad: bool) -> String {
    let mut out = String::with_capacity((data.len() + 2) / 3 * 4);
    let mut i = 0;
    while i < data.len() {
        let b0 = data[i] as u32;
        let b1 = if i + 1 < data.len() { data[i + 1] as u32 } else { 0 };
        let b2 = if i + 2 < data.len() { data[i + 2] as u32 } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;

        out.push(table[((triple >> 18) & 0x3f) as usize] as char);
        out.push(table[((triple >> 12) & 0x3f) as usize] as char);
        if i + 1 < data.len() {
            out.push(table[((triple >> 6) & 0x3f) as usize] as char);
        } else if pad {
            out.push('=');
        }
        if i + 2 < data.len() {
            out.push(table[(triple & 0x3f) as usize] as char);
        } else if pad {
            out.push('=');
        }
        i += 3;
    }
    out
}

fn const_time_eq(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.len() != bb.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in ab.iter().zip(bb.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

fn url_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(val) = u8::from_str_radix(hex, 16) {
                    out.push(val);
                    i += 3;
                    continue;
                }
            }
        } else if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

// --- Minimal Recursive-Descent JSON Parser ---

#[derive(Clone, Debug)]
enum JVal {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Arr(Vec<JVal>),
    Obj(Vec<(String, JVal)>),
}

impl JVal {
    fn get(&self, key: &str) -> Option<&JVal> {
        match self {
            JVal::Obj(entries) => entries.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }
    fn as_str(&self) -> Option<&str> {
        match self {
            JVal::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }
    fn as_u16(&self) -> Option<u16> {
        match self {
            JVal::Num(n) => Some(*n as u16),
            _ => None,
        }
    }
    fn as_bool(&self) -> Option<bool> {
        match self {
            JVal::Bool(b) => Some(*b),
            _ => None,
        }
    }
    fn as_arr(&self) -> Option<&[JVal]> {
        match self {
            JVal::Arr(v) => Some(v.as_slice()),
            _ => None,
        }
    }
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(input: &'a str) -> Self {
        Self {
            bytes: input.as_bytes(),
            pos: 0,
        }
    }
    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }
    fn parse(&mut self) -> Result<JVal, ()> {
        self.skip_ws();
        if self.pos >= self.bytes.len() {
            return Err(());
        }
        match self.bytes[self.pos] {
            b'{' => self.parse_obj(),
            b'[' => self.parse_arr(),
            b'"' => Ok(JVal::Str(self.parse_str()?)),
            b't' => {
                if self.bytes[self.pos..].starts_with(b"true") {
                    self.pos += 4;
                    Ok(JVal::Bool(true))
                } else {
                    Err(())
                }
            }
            b'f' => {
                if self.bytes[self.pos..].starts_with(b"false") {
                    self.pos += 5;
                    Ok(JVal::Bool(false))
                } else {
                    Err(())
                }
            }
            b'n' => {
                if self.bytes[self.pos..].starts_with(b"null") {
                    self.pos += 4;
                    Ok(JVal::Null)
                } else {
                    Err(())
                }
            }
            b'-' | b'0'..=b'9' => self.parse_num(),
            _ => Err(()),
        }
    }
    fn parse_str(&mut self) -> Result<String, ()> {
        if self.bytes.get(self.pos) != Some(&b'"') {
            return Err(());
        }
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            self.pos += 1;
            if b == b'"' {
                return Ok(out);
            }
            if b == b'\\' {
                if self.pos >= self.bytes.len() {
                    return Err(());
                }
                let esc = self.bytes[self.pos];
                self.pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\u{0008}'),
                    b'f' => out.push('\u{000c}'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        if self.pos + 4 > self.bytes.len() {
                            return Err(());
                        }
                        let hex = std::str::from_utf8(&self.bytes[self.pos..self.pos + 4]).map_err(|_| ())?;
                        let code = u32::from_str_radix(hex, 16).map_err(|_| ())?;
                        if let Some(c) = char::from_u32(code) {
                            out.push(c);
                        }
                        self.pos += 4;
                    }
                    _ => return Err(()),
                }
            } else {
                let start = self.pos - 1;
                while self.pos < self.bytes.len()
                    && self.bytes[self.pos] != b'"'
                    && self.bytes[self.pos] != b'\\'
                {
                    self.pos += 1;
                }
                let chunk = std::str::from_utf8(&self.bytes[start..self.pos]).map_err(|_| ())?;
                out.push_str(chunk);
            }
        }
        Err(())
    }
    fn parse_num(&mut self) -> Result<JVal, ()> {
        let start = self.pos;
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b.is_ascii_digit() || matches!(b, b'-' | b'+' | b'.' | b'e' | b'E') {
                self.pos += 1;
            } else {
                break;
            }
        }
        let s = std::str::from_utf8(&self.bytes[start..self.pos]).map_err(|_| ())?;
        let n = s.parse::<f64>().map_err(|_| ())?;
        Ok(JVal::Num(n))
    }
    fn parse_arr(&mut self) -> Result<JVal, ()> {
        self.pos += 1; // '['
        let mut items = Vec::new();
        self.skip_ws();
        if self.bytes.get(self.pos) == Some(&b']') {
            self.pos += 1;
            return Ok(JVal::Arr(items));
        }
        loop {
            items.push(self.parse()?);
            self.skip_ws();
            match self.bytes.get(self.pos) {
                Some(&b',') => self.pos += 1,
                Some(&b']') => {
                    self.pos += 1;
                    return Ok(JVal::Arr(items));
                }
                _ => return Err(()),
            }
        }
    }
    fn parse_obj(&mut self) -> Result<JVal, ()> {
        self.pos += 1; // '{'
        let mut entries = Vec::new();
        self.skip_ws();
        if self.bytes.get(self.pos) == Some(&b'}') {
            self.pos += 1;
            return Ok(JVal::Obj(entries));
        }
        loop {
            self.skip_ws();
            let k = self.parse_str()?;
            self.skip_ws();
            if self.bytes.get(self.pos) != Some(&b':') {
                return Err(());
            }
            self.pos += 1;
            let v = self.parse()?;
            entries.push((k, v));
            self.skip_ws();
            match self.bytes.get(self.pos) {
                Some(&b',') => self.pos += 1,
                Some(&b'}') => {
                    self.pos += 1;
                    return Ok(JVal::Obj(entries));
                }
                _ => return Err(()),
            }
        }
    }
}

fn parse_json(s: &str) -> Option<JVal> {
    JsonParser::new(s).parse().ok()
}

// --- Node & System Introspection ---

#[derive(Clone)]
enum NodeMeta {
    Vless {
        server: String,
        port: u16,
        uuid: String,
        flow: String,
        sni: String,
        pbk: String,
        sid: String,
    },
    Hysteria2 {
        server: String,
        port: u16,
        password: String,
        sni: String,
    },
    AnyTls {
        server: String,
        port: u16,
        password: String,
        sni: String,
    },
}

#[derive(Clone)]
struct NodeInfo {
    id: String,
    core: String,
    protocol: String,
    transport: String,
    port: u16,
    sni: String,
    name: String,
    uri: String,
    meta: NodeMeta,
}

fn get_public_ip(env_map: &HashMap<String, String>) -> String {
    if let Some(ip) = env_map.get("PUBLIC_IP") {
        if !ip.is_empty() {
            return ip.clone();
        }
    }
    if let Ok(guard) = cached_ip().lock() {
        if let Some(ref ip) = *guard {
            return ip.clone();
        }
    }
    if let Ok(out) = Command::new("curl")
        .args(["-s", "--max-time", "3", "https://api.ipify.org"])
        .output()
    {
        if out.status.success() {
            let ip = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !ip.is_empty() && ip.len() < 64 {
                if let Ok(mut guard) = cached_ip().lock() {
                    *guard = Some(ip.clone());
                }
                return ip;
            }
        }
    }
    "YOUR_SERVER_IP".to_string()
}

fn derive_xray_pubkey(base_dir: &Path, priv_key: &str) -> String {
    if priv_key.is_empty() {
        return "UNKNOWN_PUBKEY".into();
    }
    if let Ok(guard) = pubkey_cache().lock() {
        if let Some(pub_k) = guard.get(priv_key) {
            return pub_k.clone();
        }
    }
    let xray_bin = base_dir.join("bin").join("xray");
    if xray_bin.exists() {
        if let Ok(out) = Command::new(&xray_bin)
            .args(["x25519", "-i", priv_key])
            .output()
        {
            if out.status.success() {
                let text = String::from_utf8_lossy(&out.stdout);
                for line in text.lines() {
                    if line.contains("PublicKey") {
                        if let Some(last) = line.split_whitespace().last() {
                            let pub_k = last.to_string();
                            if let Ok(mut guard) = pubkey_cache().lock() {
                                guard.insert(priv_key.to_string(), pub_k.clone());
                            }
                            return pub_k;
                        }
                    }
                }
            }
        }
    }
    "UNKNOWN_PUBKEY".into()
}

fn parse_nodes(base_dir: &Path, env_map: &HashMap<String, String>) -> Vec<NodeInfo> {
    let mut nodes = Vec::new();
    let ip = get_public_ip(env_map);
    let prefix = env_map
        .get("NODE_PREFIX")
        .cloned()
        .unwrap_or_else(|| "SelfHosted".into());
    let hy2_sni_default = env_map
        .get("HY2_SNI")
        .cloned()
        .unwrap_or_else(|| "www.bing.com".into());

    // 1. Parse Xray config.json
    if let Ok(raw) = fs::read_to_string(base_dir.join("config.json")) {
        if let Some(root) = parse_json(&raw) {
            if let Some(inbounds) = root.get("inbounds").and_then(|v| v.as_arr()) {
                for inb in inbounds {
                    let proto = inb.get("protocol").and_then(|v| v.as_str()).unwrap_or("");
                    let port = inb.get("port").and_then(|v| v.as_u16()).unwrap_or(8443);
                    let stream = inb.get("streamSettings");
                    let sec = stream
                        .and_then(|s| s.get("security"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("");

                    if proto == "vless" && sec == "reality" {
                        let client = inb
                            .get("settings")
                            .and_then(|s| s.get("clients"))
                            .and_then(|c| c.as_arr())
                            .and_then(|a| a.first());
                        let uuid = client
                            .and_then(|c| c.get("id"))
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        let flow = client
                            .and_then(|c| c.get("flow"))
                            .and_then(|v| v.as_str())
                            .unwrap_or("xtls-rprx-vision")
                            .to_string();
                        let rset = stream.and_then(|s| s.get("realitySettings"));
                        let sni = rset
                            .and_then(|r| r.get("serverNames"))
                            .and_then(|a| a.as_arr())
                            .and_then(|a| a.first())
                            .and_then(|v| v.as_str())
                            .unwrap_or("learn.microsoft.com")
                            .to_string();
                        let sid = rset
                            .and_then(|r| r.get("shortIds"))
                            .and_then(|a| a.as_arr())
                            .and_then(|a| a.first())
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        let priv_k = rset
                            .and_then(|r| r.get("privateKey"))
                            .and_then(|v| v.as_str())
                            .unwrap_or("");
                        let pbk = derive_xray_pubkey(base_dir, priv_k);
                        let name = format!("{prefix}-Xray-Reality");
                        let uri = format!(
                            "vless://{uuid}@{ip}:{port}?encryption=none&flow={flow}&security=reality&sni={sni}&fp=chrome&pbk={pbk}&sid={sid}&type=tcp#{}",
                            url_encode(&name)
                        );
                        nodes.push(NodeInfo {
                            id: "xray-reality".into(),
                            core: "Xray-core".into(),
                            protocol: "VLESS + Reality".into(),
                            transport: "TCP".into(),
                            port,
                            sni: sni.clone(),
                            name,
                            uri,
                            meta: NodeMeta::Vless {
                                server: ip.clone(),
                                port,
                                uuid,
                                flow,
                                sni,
                                pbk,
                                sid,
                            },
                        });
                    } else if proto == "hysteria" {
                        let auth = inb
                            .get("settings")
                            .and_then(|s| s.get("clients"))
                            .and_then(|c| c.as_arr())
                            .and_then(|a| a.first())
                            .and_then(|c| c.get("auth"))
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        let name = format!("{prefix}-Xray-Hysteria2");
                        let uri = format!(
                            "hysteria2://{auth}@{ip}:{port}?sni={hy2_sni_default}&insecure=1#{}",
                            url_encode(&name)
                        );
                        nodes.push(NodeInfo {
                            id: "xray-hysteria2".into(),
                            core: "Xray-core".into(),
                            protocol: "Hysteria 2".into(),
                            transport: "UDP / QUIC".into(),
                            port,
                            sni: hy2_sni_default.clone(),
                            name,
                            uri,
                            meta: NodeMeta::Hysteria2 {
                                server: ip.clone(),
                                port,
                                password: auth,
                                sni: hy2_sni_default.clone(),
                            },
                        });
                    }
                }
            }
        }
    }

    // 2. Parse sing-box singbox.json
    if let Ok(raw) = fs::read_to_string(base_dir.join("singbox.json")) {
        if let Some(root) = parse_json(&raw) {
            if let Some(inbounds) = root.get("inbounds").and_then(|v| v.as_arr()) {
                for inb in inbounds {
                    let itype = inb.get("type").and_then(|v| v.as_str()).unwrap_or("");
                    let port = inb.get("listen_port").and_then(|v| v.as_u16()).unwrap_or(9443);
                    let tls = inb.get("tls");
                    let reality_enabled = tls
                        .and_then(|t| t.get("reality"))
                        .and_then(|r| r.get("enabled"))
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);

                    if itype == "vless" && reality_enabled {
                        let user = inb.get("users").and_then(|u| u.as_arr()).and_then(|a| a.first());
                        let uuid = user
                            .and_then(|u| u.get("uuid"))
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        let flow = user
                            .and_then(|u| u.get("flow"))
                            .and_then(|v| v.as_str())
                            .unwrap_or("xtls-rprx-vision")
                            .to_string();
                        let sni = tls
                            .and_then(|t| t.get("server_name"))
                            .and_then(|v| v.as_str())
                            .unwrap_or("learn.microsoft.com")
                            .to_string();
                        let rset = tls.and_then(|t| t.get("reality"));
                        let sid = rset
                            .and_then(|r| r.get("short_id"))
                            .and_then(|a| a.as_arr())
                            .and_then(|a| a.first())
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        let priv_k = rset
                            .and_then(|r| r.get("private_key"))
                            .and_then(|v| v.as_str())
                            .unwrap_or("");
                        let pbk = derive_xray_pubkey(base_dir, priv_k);
                        let name = format!("{prefix}-SB-Reality");
                        let uri = format!(
                            "vless://{uuid}@{ip}:{port}?encryption=none&flow={flow}&security=reality&sni={sni}&fp=chrome&pbk={pbk}&sid={sid}&type=tcp#{}",
                            url_encode(&name)
                        );
                        nodes.push(NodeInfo {
                            id: "sb-reality".into(),
                            core: "sing-box".into(),
                            protocol: "VLESS + Reality".into(),
                            transport: "TCP".into(),
                            port,
                            sni: sni.clone(),
                            name,
                            uri,
                            meta: NodeMeta::Vless {
                                server: ip.clone(),
                                port,
                                uuid,
                                flow,
                                sni,
                                pbk,
                                sid,
                            },
                        });
                    } else if itype == "hysteria2" {
                        let pwd = inb
                            .get("users")
                            .and_then(|u| u.as_arr())
                            .and_then(|a| a.first())
                            .and_then(|u| u.get("password"))
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        let sni = tls
                            .and_then(|t| t.get("server_name"))
                            .and_then(|v| v.as_str())
                            .unwrap_or(&hy2_sni_default)
                            .to_string();
                        let name = format!("{prefix}-SB-Hysteria2");
                        let uri = format!(
                            "hysteria2://{pwd}@{ip}:{port}?sni={sni}&insecure=1#{}",
                            url_encode(&name)
                        );
                        nodes.push(NodeInfo {
                            id: "sb-hysteria2".into(),
                            core: "sing-box".into(),
                            protocol: "Hysteria 2".into(),
                            transport: "UDP / QUIC".into(),
                            port,
                            sni: sni.clone(),
                            name,
                            uri,
                            meta: NodeMeta::Hysteria2 {
                                server: ip.clone(),
                                port,
                                password: pwd,
                                sni,
                            },
                        });
                    } else if itype == "anytls" {
                        let pwd = inb
                            .get("users")
                            .and_then(|u| u.as_arr())
                            .and_then(|a| a.first())
                            .and_then(|u| u.get("password"))
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        let sni = tls
                            .and_then(|t| t.get("server_name"))
                            .and_then(|v| v.as_str())
                            .unwrap_or(&hy2_sni_default)
                            .to_string();
                        let name = format!("{prefix}-SB-AnyTLS");
                        let uri = format!(
                            "anytls://{pwd}@{ip}:{port}?sni={sni}&insecure=1#{}",
                            url_encode(&name)
                        );
                        nodes.push(NodeInfo {
                            id: "sb-anytls".into(),
                            core: "sing-box".into(),
                            protocol: "AnyTLS".into(),
                            transport: "TCP / Padding".into(),
                            port,
                            sni: sni.clone(),
                            name,
                            uri,
                            meta: NodeMeta::AnyTls {
                                server: ip.clone(),
                                port,
                                password: pwd,
                                sni,
                            },
                        });
                    }
                }
            }
        }
    }

    append_remote_nodes(&mut nodes, base_dir, env_map);
    nodes
}

fn append_remote_nodes(nodes: &mut Vec<NodeInfo>, base_dir: &Path, env_map: &HashMap<String, String>) {
    let nodes_name = env_map
        .get("NODES_FILE")
        .cloned()
        .unwrap_or_else(|| "nodes.json".into());
    let nodes_path = base_dir.join(nodes_name);
    let raw = match fs::read_to_string(&nodes_path) {
        Ok(s) => s,
        Err(_) => return,
    };
    let arr = match parse_json(&raw).and_then(|v| v.as_arr().map(|a| a.to_vec())) {
        Some(a) => a,
        None => return,
    };
    let base_snapshot = nodes.clone();
    for entry in arr {
        let enabled = entry.get("enabled").and_then(|v| v.as_bool()).unwrap_or(true);
        let is_local = entry.get("local").and_then(|v| v.as_bool()).unwrap_or(false);
        if !enabled || is_local {
            continue;
        }
        let host = entry.get("host").and_then(|v| v.as_str()).unwrap_or("").trim();
        if host.is_empty() || host == "YOUR_SERVER_IP" || host == "203.0.113.10" {
            continue;
        }
        let id = entry.get("id").and_then(|v| v.as_str()).unwrap_or(host);
        let label = entry
            .get("name")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(id);

        for n in &base_snapshot {
            let new_name = format!("{label}-{}", n.name);
            let new_uri = if let Some((before_at, after_at)) = n.uri.split_once('@') {
                if let Some((old_host_port, rest)) = after_at.split_once('/') {
                    let port_part = old_host_port.rsplit_once(':').map(|(_, p)| format!(":{p}")).unwrap_or_default();
                    let base_part = format!("{before_at}@{host}{port_part}/{rest}");
                    if let Some((no_frag, _)) = base_part.split_once('#') {
                        format!("{no_frag}#{}", url_encode(&new_name))
                    } else {
                        base_part
                    }
                } else {
                    n.uri.clone()
                }
            } else {
                n.uri.clone()
            };

            let new_meta = match &n.meta {
                NodeMeta::Vless { port, uuid, flow, sni, pbk, sid, .. } => NodeMeta::Vless {
                    server: host.to_string(),
                    port: *port,
                    uuid: uuid.clone(),
                    flow: flow.clone(),
                    sni: sni.clone(),
                    pbk: pbk.clone(),
                    sid: sid.clone(),
                },
                NodeMeta::Hysteria2 { port, password, sni, .. } => NodeMeta::Hysteria2 {
                    server: host.to_string(),
                    port: *port,
                    password: password.clone(),
                    sni: sni.clone(),
                },
                NodeMeta::AnyTls { port, password, sni, .. } => NodeMeta::AnyTls {
                    server: host.to_string(),
                    port: *port,
                    password: password.clone(),
                    sni: sni.clone(),
                },
            };

            nodes.push(NodeInfo {
                id: format!("{id}-{}", n.id),
                core: n.core.clone(),
                protocol: n.protocol.clone(),
                transport: n.transport.clone(),
                port: n.port,
                sni: n.sni.clone(),
                name: new_name,
                uri: new_uri,
                meta: new_meta,
            });
        }
    }
}

fn render_clash_yaml(nodes: &[NodeInfo]) -> String {
    let mut proxies = Vec::new();
    let mut names = Vec::new();
    for n in nodes {
        names.push(format!("      - {}", n.name));
        match &n.meta {
            NodeMeta::Vless {
                server,
                port,
                uuid,
                flow,
                sni,
                pbk,
                sid,
            } => {
                proxies.push(format!(
                    "  - name: {}\n    type: vless\n    server: {server}\n    port: {port}\n    uuid: {uuid}\n    network: tcp\n    tls: true\n    udp: true\n    flow: {flow}\n    servername: {sni}\n    client-fingerprint: chrome\n    reality-opts:\n      public-key: {pbk}\n      short-id: {sid}",
                    n.name
                ));
            }
            NodeMeta::Hysteria2 {
                server,
                port,
                password,
                sni,
            } => {
                proxies.push(format!(
                    "  - name: {}\n    type: hysteria2\n    server: {server}\n    port: {port}\n    password: {password}\n    sni: {sni}\n    skip-cert-verify: true",
                    n.name
                ));
            }
            NodeMeta::AnyTls {
                server,
                port,
                password,
                sni,
            } => {
                proxies.push(format!(
                    "  - name: {}\n    type: anytls\n    server: {server}\n    port: {port}\n    password: {password}\n    sni: {sni}\n    client-fingerprint: chrome\n    skip-cert-verify: true",
                    n.name
                ));
            }
        }
    }
    let names_block = names.join("\n");
    let proxies_block = proxies.join("\n");
    format!(
        "mixed-port: 7890\nallow-lan: false\nmode: rule\nlog-level: warning\nipv6: false\n\nproxies:\n{proxies_block}\n\nproxy-groups:\n  - name: Proxy\n    type: select\n    proxies:\n      - Auto-Fastest\n{names_block}\n      - DIRECT\n  - name: Auto-Fastest\n    type: url-test\n    url: https://www.gstatic.com/generate_204\n    interval: 300\n    tolerance: 50\n    proxies:\n{names_block}\n\nrules:\n  - GEOIP,LAN,DIRECT,no-resolve\n  - DOMAIN-SUFFIX,edu.cn,DIRECT\n  - DOMAIN-SUFFIX,cn,DIRECT\n  - GEOIP,CN,DIRECT\n  - MATCH,Proxy\n"
    )
}

fn render_singbox_client_json(nodes: &[NodeInfo]) -> String {
    let mut tags_json = Vec::new();
    let mut outbounds_json = Vec::new();
    for n in nodes {
        tags_json.push(format!("\"{}\"", json_escape(&n.name)));
        match &n.meta {
            NodeMeta::Vless {
                server,
                port,
                uuid,
                flow,
                sni,
                pbk,
                sid,
            } => {
                outbounds_json.push(format!(
                    r#"    {{
      "type": "vless",
      "tag": "{}",
      "server": "{}",
      "server_port": {},
      "uuid": "{}",
      "flow": "{}",
      "tls": {{
        "enabled": true,
        "server_name": "{}",
        "utls": {{"enabled": true, "fingerprint": "chrome"}},
        "reality": {{"enabled": true, "public_key": "{}", "short_id": "{}"}}
      }}
    }}"#,
                    json_escape(&n.name),
                    json_escape(server),
                    port,
                    json_escape(uuid),
                    json_escape(flow),
                    json_escape(sni),
                    json_escape(pbk),
                    json_escape(sid),
                ));
            }
            NodeMeta::Hysteria2 {
                server,
                port,
                password,
                sni,
            } => {
                outbounds_json.push(format!(
                    r#"    {{
      "type": "hysteria2",
      "tag": "{}",
      "server": "{}",
      "server_port": {},
      "password": "{}",
      "tls": {{"enabled": true, "server_name": "{}", "insecure": true}}
    }}"#,
                    json_escape(&n.name),
                    json_escape(server),
                    port,
                    json_escape(password),
                    json_escape(sni),
                ));
            }
            NodeMeta::AnyTls {
                server,
                port,
                password,
                sni,
            } => {
                outbounds_json.push(format!(
                    r#"    {{
      "type": "anytls",
      "tag": "{}",
      "server": "{}",
      "server_port": {},
      "password": "{}",
      "tls": {{
        "enabled": true,
        "server_name": "{}",
        "utls": {{"enabled": true, "fingerprint": "chrome"}},
        "insecure": true
      }}
    }}"#,
                    json_escape(&n.name),
                    json_escape(server),
                    port,
                    json_escape(password),
                    json_escape(sni),
                ));
            }
        }
    }

    let tags_joined = tags_json.join(", ");
    let selector_outbounds = if tags_joined.is_empty() {
        r#""Auto-Fastest", "direct""#.to_string()
    } else {
        format!(r#""Auto-Fastest", {tags_joined}, "direct""#)
    };
    let nodes_block = if outbounds_json.is_empty() {
        String::new()
    } else {
        format!("{},\n", outbounds_json.join(",\n"))
    };

    format!(
        r#"{{
  "log": {{"level": "warn"}},
  "outbounds": [
    {{
      "type": "selector",
      "tag": "Proxy",
      "outbounds": [{selector_outbounds}],
      "default": "Auto-Fastest"
    }},
    {{
      "type": "urltest",
      "tag": "Auto-Fastest",
      "outbounds": [{tags_joined}],
      "url": "https://www.gstatic.com/generate_204",
      "interval": "5m",
      "tolerance": 50
    }},
{nodes_block}    {{"type": "direct", "tag": "direct"}}
  ],
  "route": {{
    "rules": [
      {{"ip_is_private": true, "outbound": "direct"}},
      {{"domain_suffix": [".cn", ".edu.cn"], "outbound": "direct"}}
    ],
    "final": "Proxy"
  }}
}}"#
    )
}

fn get_service_status(unit: &str) -> String {
    if let Ok(out) = Command::new("systemctl")
        .args(["is-active", &format!("{unit}.service")])
        .output()
    {
        let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if !s.is_empty() {
            return s;
        }
    }
    "unknown".into()
}

fn get_binary_version(binary: &Path, arg: &str) -> String {
    if !binary.exists() {
        return "not-installed".into();
    }
    if let Ok(out) = Command::new(binary).arg(arg).output() {
        if out.status.success() {
            let text = String::from_utf8_lossy(&out.stdout);
            if let Some(first) = text.lines().next() {
                return first.trim().chars().take(48).collect();
            }
        }
    }
    "installed".into()
}

fn get_system_metrics_json() -> String {
    let hostname = fs::read_to_string("/etc/hostname")
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|_| "linux-host".into());
    let tcp_cc = fs::read_to_string("/proc/sys/net/ipv4/tcp_congestion_control")
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|_| "unknown".into());
    let rmem_max = fs::read_to_string("/proc/sys/net/core/rmem_max")
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|_| "unknown".into());

    let uptime = fs::read_to_string("/proc/uptime")
        .ok()
        .and_then(|s| s.split_whitespace().next()?.parse::<f64>().ok())
        .map(|f| {
            let secs = f as u64;
            let days = secs / 86400;
            let hours = (secs % 86400) / 3600;
            let mins = (secs % 3600) / 60;
            format!("{days}d {hours}h {mins}m")
        })
        .unwrap_or_else(|| "unknown".into());

    let mut mem_total = 0u64;
    let mut mem_avail = 0u64;
    if let Ok(meminfo) = fs::read_to_string("/proc/meminfo") {
        for line in meminfo.lines() {
            let mut parts = line.split_whitespace();
            if let (Some(k), Some(v)) = (parts.next(), parts.next()) {
                if let Ok(kb) = v.parse::<u64>() {
                    match k {
                        "MemTotal:" => mem_total = kb / 1024,
                        "MemAvailable:" => mem_avail = kb / 1024,
                        "MemFree:" if mem_avail == 0 => mem_avail = kb / 1024,
                        _ => {}
                    }
                }
            }
        }
    }
    let mem_used = mem_total.saturating_sub(mem_avail);

    let mut ports = Vec::new();
    if let Ok(out) = Command::new("ss").args(["-tuln"]).output() {
        let text = String::from_utf8_lossy(&out.stdout);
        for line in text.lines().skip(1) {
            let cols: Vec<&str> = line.split_whitespace().collect();
            if cols.len() >= 5 {
                let proto = cols[0].to_ascii_uppercase();
                if let Some((_, port_str)) = cols[4].rsplit_once(':') {
                    if let Ok(p) = port_str.parse::<u16>() {
                        if matches!(p, 443 | 8443 | 9443 | 9444 | 8080 | 8090) {
                            let tag = format!("\"{proto}:{p}\"");
                            if !ports.contains(&tag) {
                                ports.push(tag);
                            }
                        }
                    }
                }
            }
        }
    }
    ports.sort();

    format!(
        r#"{{"hostname":"{}","uptime":"{}","mem_used_mb":{},"mem_total_mb":{},"tcp_cc":"{}","rmem_max":"{}","listening_ports":[{}]}}"#,
        json_escape(&hostname),
        json_escape(&uptime),
        mem_used,
        mem_total,
        json_escape(&tcp_cc),
        json_escape(&rmem_max),
        ports.join(",")
    )
}

// --- HTTP Server ---

struct HttpRequest {
    method: String,
    path: String,
    query: HashMap<String, String>,
    headers: HashMap<String, String>,
    body: String,
}

fn read_http_request(stream: &mut TcpStream) -> Option<HttpRequest> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let mut reader = BufReader::new(stream);
    let mut request_line = String::new();
    if reader.read_line(&mut request_line).ok()? == 0 {
        return None;
    }
    let parts: Vec<&str> = request_line.trim_end().split_whitespace().collect();
    if parts.len() < 2 {
        return None;
    }
    let method = parts[0].to_string();
    let target = parts[1];
    let (raw_path, raw_query) = match target.split_once('?') {
        Some((p, q)) => (p.to_string(), q),
        None => (target.to_string(), ""),
    };
    let mut query = HashMap::new();
    for pair in raw_query.split('&') {
        if pair.is_empty() {
            continue;
        }
        match pair.split_once('=') {
            Some((k, v)) => {
                query.insert(url_decode(k), url_decode(v));
            }
            None => {
                query.insert(url_decode(pair), String::new());
            }
        }
    }

    let mut headers = HashMap::new();
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line).ok()?;
        if n == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }

    let content_len = headers
        .get("content-length")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0);
    if content_len > 65536 {
        return None;
    }
    let mut body = String::new();
    if content_len > 0 {
        let mut buf = vec![0u8; content_len];
        reader.read_exact(&mut buf).ok()?;
        body = String::from_utf8_lossy(&buf).into_owned();
    }

    Some(HttpRequest {
        method,
        path: raw_path,
        query,
        headers,
        body,
    })
}

fn send_response(
    stream: &mut TcpStream,
    status: &str,
    content_type: &str,
    extra_headers: &[(&str, &str)],
    body: &[u8],
) {
    let mut head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n",
        body.len()
    );
    for (k, v) in extra_headers {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str("\r\n");
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body);
    let _ = stream.flush();
}

fn is_authenticated(req: &HttpRequest, env_map: &HashMap<String, String>) -> bool {
    let expected = match env_map.get("PANEL_PASS") {
        Some(p) if !p.is_empty() => p.as_str(),
        _ => return false,
    };
    if let Some(auth) = req.headers.get("authorization") {
        if let Some(tok) = auth.strip_prefix("Bearer ") {
            if const_time_eq(tok.trim(), expected) {
                return true;
            }
        }
    }
    if let Some(cookie) = req.headers.get("cookie") {
        let now = now_secs();
        if let Ok(mut guard) = sessions().lock() {
            guard.retain(|_, exp| *exp > now);
            for part in cookie.split(';') {
                let p = part.trim();
                if let Some(sid) = p.strip_prefix("vpn_session=") {
                    if let Some(&exp) = guard.get(sid) {
                        if exp > now {
                            return true;
                        }
                    }
                }
            }
        }
    }
    false
}

fn handle_client(mut stream: TcpStream, base_dir: PathBuf) {
    let req = match read_http_request(&mut stream) {
        Some(r) => r,
        None => return,
    };
    let env_map = load_env(&base_dir);

    if req.method == "GET" && (req.path == "/" || req.path == "/index.html") {
        send_response(
            &mut stream,
            "200 OK",
            "text/html; charset=utf-8",
            &[],
            INDEX_HTML.as_bytes(),
        );
        return;
    }

    if req.method == "GET" && req.path.starts_with("/sub/") {
        let req_token = req.path.trim_start_matches("/sub/").trim_matches('/');
        let sub_token = env_map.get("SUB_TOKEN").map(|s| s.as_str()).unwrap_or("");
        if sub_token.is_empty() || req_token.is_empty() || !const_time_eq(req_token, sub_token) {
            send_response(
                &mut stream,
                "403 Forbidden",
                "text/plain; charset=utf-8",
                &[],
                b"Invalid subscription token",
            );
            return;
        }
        let nodes = parse_nodes(&base_dir, &env_map);
        let mut fmt = req
            .query
            .get("format")
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default();
        if fmt.is_empty() {
            let ua = req
                .headers
                .get("user-agent")
                .map(|s| s.to_ascii_lowercase())
                .unwrap_or_default();
            if ua.contains("clash") || ua.contains("mihomo") || ua.contains("stash") {
                fmt = "clash".into();
            } else if ua.contains("sing-box")
                || ua.contains("sfa")
                || ua.contains("sfi")
                || ua.contains("sfm")
            {
                fmt = "singbox".into();
            } else {
                fmt = "base64".into();
            }
        }

        match fmt.as_str() {
            "clash" => {
                let yaml = render_clash_yaml(&nodes);
                send_response(
                    &mut stream,
                    "200 OK",
                    "text/yaml; charset=utf-8",
                    &[],
                    yaml.as_bytes(),
                );
            }
            "singbox" => {
                let json_body = render_singbox_client_json(&nodes);
                send_response(
                    &mut stream,
                    "200 OK",
                    "application/json; charset=utf-8",
                    &[],
                    json_body.as_bytes(),
                );
            }
            _ => {
                let joined: Vec<String> = nodes.into_iter().map(|n| n.uri).collect();
                let b64 = base64_encode(joined.join("\n").as_bytes());
                send_response(
                    &mut stream,
                    "200 OK",
                    "text/plain; charset=utf-8",
                    &[],
                    b64.as_bytes(),
                );
            }
        }
        return;
    }

    if req.method == "GET" && req.path == "/api/status" {
        if !is_authenticated(&req, &env_map) {
            send_response(
                &mut stream,
                "401 Unauthorized",
                "application/json; charset=utf-8",
                &[],
                br#"{"ok":false,"error":"unauthorized"}"#,
            );
            return;
        }
        let nodes = parse_nodes(&base_dir, &env_map);
        let nodes_json: Vec<String> = nodes
            .iter()
            .map(|n| {
                format!(
                    r#"{{"id":"{}","core":"{}","protocol":"{}","transport":"{}","port":{},"sni":"{}","name":"{}","uri":"{}"}}"#,
                    json_escape(&n.id),
                    json_escape(&n.core),
                    json_escape(&n.protocol),
                    json_escape(&n.transport),
                    n.port,
                    json_escape(&n.sni),
                    json_escape(&n.name),
                    json_escape(&n.uri),
                )
            })
            .collect();

        let xray_status = get_service_status("xray-gateway");
        let xray_ver = get_binary_version(&base_dir.join("bin").join("xray"), "version");
        let sb_status = get_service_status("singbox-gateway");
        let sb_ver = get_binary_version(&base_dir.join("bin").join("sing-box"), "version");
        let sys_json = get_system_metrics_json();
        let pub_ip = get_public_ip(&env_map);
        let prefix = env_map
            .get("NODE_PREFIX")
            .map(|s| s.as_str())
            .unwrap_or("SelfHosted");
        let sub_token = env_map.get("SUB_TOKEN").map(|s| s.as_str()).unwrap_or("");

        let payload = format!(
            r#"{{"ok":true,"public_ip":"{}","node_prefix":"{}","system":{},"services":{{"xray":{{"status":"{}","version":"{}"}},"singbox":{{"status":"{}","version":"{}"}}}},"nodes":[{}],"sub_token":"{}"}}"#,
            json_escape(&pub_ip),
            json_escape(prefix),
            sys_json,
            json_escape(&xray_status),
            json_escape(&xray_ver),
            json_escape(&sb_status),
            json_escape(&sb_ver),
            nodes_json.join(","),
            json_escape(sub_token),
        );
        send_response(
            &mut stream,
            "200 OK",
            "application/json; charset=utf-8",
            &[],
            payload.as_bytes(),
        );
        return;
    }

    if req.method == "POST" && req.path == "/api/login" {
        let parsed = parse_json(&req.body);
        let pwd = parsed
            .as_ref()
            .and_then(|v| v.get("password"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let expected = env_map.get("PANEL_PASS").map(|s| s.as_str()).unwrap_or("");
        if !expected.is_empty() && const_time_eq(pwd, expected) {
            let sid = random_token(24);
            if let Ok(mut guard) = sessions().lock() {
                guard.insert(sid.clone(), now_secs() + SESSION_TTL_SECS);
            }
            let cookie = format!(
                "vpn_session={sid}; Path=/; HttpOnly; SameSite=Strict; Max-Age={SESSION_TTL_SECS}"
            );
            send_response(
                &mut stream,
                "200 OK",
                "application/json; charset=utf-8",
                &[("Set-Cookie", &cookie)],
                br#"{"ok":true}"#,
            );
        } else {
            send_response(
                &mut stream,
                "401 Unauthorized",
                "application/json; charset=utf-8",
                &[],
                r#"{"ok":false,"error":"密碼錯誤"}"#.as_bytes(),
            );
        }
        return;
    }

    if req.method == "POST" && req.path == "/api/logout" {
        send_response(
            &mut stream,
            "200 OK",
            "application/json; charset=utf-8",
            &[(
                "Set-Cookie",
                "vpn_session=; Path=/; HttpOnly; SameSite=Strict; Max-Age=0",
            )],
            br#"{"ok":true}"#,
        );
        return;
    }

    if !is_authenticated(&req, &env_map) {
        send_response(
            &mut stream,
            "401 Unauthorized",
            "application/json; charset=utf-8",
            &[],
            br#"{"ok":false,"error":"unauthorized"}"#,
        );
        return;
    }

    if req.method == "POST" && req.path == "/api/rotate" {
        let parsed = parse_json(&req.body);
        let reset_sub = parsed
            .as_ref()
            .and_then(|v| v.get("reset_sub_token"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let script = base_dir.join("rotate-key.sh");
        if !script.exists() {
            send_response(
                &mut stream,
                "500 Internal Server Error",
                "application/json; charset=utf-8",
                &[],
                br#"{"ok":false,"error":"rotate-key.sh not found"}"#,
            );
            return;
        }
        let mut cmd = Command::new("bash");
        cmd.arg(&script).current_dir(&base_dir);
        if reset_sub {
            cmd.env("RESET_SUB_TOKEN", "1");
        }
        match cmd.output() {
            Ok(out) => {
                if let Ok(mut guard) = pubkey_cache().lock() {
                    guard.clear();
                }
                let combined = format!(
                    "{}\n{}",
                    String::from_utf8_lossy(&out.stdout),
                    String::from_utf8_lossy(&out.stderr)
                );
                let payload = format!(
                    r#"{{"ok":{},"output":"{}"}}"#,
                    out.status.success(),
                    json_escape(combined.trim())
                );
                send_response(
                    &mut stream,
                    "200 OK",
                    "application/json; charset=utf-8",
                    &[],
                    payload.as_bytes(),
                );
            }
            Err(e) => {
                let payload = format!(r#"{{"ok":false,"error":"{}"}}"#, json_escape(&e.to_string()));
                send_response(
                    &mut stream,
                    "500 Internal Server Error",
                    "application/json; charset=utf-8",
                    &[],
                    payload.as_bytes(),
                );
            }
        }
        return;
    }

    if req.method == "POST" && req.path == "/api/restart" {
        let parsed = parse_json(&req.body);
        let svc = parsed
            .as_ref()
            .and_then(|v| v.get("service"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if svc != "xray-gateway" && svc != "singbox-gateway" {
            send_response(
                &mut stream,
                "400 Bad Request",
                "application/json; charset=utf-8",
                &[],
                br#"{"ok":false,"error":"invalid service"}"#,
            );
            return;
        }
        let unit = format!("{svc}.service");
        match Command::new("sudo")
            .args(["-n", "systemctl", "restart", &unit])
            .output()
        {
            Ok(out) if out.status.success() => {
                let payload = format!(r#"{{"ok":true,"message":"{svc} 已重啟"}}"#);
                send_response(
                    &mut stream,
                    "200 OK",
                    "application/json; charset=utf-8",
                    &[],
                    payload.as_bytes(),
                );
            }
            _ => {
                let msg = format!(
                    "無免密碼 sudo 權限，請在終端機執行 ./enable-root-setup.sh 或 sudo systemctl restart {unit}"
                );
                let payload = format!(r#"{{"ok":false,"error":"{}"}}"#, json_escape(&msg));
                send_response(
                    &mut stream,
                    "200 OK",
                    "application/json; charset=utf-8",
                    &[],
                    payload.as_bytes(),
                );
            }
        }
        return;
    }

    send_response(
        &mut stream,
        "404 Not Found",
        "application/json; charset=utf-8",
        &[],
        br#"{"ok":false,"error":"not_found"}"#,
    );
}

fn main() {
    let base_dir = resolve_base_dir();
    let mut env_map = load_env(&base_dir);
    let mut dirty = false;
    if env_map.get("PANEL_PASS").map(|s| s.is_empty()).unwrap_or(true) {
        env_map.insert("PANEL_PASS".into(), random_token(16));
        dirty = true;
    }
    if env_map.get("SUB_TOKEN").map(|s| s.is_empty()).unwrap_or(true) {
        env_map.insert("SUB_TOKEN".into(), random_token(24));
        dirty = true;
    }
    if dirty {
        save_env(&base_dir, &env_map);
    }

    let bind = env_map
        .get("PANEL_BIND")
        .cloned()
        .unwrap_or_else(|| "127.0.0.1".into());
    let port = env_map
        .get("PANEL_PORT")
        .cloned()
        .unwrap_or_else(|| "8090".into());
    let addr = format!("{bind}:{port}");

    let listener = TcpListener::bind(&addr).unwrap_or_else(|e| {
        eprintln!("Failed to bind {addr}: {e}");
        std::process::exit(1);
    });
    println!("VPN Panel (Rust) listening on http://{addr} (base: {})", base_dir.display());

    for incoming in listener.incoming() {
        if let Ok(stream) = incoming {
            let dir_clone = base_dir.clone();
            thread::spawn(move || handle_client(stream, dir_clone));
        }
    }
}
