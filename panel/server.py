#!/usr/bin/env python3
"""
Self-Hosted Dual-Core VPN Gateway Web Dashboard & Subscription Server.
Zero external dependencies (Python 3.9+ stdlib only).
"""

import base64
import hashlib
import hmac
import io
import json
import os
import re
import secrets
import shlex
import socket
import ssl
import subprocess
import tarfile
import time
import urllib.parse
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

BASE_DIR = Path(__file__).resolve().parent.parent
PANEL_DIR = Path(__file__).resolve().parent
ENV_FILE = BASE_DIR / ".env.local"
XRAY_CONFIG = BASE_DIR / "config.json"
SB_CONFIG = BASE_DIR / "singbox.json"
XRAY_BIN = BASE_DIR / "bin" / "xray"
SB_BIN = BASE_DIR / "bin" / "sing-box"

SESSION_TOKENS: dict[str, float] = {}
SESSION_TTL = 86400 * 7
PUBKEY_CACHE: dict[str, str] = {}
CACHED_PUBLIC_IP: str | None = None


def load_env() -> dict[str, str]:
    env = {
        "NODE_PREFIX": "SelfHosted",
        "REALITY_SNI": "learn.microsoft.com",
        "HY2_SNI": "www.bing.com",
        "PANEL_BIND": "127.0.0.1",
        "PANEL_PORT": "8090",
        "PANEL_PASS": "",
        "SUB_TOKEN": "",
        "PUBLIC_IP": "",
    }
    if ENV_FILE.exists():
        for line in ENV_FILE.read_text(encoding="utf-8").splitlines():
            line = line.strip()
            if not line or line.startswith("#") or "=" not in line:
                continue
            k, v = line.split("=", 1)
            env[k.strip()] = v.strip().strip('"').strip("'")
    return env


def save_env(env: dict[str, str]) -> None:
    lines = [f"{k}={v}" for k, v in env.items() if v != ""]
    ENV_FILE.write_text("\n".join(lines) + "\n", encoding="utf-8")
    os.chmod(ENV_FILE, 0o600)


def get_public_ip(env: dict[str, str]) -> str:
    global CACHED_PUBLIC_IP
    if env.get("PUBLIC_IP"):
        return env["PUBLIC_IP"]
    if CACHED_PUBLIC_IP:
        return CACHED_PUBLIC_IP
    for url in ("https://api.ipify.org", "https://ifconfig.me/ip"):
        try:
            with urllib.request.urlopen(url, timeout=3) as resp:
                ip = resp.read().decode("utf-8").strip()
                if ip:
                    CACHED_PUBLIC_IP = ip
                    return ip
        except Exception:
            continue
    return "YOUR_SERVER_IP"


def hy2_pin() -> str:
    """certs/hy2.crt 的 SHA-256 指紋（小寫 hex），讀不到時回傳空字串。"""
    try:
        pem = (BASE_DIR / "certs" / "hy2.crt").read_text(encoding="ascii")
        return hashlib.sha256(ssl.PEM_cert_to_DER_cert(pem)).hexdigest()
    except Exception:
        return ""


def hy2_tls_param() -> str:
    # 自簽憑證沒有 SAN，必須 insecure=1；pinSHA256 另外強制比對憑證指紋
    pin = hy2_pin()
    return f"insecure=1&pinSHA256={pin}" if pin else "insecure=1"


def derive_xray_pubkey(priv_key: str) -> str:
    if priv_key in PUBKEY_CACHE:
        return PUBKEY_CACHE[priv_key]
    if XRAY_BIN.exists():
        try:
            out = subprocess.check_output(
                [str(XRAY_BIN), "x25519", "-i", priv_key],
                text=True,
                stderr=subprocess.DEVNULL,
                timeout=3,
            )
            for line in out.splitlines():
                if "PublicKey" in line:
                    pub = line.split()[-1].strip()
                    PUBKEY_CACHE[priv_key] = pub
                    return pub
        except Exception:
            pass
    return "UNKNOWN_PUBKEY"


