#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")"

if [[ ! -f "config.json" ]]; then
    echo "找不到 config.json，請先執行 ./install.sh"
    exit 1
fi

NODE_PREFIX="${NODE_PREFIX:-SelfHosted}"
HY2_SNI="${HY2_SNI:-www.bing.com}"
if [[ -f ".env.local" ]]; then
    # shellcheck disable=SC1091
    source .env.local
fi

NEW_UUID=$(./bin/xray uuid)
NEW_SID=$(python3 -c "import secrets; print(secrets.token_hex(8))")
NEW_HY2_AUTH=$(python3 -c "import secrets; print(secrets.token_urlsafe(24))")

META=$(python3 - <<PY
import json
with open("config.json", "r", encoding="utf-8") as f:
    cfg = json.load(f)

cfg["inbounds"][0]["settings"]["clients"][0]["id"] = "$NEW_UUID"
cfg["inbounds"][0]["streamSettings"]["realitySettings"]["shortIds"] = ["$NEW_SID"]
cfg["inbounds"][1]["settings"]["clients"][0]["auth"] = "$NEW_HY2_AUTH"

with open("config.json", "w", encoding="utf-8") as f:
    json.dump(cfg, f, indent=2)

port = cfg["inbounds"][0]["port"]
sni = cfg["inbounds"][0]["streamSettings"]["realitySettings"]["serverNames"][0]
priv = cfg["inbounds"][0]["streamSettings"]["realitySettings"]["privateKey"]
print(f"{port}|{sni}|{priv}")
PY
)

IFS='|' read -r VPN_PORT REALITY_SNI PRIV_KEY <<< "$META"
PUB_KEY=$(./bin/xray x25519 -i "$PRIV_KEY" | awk '/Password \(PublicKey\):|PublicKey:/ {print $NF}')
PUBLIC_IP=$(curl -s --max-time 5 https://api.ipify.org || echo "YOUR_SERVER_IP")

if systemctl is-active --quiet xray-gateway.service 2>/dev/null; then
    sudo systemctl restart xray-gateway.service
fi

LINK_REALITY="vless://${NEW_UUID}@${PUBLIC_IP}:${VPN_PORT}?encryption=none&flow=xtls-rprx-vision&security=reality&sni=${REALITY_SNI}&fp=chrome&pbk=${PUB_KEY}&sid=${NEW_SID}&type=tcp#${NODE_PREFIX}-Reality"
LINK_HY2="hysteria2://${NEW_HY2_AUTH}@${PUBLIC_IP}:${VPN_PORT}?sni=${HY2_SNI}&insecure=1#${NODE_PREFIX}-Hysteria2"

cat <<EOF > client-link.txt
# 1. 日常主力 (VLESS + XTLS-Vision + Reality, TCP ${VPN_PORT})
${LINK_REALITY}

# 2. 晚高峰防丟包備援 (Hysteria 2, UDP ${VPN_PORT})
${LINK_HY2}
EOF
chmod 600 client-link.txt

echo "=== 已更新雙協定專屬連線密鑰並重啟服務 ==="
echo "新的連線連結已儲存至 client-link.txt："
echo ""
cat client-link.txt
