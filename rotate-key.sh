#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")"

if [[ ! -f "config.json" || ! -f "singbox.json" ]]; then
    echo "找不到 config.json 或 singbox.json，請先執行 ./install.sh"
    exit 1
fi

NODE_PREFIX="${NODE_PREFIX:-SelfHosted}"
HY2_SNI="${HY2_SNI:-www.bing.com}"
PANEL_BIND="${PANEL_BIND:-127.0.0.1}"
PANEL_PORT="${PANEL_PORT:-8090}"
PANEL_PASS="${PANEL_PASS:-}"
SUB_TOKEN="${SUB_TOKEN:-}"
PUBLIC_IP="${PUBLIC_IP:-}"

if [[ -f ".env.local" ]]; then
    # shellcheck disable=SC1091
    source .env.local
fi

if [[ "${RESET_SUB_TOKEN:-0}" == "1" || -z "${SUB_TOKEN}" ]]; then
    SUB_TOKEN=$(python3 -c "import secrets; print(secrets.token_urlsafe(24))")
    if [[ -f ".env.local" ]]; then
        python3 - <<PY
from pathlib import Path
p = Path(".env.local")
lines = [l for l in p.read_text(encoding="utf-8").splitlines() if not l.startswith("SUB_TOKEN=")]
lines.append("SUB_TOKEN=${SUB_TOKEN}")
p.write_text("\n".join(lines) + "\n", encoding="utf-8")
PY
    fi
fi

# 1. 生成 Xray 新密鑰
XRAY_UUID=$(./bin/xray uuid)
XRAY_SID=$(python3 -c "import secrets; print(secrets.token_hex(8))")
XRAY_HY2_AUTH=$(python3 -c "import secrets; print(secrets.token_urlsafe(24))")

XRAY_META=$(python3 - <<PY
import json
with open("config.json", "r", encoding="utf-8") as f:
    cfg = json.load(f)

cfg["inbounds"][0]["settings"]["clients"][0]["id"] = "$XRAY_UUID"
cfg["inbounds"][0]["streamSettings"]["realitySettings"]["shortIds"] = ["$XRAY_SID"]
cfg["inbounds"][1]["settings"]["clients"][0]["auth"] = "$XRAY_HY2_AUTH"

with open("config.json", "w", encoding="utf-8") as f:
    json.dump(cfg, f, indent=2)

port = cfg["inbounds"][0]["port"]
sni = cfg["inbounds"][0]["streamSettings"]["realitySettings"]["serverNames"][0]
priv = cfg["inbounds"][0]["streamSettings"]["realitySettings"]["privateKey"]
print(f"{port}|{sni}|{priv}")
PY
)
IFS='|' read -r XRAY_PORT XRAY_SNI XRAY_PRIV <<< "$XRAY_META"
XRAY_PUB=$(./bin/xray x25519 -i "$XRAY_PRIV" | awk '/Password \(PublicKey\):|PublicKey:/ {print $NF}')

# 2. 生成 sing-box 新密鑰
SB_UUID=$(./bin/sing-box generate uuid)
SB_SID=$(python3 -c "import secrets; print(secrets.token_hex(8))")
SB_HY2_AUTH=$(python3 -c "import secrets; print(secrets.token_urlsafe(24))")
SB_ANYTLS_AUTH=$(python3 -c "import secrets; print(secrets.token_urlsafe(24))")

SB_META=$(python3 - <<PY
import json
with open("singbox.json", "r", encoding="utf-8") as f:
    scfg = json.load(f)

scfg["inbounds"][0]["users"][0]["uuid"] = "$SB_UUID"
scfg["inbounds"][0]["tls"]["reality"]["short_id"] = ["$SB_SID"]
scfg["inbounds"][1]["users"][0]["password"] = "$SB_HY2_AUTH"
scfg["inbounds"][2]["users"][0]["password"] = "$SB_ANYTLS_AUTH"

with open("singbox.json", "w", encoding="utf-8") as f:
    json.dump(scfg, f, indent=2)

sb_port = scfg["inbounds"][0]["listen_port"]
any_port = scfg["inbounds"][2]["listen_port"]
sb_sni = scfg["inbounds"][0]["tls"]["server_name"]
sb_priv = scfg["inbounds"][0]["tls"]["reality"]["private_key"]
print(f"{sb_port}|{any_port}|{sb_sni}|{sb_priv}")
PY
)
IFS='|' read -r SB_PORT ANYTLS_PORT SB_SNI SB_PRIV <<< "$SB_META"
SB_PUB=$(./bin/xray x25519 -i "$SB_PRIV" | awk '/Password \(PublicKey\):|PublicKey:/ {print $NF}')