def parse_nodes(env: dict[str, str]) -> list[dict]:
    nodes: list[dict] = []
    ip = get_public_ip(env)
    prefix = env.get("NODE_PREFIX", "SelfHosted")
    hy2_sni = env.get("HY2_SNI", "www.bing.com")

    if XRAY_CONFIG.exists():
        try:
            xcfg = json.loads(XRAY_CONFIG.read_text(encoding="utf-8"))
            for inb in xcfg.get("inbounds", []):
                proto = inb.get("protocol")
                port = inb.get("port")
                stream = inb.get("streamSettings", {})
                if proto == "vless" and stream.get("security") == "reality":
                    client = inb.get("settings", {}).get("clients", [{}])[0]
                    uuid = client.get("id", "")
                    flow = client.get("flow", "xtls-rprx-vision")
                    rset = stream.get("realitySettings", {})
                    sni = (rset.get("serverNames") or ["learn.microsoft.com"])[0]
                    sid = (rset.get("shortIds") or [""])[0]
                    pbk = derive_xray_pubkey(rset.get("privateKey", ""))
                    name = f"{prefix}-Xray-Reality"
                    uri = (
                        f"vless://{uuid}@{ip}:{port}?encryption=none&flow={flow}"
                        f"&security=reality&sni={sni}&fp=chrome&pbk={pbk}&sid={sid}&type=tcp#{urllib.parse.quote(name)}"
                    )
                    nodes.append({
                        "id": "xray-reality",
                        "core": "Xray-core",
                        "protocol": "VLESS + Reality",
                        "transport": "TCP",
                        "port": port,
                        "sni": sni,
                        "name": name,
                        "uri": uri,
                        "meta": {
                            "type": "vless",
                            "server": ip,
                            "port": port,
                            "uuid": uuid,
                            "flow": flow,
                            "sni": sni,
                            "pbk": pbk,
                            "sid": sid,
                        },
                    })
                elif proto == "hysteria":
                    client = inb.get("settings", {}).get("clients", [{}])[0]
                    auth = client.get("auth", "")
                    name = f"{prefix}-Xray-Hysteria2"
                    uri = f"hysteria2://{auth}@{ip}:{port}?sni={hy2_sni}&{hy2_tls_param()}#{urllib.parse.quote(name)}"
                    nodes.append({
                        "id": "xray-hysteria2",
                        "core": "Xray-core",
                        "protocol": "Hysteria 2",
                        "transport": "UDP / QUIC",
                        "port": port,
                        "sni": hy2_sni,
                        "name": name,
                        "uri": uri,
                        "meta": {
                            "type": "hysteria2",
                            "server": ip,
                            "port": port,
                            "password": auth,
                            "sni": hy2_sni,
                        },
                    })
        except Exception:
            pass

    if SB_CONFIG.exists():
        try:
            scfg = json.loads(SB_CONFIG.read_text(encoding="utf-8"))
            for inb in scfg.get("inbounds", []):
                itype = inb.get("type")
                port = inb.get("listen_port")
                tls = inb.get("tls", {})
                if itype == "vless" and tls.get("reality", {}).get("enabled"):
                    user = (inb.get("users") or [{}])[0]
                    uuid = user.get("uuid", "")
                    flow = user.get("flow", "xtls-rprx-vision")
                    sni = tls.get("server_name", "learn.microsoft.com")
                    rset = tls.get("reality", {})
                    sid = (rset.get("short_id") or [""])[0]
                    pbk = derive_xray_pubkey(rset.get("private_key", ""))
                    name = f"{prefix}-SB-Reality"
                    uri = (
                        f"vless://{uuid}@{ip}:{port}?encryption=none&flow={flow}"
                        f"&security=reality&sni={sni}&fp=chrome&pbk={pbk}&sid={sid}&type=tcp#{urllib.parse.quote(name)}"
                    )
                    nodes.append({
                        "id": "sb-reality",
                        "core": "sing-box",
                        "protocol": "VLESS + Reality",
                        "transport": "TCP",
                        "port": port,
                        "sni": sni,
                        "name": name,
                        "uri": uri,
                        "meta": {
                            "type": "vless",
                            "server": ip,
                            "port": port,
                            "uuid": uuid,
                            "flow": flow,
                            "sni": sni,
                            "pbk": pbk,
                            "sid": sid,
                        },
                    })
                elif itype == "hysteria2":
                    user = (inb.get("users") or [{}])[0]
                    pwd = user.get("password", "")
                    sni = tls.get("server_name", hy2_sni)
                    name = f"{prefix}-SB-Hysteria2"
                    uri = f"hysteria2://{pwd}@{ip}:{port}?sni={sni}&{hy2_tls_param()}#{urllib.parse.quote(name)}"
                    nodes.append({
                        "id": "sb-hysteria2",
                        "core": "sing-box",
                        "protocol": "Hysteria 2",
                        "transport": "UDP / QUIC",
                        "port": port,
                        "sni": sni,
                        "name": name,
                        "uri": uri,
                        "meta": {
                            "type": "hysteria2",
                            "server": ip,
                            "port": port,
                            "password": pwd,
                            "sni": sni,
                        },
                    })
                elif itype == "anytls":
                    user = (inb.get("users") or [{}])[0]
                    pwd = user.get("password", "")
                    sni = tls.get("server_name", hy2_sni)
                    name = f"{prefix}-SB-AnyTLS"
                    uri = f"anytls://{pwd}@{ip}:{port}?sni={sni}&insecure=1#{urllib.parse.quote(name)}"
                    nodes.append({
                        "id": "sb-anytls",
                        "core": "sing-box",
                        "protocol": "AnyTLS",
                        "transport": "TCP / Padding",
                        "port": port,
                        "sni": sni,
                        "name": name,
                        "uri": uri,
                        "meta": {
                            "type": "anytls",
                            "server": ip,
                            "port": port,
                            "password": pwd,
                            "sni": sni,
                        },
                    })
        except Exception:
            pass

    if is_controller(env):
        # 控制端本身不是 VPN 節點：本機設定只當範本，實際節點全部來自 nodes.json
        return clone_for_remote_nodes(nodes, load_node_entries(env), include_local=True)
    return nodes + clone_for_remote_nodes(nodes, load_node_entries(env), include_local=False)


