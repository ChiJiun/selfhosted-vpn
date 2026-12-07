#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")"

NODES_FILE="${NODES_FILE:-nodes.json}"
DRY_RUN="${DRY_RUN:-0}"

if [[ ! -f "${NODES_FILE}" ]]; then
    echo "找不到 ${NODES_FILE}（可先複製 nodes.example.json 為 nodes.json 並填入遠端 VM 資訊）"
    exit 1
fi

if [[ ! -f "config.json" || ! -f "singbox.json" ]]; then
    echo "找不到本機 config.json 或 singbox.json，請先執行 ./install.sh"
    exit 1
fi

python3 - <<PY
import json, os, shlex, subprocess, sys
from pathlib import Path

nodes_path = Path(os.environ["NODES_FILE"])
dry_run = os.environ.get("DRY_RUN", "0") == "1"
base_dir = Path.cwd()

nodes = json.loads(nodes_path.read_text(encoding="utf-8"))
if not isinstance(nodes, list):
    print("nodes.json 格式必須為陣列", file=sys.stderr)
    sys.exit(1)

sync_files = ["config.json", "singbox.json"]
if (base_dir / "certs").is_dir():
    sync_files.append("certs")

for n in nodes:
    if not n.get("enabled", True):
        print(f"[跳過] {n.get('id', 'unknown')}（enabled=false）")
        continue
    if n.get("local", False):
        print(f"[本機] {n.get('id', 'local')} 已使用本機設定檔，無需 SSH 推送")
        continue

    nid = n.get("id") or n.get("host")
    host = n.get("host", "").strip()
    user = n.get("ssh_user", "ubuntu").strip()
    port = str(n.get("ssh_port", 22))
    key = os.path.expanduser(n.get("ssh_key", "~/.ssh/vpn_nodes_ed25519"))
    remote_dir = n.get("remote_dir", "/opt/selfhosted-vpn").rstrip("/")
    services = n.get("services") or ["xray-gateway", "singbox-gateway"]

    if not host or host in ("YOUR_SERVER_IP", "203.0.113.10"):
        print(f"[略過] {nid} 未設定有效 host（目前為 '{host}'）")
        continue

    ssh_opts = ["-i", key, "-p", port, "-o", "BatchMode=yes", "-o", "StrictHostKeyChecking=accept-new"]
    remote_target = f"{user}@{host}"

    local_paths = [str(base_dir / f) for f in sync_files if (base_dir / f).exists()]
    if not local_paths:
        print(f"[略過] {nid} 沒有可推送的設定或憑證檔案")
        continue

    remote_cmds = [f"mkdir -p {shlex.quote(remote_dir)}"]
    for svc in services:
        remote_cmds.append(f"sudo systemctl restart {shlex.quote(svc + '.service')}")

    print(f"=== 推送設定與重啟服務 -> {nid} ({remote_target}:{port}) ===")
    if dry_run:
        print("  [DRY-RUN] scp", *ssh_opts, *local_paths, f"{remote_target}:{remote_dir}/")
        print("  [DRY-RUN] ssh", *ssh_opts, remote_target, " && ".join(remote_cmds))
        continue

    scp_cmd = ["scp", *ssh_opts, "-r", *local_paths, f"{remote_target}:{remote_dir}/"]
    res_scp = subprocess.run(scp_cmd, text=True)
    if res_scp.returncode != 0:
        print(f"[失敗] {nid} 檔案推送失敗 (exit {res_scp.returncode})", file=sys.stderr)
        continue

    ssh_cmd = ["ssh", *ssh_opts, remote_target, " && ".join(remote_cmds)]
    res_ssh = subprocess.run(ssh_cmd, text=True)
    if res_ssh.returncode != 0:
        print(f"[警告] {nid} 檔案已推送，但遠端服務重啟失敗 (exit {res_ssh.returncode})，請檢查遠端 sudo 權限", file=sys.stderr)
    else:
        print(f"[完成] {nid} 設定已同步並重啟服務")
PY