if [[ -z "${PUBLIC_IP}" ]]; then
    PUBLIC_IP=$(curl -s --max-time 5 https://api.ipify.org || echo "YOUR_SERVER_IP")
fi

# 3. 若 systemd 服務運行中則平滑重啟（若無 sudo 權限，回退以 SIGKILL 觸發 systemd Restart=on-failure）
for svc in xray-gateway singbox-gateway; do
    if systemctl is-active --quiet "${svc}.service" 2>/dev/null; then
        if ! sudo -n systemctl restart "${svc}.service" 2>/dev/null; then
            MAIN_PID=$(systemctl show -p MainPID --value "${svc}.service" 2>/dev/null || echo 0)
            if [[ "${MAIN_PID}" -gt 1 ]] && kill -9 "${MAIN_PID}" 2>/dev/null; then
                sleep 1
            else
                echo "警告：無法自動重啟 ${svc}.service，請手動執行 sudo systemctl restart ${svc}.service" >&2
            fi
        fi
    fi
done

HY2_PIN=$(openssl x509 -in certs/hy2.crt -noout -fingerprint -sha256 2>/dev/null | cut -d= -f2 | tr -d ':' | tr 'A-F' 'a-f' || true)
# 自簽憑證沒有 SAN，官方用戶端的一般驗證必定失敗，所以仍需 insecure=1；
# pinSHA256 會在略過一般驗證後另外比對憑證指紋，確保連到的是自己的伺服器。
if [[ -n "${HY2_PIN}" ]]; then
    HY2_TLS_PARAM="insecure=1&pinSHA256=${HY2_PIN}"
else
    echo "警告：無法計算 certs/hy2.crt 的指紋，Hysteria 2 連結將不驗證伺服器憑證" >&2
    HY2_TLS_PARAM="insecure=1"
fi

LINK_XRAY_REALITY="vless://${XRAY_UUID}@${PUBLIC_IP}:${XRAY_PORT}?encryption=none&flow=xtls-rprx-vision&security=reality&sni=${XRAY_SNI}&fp=chrome&pbk=${XRAY_PUB}&sid=${XRAY_SID}&type=tcp#${NODE_PREFIX}-Xray-Reality"
LINK_XRAY_HY2="hysteria2://${XRAY_HY2_AUTH}@${PUBLIC_IP}:${XRAY_PORT}?sni=${HY2_SNI}&${HY2_TLS_PARAM}#${NODE_PREFIX}-Xray-Hysteria2"
LINK_SB_REALITY="vless://${SB_UUID}@${PUBLIC_IP}:${SB_PORT}?encryption=none&flow=xtls-rprx-vision&security=reality&sni=${SB_SNI}&fp=chrome&pbk=${SB_PUB}&sid=${SB_SID}&type=tcp#${NODE_PREFIX}-SB-Reality"
LINK_SB_HY2="hysteria2://${SB_HY2_AUTH}@${PUBLIC_IP}:${SB_PORT}?sni=${HY2_SNI}&${HY2_TLS_PARAM}#${NODE_PREFIX}-SB-Hysteria2"
LINK_SB_ANYTLS="anytls://${SB_ANYTLS_AUTH}@${PUBLIC_IP}:${ANYTLS_PORT}?sni=${HY2_SNI}&insecure=1#${NODE_PREFIX}-SB-AnyTLS"

cat <<EOF > client-link.txt
# === 網頁管理後台與統一訂閱資訊 ===
# 管理後台網址: http://${PANEL_BIND}:${PANEL_PORT}
# 管理員密碼:   ${PANEL_PASS}
# 統一訂閱連結: http://${PUBLIC_IP}:${PANEL_PORT}/sub/${SUB_TOKEN}

# === 1. Xray-core 雙協定節點 ===
${LINK_XRAY_REALITY}
${LINK_XRAY_HY2}

# === 2. sing-box 三協定節點 (含 AnyTLS) ===
${LINK_SB_REALITY}
${LINK_SB_HY2}
${LINK_SB_ANYTLS}
EOF
chmod 600 client-link.txt

if [[ "${SYNC_NODES:-1}" == "1" && -f "${NODES_FILE:-nodes.json}" && -x "./sync-nodes.sh" ]]; then
    echo "=== 同步新密鑰至遠端節點 ==="
    if [[ "${PANEL_MODE:-}" == "controller" ]]; then
        # 控制端模式：同步失敗必須回報，否則面板會發佈與節點不一致的新金鑰
        ./sync-nodes.sh
    else
        ./sync-nodes.sh || true
    fi
fi
echo "=== 已更新雙核心所有專屬連線密鑰！==="
cat client-link.txt