def is_controller(env: dict[str, str]) -> bool:
    return env.get("PANEL_MODE", "").strip().lower() == "controller"


def load_node_entries(env: dict[str, str]) -> list[dict]:
    """讀取 nodes.json 中啟用且 host 有效的節點。"""
    nodes_file = BASE_DIR / env.get("NODES_FILE", "nodes.json")
    if not nodes_file.exists():
        return []
    try:
        entries = json.loads(nodes_file.read_text(encoding="utf-8"))
    except Exception:
        return []
    if not isinstance(entries, list):
        return []
    valid = []
    for entry in entries:
        if not isinstance(entry, dict) or not entry.get("enabled", True):
            continue
        host = str(entry.get("host", "")).strip()
        if not host or host in ("YOUR_SERVER_IP", "203.0.113.10"):
            continue
        valid.append(entry)
    return valid


def clone_for_remote_nodes(templates: list[dict], entries: list[dict], include_local: bool) -> list[dict]:
    """把範本節點複製到每台節點主機，改寫 server、連結與名稱（含 meta，供 Clash／sing-box 使用）。"""
    cloned: list[dict] = []
    for entry in entries:
        if entry.get("local", False) and not include_local:
            continue
        host = str(entry.get("host", "")).strip()
        label = str(entry.get("name") or entry.get("id") or host).strip()
        for base_node in templates:
            name = f"{label}-{base_node['name']}"
            uri = re.sub(r"@[^:/?#]+(:\d+)", lambda m: f"@{host}{m.group(1)}", base_node["uri"], count=1)
            uri = uri.rsplit("#", 1)[0] + "#" + urllib.parse.quote(name)
            meta = dict(base_node["meta"])
            meta["server"] = host
            cloned.append({
                **base_node,
                "id": f"{entry.get('id', host)}-{base_node['id']}",
                "kind": base_node.get("kind", base_node["id"]),
                "name": name,
                "uri": uri,
                "meta": meta,
                "node_id": str(entry.get("id", host)),
            })
    return cloned


PROTOCOL_PRIORITY = {"xray-reality": 0, "sb-reality": 1, "xray-hysteria2": 2, "sb-hysteria2": 3, "sb-anytls": 4}


def failover_order(nodes: list[dict]) -> list[dict]:
    """失效切換順序：依 nodes.json 的主機順序，同一台主機內 Reality 優先，再 Hysteria 2、AnyTLS。"""
    host_rank: dict[str, int] = {}
    for n in nodes:
        host_rank.setdefault(n["meta"]["server"], len(host_rank))

    def key(n: dict) -> tuple[int, int]:
        return host_rank[n["meta"]["server"]], PROTOCOL_PRIORITY.get(n.get("kind", n["id"]), 9)

    return sorted(nodes, key=key)


def render_clash_yaml(nodes: list[dict]) -> str:
    proxies_yaml = []
    names = []
    for n in nodes:
        m = n["meta"]
        name = n["name"]
        names.append(f"      - {name}")
        if m["type"] == "vless":
            proxies_yaml.append(
                f"  - name: {name}\n"
                f"    type: vless\n"
                f"    server: {m['server']}\n"
                f"    port: {m['port']}\n"
                f"    uuid: {m['uuid']}\n"
                f"    network: tcp\n"
                f"    tls: true\n"
                f"    udp: true\n"
                f"    flow: {m['flow']}\n"
                f"    servername: {m['sni']}\n"
                f"    client-fingerprint: chrome\n"
                f"    reality-opts:\n"
                f"      public-key: {m['pbk']}\n"
                f"      short-id: {m['sid']}"
            )
        elif m["type"] == "hysteria2":
            proxies_yaml.append(
                f"  - name: {name}\n"
                f"    type: hysteria2\n"
                f"    server: {m['server']}\n"
                f"    port: {m['port']}\n"
                f"    password: {m['password']}\n"
                f"    sni: {m['sni']}\n"
                f"    skip-cert-verify: true"
                + (f"\n    fingerprint: {hy2_pin()}" if hy2_pin() else "")
            )
        elif m["type"] == "anytls":
            proxies_yaml.append(
                f"  - name: {name}\n"
                f"    type: anytls\n"
                f"    server: {m['server']}\n"
                f"    port: {m['port']}\n"
                f"    password: {m['password']}\n"
                f"    sni: {m['sni']}\n"
                f"    client-fingerprint: chrome\n"
                f"    skip-cert-verify: true"
            )

    names_block = "\n".join(names)
    failover_block = "\n".join(f"      - {n['name']}" for n in failover_order(nodes))
    proxies_block = "\n".join(proxies_yaml)
    return (
        "mixed-port: 7890\n"
        "allow-lan: false\n"
        "mode: rule\n"
        "log-level: warning\n"
        "ipv6: false\n\n"
        f"proxies:\n{proxies_block}\n\n"
        "proxy-groups:\n"
        "  - name: Proxy\n"
        "    type: select\n"
        "    proxies:\n"
        "      - Auto-Failover\n"
        "      - Auto-Fastest\n"
        f"{names_block}\n"
        "      - DIRECT\n"
        "  - name: Auto-Failover\n"
        "    type: fallback\n"
        "    url: https://www.gstatic.com/generate_204\n"
        "    interval: 120\n"
        "    proxies:\n"
        f"{failover_block}\n"
        "  - name: Auto-Fastest\n"
        "    type: url-test\n"
        "    url: https://www.gstatic.com/generate_204\n"
        "    interval: 300\n"
        "    tolerance: 50\n"
        "    proxies:\n"
        f"{names_block}\n\n"
        "rules:\n"
        "  - GEOIP,LAN,DIRECT,no-resolve\n"
        "  - DOMAIN-SUFFIX,edu.cn,DIRECT\n"
        "  - DOMAIN-SUFFIX,cn,DIRECT\n"
        "  - GEOIP,CN,DIRECT\n"
        "  - MATCH,Proxy\n"
    )


def render_singbox_client_json(nodes: list[dict]) -> str:
    outbounds = []
    tags = []
    for n in nodes:
        m = n["meta"]
        tag = n["name"]
        tags.append(tag)
        if m["type"] == "vless":
            outbounds.append({
                "type": "vless",
                "tag": tag,
                "server": m["server"],
                "server_port": m["port"],
                "uuid": m["uuid"],
                "flow": m["flow"],
                "tls": {
                    "enabled": True,
                    "server_name": m["sni"],
                    "utls": {"enabled": True, "fingerprint": "chrome"},
                    "reality": {
                        "enabled": True,
                        "public_key": m["pbk"],
                        "short_id": m["sid"],
                    },
                },
            })
        elif m["type"] == "hysteria2":
            outbounds.append({
                "type": "hysteria2",
                "tag": tag,
                "server": m["server"],
                "server_port": m["port"],
                "password": m["password"],
                "tls": {
                    "enabled": True,
                    "server_name": m["sni"],
                    "insecure": True,
                },
            })
        elif m["type"] == "anytls":
            outbounds.append({
                "type": "anytls",
                "tag": tag,
                "server": m["server"],
                "server_port": m["port"],
                "password": m["password"],
                "tls": {
                    "enabled": True,
                    "server_name": m["sni"],
                    "utls": {"enabled": True, "fingerprint": "chrome"},
                    "insecure": True,
                },
            })

    selector = {
        "type": "selector",
        "tag": "Proxy",
        "outbounds": ["Auto-Fastest", *tags, "direct"],
        "default": "Auto-Fastest",
    }
    urltest = {
        "type": "urltest",
        "tag": "Auto-Fastest",
        "outbounds": tags,
        "url": "https://www.gstatic.com/generate_204",
        "interval": "5m",
        "tolerance": 50,
    }
    cfg = {
        "log": {"level": "warn"},
        "outbounds": [selector, urltest, *outbounds, {"type": "direct", "tag": "direct"}],
        "route": {
            "rules": [
                {"ip_is_private": True, "outbound": "direct"},
                {"domain_suffix": [".cn", ".edu.cn"], "outbound": "direct"},
            ],
            "final": "Proxy",
        },
    }
    return json.dumps(cfg, indent=2, ensure_ascii=False)


def get_service_status(unit: str) -> str:
    try:
        res = subprocess.run(
            ["systemctl", "is-active", f"{unit}.service"],
            capture_output=True,
            text=True,
            timeout=2,
        )
        state = res.stdout.strip()
        if state:
            return state
    except Exception:
        pass
    return "unknown"


def get_binary_version(binary: Path, arg: str) -> str:
    if not binary.exists():
        return "not-installed"
    try:
        out = subprocess.check_output([str(binary), arg], text=True, stderr=subprocess.DEVNULL, timeout=2)
        first = out.splitlines()[0].strip() if out else "installed"
        return first[:48]
    except Exception:
        return "installed"


def get_system_metrics() -> dict:
    hostname = socket.gethostname()
    tcp_cc = "unknown"
    rmem_max = "unknown"
    try:
        tcp_cc = Path("/proc/sys/net/ipv4/tcp_congestion_control").read_text().strip()
        rmem_max = Path("/proc/sys/net/core/rmem_max").read_text().strip()
    except Exception:
        pass

    uptime_str = "unknown"
    try:
        secs = int(float(Path("/proc/uptime").read_text().split()[0]))
        days, rem = divmod(secs, 86400)
        hours, rem = divmod(rem, 3600)
        mins, _ = divmod(rem, 60)
        uptime_str = f"{days}d {hours}h {mins}m"
    except Exception:
        pass

    mem_used, mem_total = 0, 0
    try:
        info = {}
        for line in Path("/proc/meminfo").read_text().splitlines():
            parts = line.split()
            if len(parts) >= 2:
                info[parts[0].rstrip(":")] = int(parts[1])
        mem_total = info.get("MemTotal", 0) // 1024
        mem_avail = info.get("MemAvailable", info.get("MemFree", 0)) // 1024
        mem_used = max(0, mem_total - mem_avail)
    except Exception:
        pass

    listening = []
    try:
        out = subprocess.check_output(["ss", "-tuln"], text=True, stderr=subprocess.DEVNULL, timeout=2)
        for line in out.splitlines()[1:]:
            cols = line.split()
            if len(cols) >= 5:
                proto = cols[0].upper()
                addr = cols[4]
                m = re.search(r":(\d+)$", addr)
                if m:
                    p = int(m.group(1))
                    if p in (443, 8443, 9443, 9444, 8080, 8090):
                        listening.append(f"{proto}:{p}")
    except Exception:
        pass

    return {
        "hostname": hostname,
        "uptime": uptime_str,
        "mem_used_mb": mem_used,
        "mem_total_mb": mem_total,
        "tcp_cc": tcp_cc,
        "rmem_max": rmem_max,
        "listening_ports": sorted(set(listening)),
    }


# ---------- 控制端模式（PANEL_MODE=controller）：透過 SSH 管理 nodes.json 中的節點 ----------

REMOTE_STATUS_SCRIPT = r"""
x=$(systemctl is-active xray-gateway.service 2>/dev/null || true)
s=$(systemctl is-active singbox-gateway.service 2>/dev/null || true)
cc=$(cat /proc/sys/net/ipv4/tcp_congestion_control 2>/dev/null || echo unknown)
up=$(cut -d. -f1 /proc/uptime 2>/dev/null || echo 0)
mt=$(awk '/MemTotal/ {print int($2/1024)}' /proc/meminfo)
ma=$(awk '/MemAvailable/ {print int($2/1024)}' /proc/meminfo)
echo "$x|$s|$cc|$up|$mt|$ma|$(hostname)"
"""


def ssh_base(entry: dict) -> list[str]:
    key = os.path.expanduser(str(entry.get("ssh_key", "~/.ssh/vpn_nodes_ed25519")))
    user = str(entry.get("ssh_user", "ubuntu")).strip()
    return [
        "ssh", "-i", key, "-p", str(entry.get("ssh_port", 22)),
        "-o", "BatchMode=yes", "-o", "ConnectTimeout=8", "-o", "StrictHostKeyChecking=accept-new",
        f"{user}@{str(entry.get('host', '')).strip()}",
    ]


def remote_node_status(entry: dict) -> dict:
    status = {
        "id": str(entry.get("id", entry.get("host"))),
        "name": str(entry.get("name") or entry.get("id") or entry.get("host")),
        "host": str(entry.get("host", "")),
        "reachable": False,
        "xray": "unknown",
        "singbox": "unknown",
    }
    try:
        res = subprocess.run([*ssh_base(entry), REMOTE_STATUS_SCRIPT], capture_output=True, text=True, timeout=15)
        parts = res.stdout.strip().splitlines()[-1].split("|") if res.stdout.strip() else []
        if res.returncode == 0 and len(parts) == 7:
            secs = int(parts[3] or 0)
            mem_total, mem_avail = int(parts[4] or 0), int(parts[5] or 0)
            status.update({
                "reachable": True,
                "xray": parts[0] or "unknown",
                "singbox": parts[1] or "unknown",
                "tcp_cc": parts[2],
                "uptime": f"{secs // 86400}d {secs % 86400 // 3600}h {secs % 3600 // 60}m",
                "mem_used_mb": max(0, mem_total - mem_avail),
                "mem_total_mb": mem_total,
                "hostname": parts[6],
            })
    except Exception:
        pass
    return status


def restart_remote_service(entry: dict, svc: str) -> tuple[bool, str]:
    try:
        res = subprocess.run(
            [*ssh_base(entry), f"sudo -n systemctl restart {svc}.service"],
            capture_output=True, text=True, timeout=20,
        )
        return res.returncode == 0, (res.stderr or res.stdout).strip()
    except Exception as exc:
        return False, str(exc)


def render_subscription_files(nodes: list[dict]) -> dict[str, str]:
    uris = "\n".join(n["uri"] for n in nodes)
    return {
        "clash.yaml": render_clash_yaml(nodes),
        "singbox.json": render_singbox_client_json(nodes),
        "base64.txt": base64.b64encode(uris.encode("utf-8")).decode("ascii"),
    }


PUBLISH_MARKER = ".vpn-sub"


def publish_subscription(env: dict[str, str]) -> tuple[bool, str]:
    """把訂閱檔推到 SUB_PUBLISH_NODE 的 SUB_PUBLISH_DIR/<SUB_TOKEN>/，並移除舊 token 的目錄。"""
    node_id = env.get("SUB_PUBLISH_NODE", "").strip()
    publish_dir = env.get("SUB_PUBLISH_DIR", "").strip().rstrip("/")
    token = env.get("SUB_TOKEN", "").strip()
    if not node_id or not publish_dir or not token:
        return False, "未設定 SUB_PUBLISH_NODE／SUB_PUBLISH_DIR 或 SUB_TOKEN，略過發佈"
    if (
        not re.fullmatch(r"[A-Za-z0-9_\-]{16,}", token)
        or not re.fullmatch(r"(/[A-Za-z0-9._\-]+){2,}", publish_dir)
        or any(part in (".", "..") for part in publish_dir.split("/"))
    ):
        return False, "SUB_TOKEN 或 SUB_PUBLISH_DIR 格式不安全，拒絕發佈"
    entry = next((e for e in load_node_entries(env) if str(e.get("id")) == node_id), None)
    if entry is None:
        return False, f"nodes.json 找不到發佈節點 {node_id}"

    nodes = parse_nodes(env)
    if not nodes:
        return False, "沒有任何可用節點，拒絕發佈空的訂閱"
    files = render_subscription_files(nodes)
    # 標記檔：清理舊 token 時只刪有這個標記的目錄，不會誤刪發佈目錄裡的其他東西
    files[PUBLISH_MARKER] = "selfhosted-vpn subscription\n"
    # 以 tar 串流一次送出，避免逐檔 scp；遠端先寫入暫存目錄再原子替換
    buf = io.BytesIO()
    with tarfile.open(fileobj=buf, mode="w") as tar:
        for name, content in files.items():
            data = content.encode("utf-8")
            info = tarfile.TarInfo(name=name)
            info.size = len(data)
            info.mode = 0o644
            tar.addfile(info, io.BytesIO(data))
    q_dir = shlex.quote(publish_dir)
    q_tok = shlex.quote(token)
    remote = (
        f"set -e; d={q_dir}; t={q_tok}; tmp=$(mktemp -d \"$d/.pub.XXXXXX\"); "
        f"tar -xf - -C \"$tmp\"; chmod 755 \"$tmp\"; rm -rf \"$d/$t\"; mv \"$tmp\" \"$d/$t\"; "
        f"for o in \"$d\"/*/; do o=${{o%/}}; [ \"$o\" = \"$d/$t\" ] && continue; "
        f"[ -f \"$o/{PUBLISH_MARKER}\" ] && [ ! -L \"$o\" ] && rm -rf -- \"$o\"; done; true"
    )
    try:
        res = subprocess.run([*ssh_base(entry), remote], input=buf.getvalue(), capture_output=True, timeout=30)
        if res.returncode != 0:
            return False, res.stderr.decode("utf-8", "replace").strip() or f"exit {res.returncode}"
    except Exception as exc:
        return False, str(exc)
    return True, f"已發佈 {len(files)} 個訂閱檔到 {node_id}"


def public_sub_base(env: dict[str, str]) -> str:
    base = env.get("SUB_PUBLIC_BASE", "").strip().rstrip("/")
    return f"{base}/{env.get('SUB_TOKEN', '')}" if base else ""


class PanelHandler(BaseHTTPRequestHandler):
    def log_message(self, format: str, *args) -> None:
        return

    def _send_json(self, code: int, payload: dict, extra_headers: dict | None = None) -> None:
        body = json.dumps(payload, ensure_ascii=False).encode("utf-8")
        self.send_response(code)
        self.send_header("Content-Type", "application/json; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Cache-Control", "no-store")
        if extra_headers:
            for k, v in extra_headers.items():
                self.send_header(k, v)
        self.end_headers()
        self.wfile.write(body)

    def _send_text(self, code: int, text: str, content_type: str = "text/plain; charset=utf-8") -> None:
        body = text.encode("utf-8")
        self.send_response(code)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        self.wfile.write(body)

    def _is_authenticated(self, env: dict[str, str]) -> bool:
        panel_pass = env.get("PANEL_PASS", "")
        if not panel_pass:
            return False

        auth = self.headers.get("Authorization", "")
        if auth.startswith("Bearer "):
            token = auth[7:].strip()
            if hmac.compare_digest(token, panel_pass):
                return True

        cookie_header = self.headers.get("Cookie", "")
        for part in cookie_header.split(";"):
            part = part.strip()
            if part.startswith("vpn_session="):
                sid = part.split("=", 1)[1]
                exp = SESSION_TOKENS.get(sid)
                if exp and exp > time.time():
                    return True
        return False

    def _read_json_body(self) -> dict:
        try:
            length = int(self.headers.get("Content-Length", "0"))
            if length <= 0 or length > 65536:
                return {}
            raw = self.rfile.read(length).decode("utf-8")
            return json.loads(raw)
        except Exception:
            return {}

    def do_GET(self) -> None:
        parsed = urllib.parse.urlparse(self.path)
        path = parsed.path
        qs = urllib.parse.parse_qs(parsed.query)
        env = load_env()

        if path == "/" or path == "/index.html":
            html_file = PANEL_DIR / "index.html"
            if html_file.exists():
                self._send_text(200, html_file.read_text(encoding="utf-8"), "text/html; charset=utf-8")
            else:
                self._send_text(404, "index.html not found")
            return

        if path.startswith("/sub/"):
            req_token = path[len("/sub/"):].strip("/")
            sub_token = env.get("SUB_TOKEN", "")
            if not sub_token or not req_token or not hmac.compare_digest(req_token, sub_token):
                self._send_text(403, "Invalid subscription token")
                return

            nodes = parse_nodes(env)
            fmt = (qs.get("format") or [""])[0].lower()
            if not fmt:
                ua = self.headers.get("User-Agent", "").lower()
                if any(k in ua for k in ("clash", "mihomo", "stash")):
                    fmt = "clash"
                elif any(k in ua for k in ("sing-box", "sfa", "sfi", "sfm")):
                    fmt = "singbox"
                else:
                    fmt = "base64"

            if fmt == "clash":
                self._send_text(200, render_clash_yaml(nodes), "text/yaml; charset=utf-8")
            elif fmt == "singbox":
                self._send_text(200, render_singbox_client_json(nodes), "application/json; charset=utf-8")
            else:
                uris = "\n".join(n["uri"] for n in nodes)
                b64 = base64.b64encode(uris.encode("utf-8")).decode("ascii")
                self._send_text(200, b64, "text/plain; charset=utf-8")
            return

        if path == "/api/status":
            if not self._is_authenticated(env):
                self._send_json(401, {"ok": False, "error": "unauthorized"})
                return
            nodes = parse_nodes(env)
            sub_token = env.get("SUB_TOKEN", "")
            if is_controller(env):
                hosts = [remote_node_status(e) for e in load_node_entries(env)]

                def overall(key: str) -> str:
                    states = [h[key] for h in hosts]
                    if states and all(s == "active" for s in states):
                        return "active"
                    return " / ".join(f"{h['name']}: {h[key]}" for h in hosts) or "no-nodes"

                self._send_json(
                    200,
                    {
                        "ok": True,
                        "mode": "controller",
                        "public_ip": ", ".join(h["host"] for h in hosts),
                        "node_prefix": env.get("NODE_PREFIX", "SelfHosted"),
                        "system": {
                            "hostname": f"控制端（{len(hosts)} 台節點）",
                            "tcp_cc": "bbr" if hosts and all(h.get("tcp_cc") == "bbr" for h in hosts) else "mixed",
                            "uptime": " / ".join(f"{h['name']}: {h.get('uptime', '無法連線')}" for h in hosts),
                            "mem_used_mb": sum(h.get("mem_used_mb", 0) for h in hosts),
                            "mem_total_mb": sum(h.get("mem_total_mb", 0) for h in hosts),
                            "listening_ports": [f"{h['name']}: {'可連線' if h['reachable'] else '無法連線'}" for h in hosts],
                            "rmem_max": "-",
                        },
                        "services": {
                            "xray": {"status": overall("xray"), "version": "各節點"},
                            "singbox": {"status": overall("singbox"), "version": "各節點"},
                        },
                        "hosts": hosts,
                        "nodes": [{k: v for k, v in n.items() if k != "meta"} for n in nodes],
                        "sub_token": sub_token,
                        "sub_base": public_sub_base(env),
                    },
                )
                return
            self._send_json(
                200,
                {
                    "ok": True,
                    "public_ip": get_public_ip(env),
                    "node_prefix": env.get("NODE_PREFIX", "SelfHosted"),
                    "system": get_system_metrics(),
                    "services": {
                        "xray": {
                            "status": get_service_status("xray-gateway"),
                            "version": get_binary_version(XRAY_BIN, "version"),
                        },
                        "singbox": {
                            "status": get_service_status("singbox-gateway"),
                            "version": get_binary_version(SB_BIN, "version"),
                        },
                    },
                    "nodes": [{k: v for k, v in n.items() if k != "meta"} for n in nodes],
                    "sub_token": sub_token,
                },
            )
            return

        self._send_json(404, {"ok": False, "error": "not_found"})

    def do_POST(self) -> None:
        parsed = urllib.parse.urlparse(self.path)
        path = parsed.path
        env = load_env()

        if path == "/api/login":
            data = self._read_json_body()
            pwd = str(data.get("password", ""))
            expected = env.get("PANEL_PASS", "")
            if expected and hmac.compare_digest(pwd, expected):
                sid = secrets.token_urlsafe(32)
                SESSION_TOKENS[sid] = time.time() + SESSION_TTL
                self._send_json(
                    200,
                    {"ok": True},
                    {"Set-Cookie": f"vpn_session={sid}; Path=/; HttpOnly; SameSite=Strict; Max-Age={SESSION_TTL}"},
                )
            else:
                self._send_json(401, {"ok": False, "error": "密碼錯誤"})
            return

        if path == "/api/logout":
            self._send_json(
                200,
                {"ok": True},
                {"Set-Cookie": "vpn_session=; Path=/; HttpOnly; SameSite=Strict; Max-Age=0"},
            )
            return

        if not self._is_authenticated(env):
            self._send_json(401, {"ok": False, "error": "unauthorized"})
            return

        if path == "/api/rotate":
            data = self._read_json_body()
            rotate_script = BASE_DIR / "rotate-key.sh"
            if not rotate_script.exists():
                self._send_json(500, {"ok": False, "error": "rotate-key.sh not found"})
                return
            cmd_env = os.environ.copy()
            if data.get("reset_sub_token"):
                cmd_env["RESET_SUB_TOKEN"] = "1"
            try:
                res = subprocess.run(
                    ["bash", str(rotate_script)],
                    cwd=str(BASE_DIR),
                    env=cmd_env,
                    capture_output=True,
                    text=True,
                    timeout=120 if is_controller(env) else 15,
                )
                PUBKEY_CACHE.clear()
                output = (res.stdout + "\n" + res.stderr).strip()
                ok = res.returncode == 0
                if ok and is_controller(env):
                    pub_ok, pub_msg = publish_subscription(load_env())
                    output += "\n" + pub_msg
                    ok = pub_ok
                self._send_json(200, {"ok": ok, "output": output})
            except Exception as exc:
                self._send_json(500, {"ok": False, "error": str(exc)})
            return

        if path == "/api/publish":
            ok, msg = publish_subscription(env)
            self._send_json(200, {"ok": ok, "message" if ok else "error": msg})
            return

        if path == "/api/restart":
            data = self._read_json_body()
            svc = data.get("service", "")
            if svc not in ("xray-gateway", "singbox-gateway"):
                self._send_json(400, {"ok": False, "error": "invalid service"})
                return
            if is_controller(env):
                results = [(e, *restart_remote_service(e, svc)) for e in load_node_entries(env)]
                failed = [f"{e.get('name') or e.get('id')}: {msg or '失敗'}" for e, ok, msg in results if not ok]
                if failed:
                    self._send_json(200, {"ok": False, "error": "部分節點重啟失敗：" + "；".join(failed)})
                else:
                    self._send_json(200, {"ok": True, "message": f"{svc} 已在 {len(results)} 台節點重啟"})
                return
            try:
                res = subprocess.run(
                    ["sudo", "-n", "systemctl", "restart", f"{svc}.service"],
                    capture_output=True,
                    text=True,
                    timeout=10,
                )
                if res.returncode == 0:
                    self._send_json(200, {"ok": True, "message": f"{svc} 已重啟"})
                else:
                    self._send_json(
                        200,
                        {
                            "ok": False,
                            "error": "無免密碼 sudo 權限，請在終端機執行 ./enable-root-setup.sh 或 sudo systemctl restart "
                            + f"{svc}.service",
                        },
                    )
            except Exception as exc:
                self._send_json(500, {"ok": False, "error": str(exc)})
            return

        self._send_json(404, {"ok": False, "error": "not_found"})


def main() -> None:
    env = load_env()
    if not env.get("PANEL_PASS") or not env.get("SUB_TOKEN"):
        if not env.get("PANEL_PASS"):
            env["PANEL_PASS"] = secrets.token_urlsafe(16)
        if not env.get("SUB_TOKEN"):
            env["SUB_TOKEN"] = secrets.token_urlsafe(24)
        save_env(env)

    bind = env.get("PANEL_BIND", "127.0.0.1")
    port = int(env.get("PANEL_PORT", "8090"))
    server = ThreadingHTTPServer((bind, port), PanelHandler)
    print(f"VPN Panel listening on http://{bind}:{port}")
    server.serve_forever()


if __name__ == "__main__":
    main()
