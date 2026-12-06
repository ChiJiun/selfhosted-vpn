#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")"
INSTALL_DIR="$(pwd)"

# 可透過環境變數自訂連接埠、偽裝域名與節點名稱前綴
VPN_PORT="${VPN_PORT:-8443}"
REALITY_SNI="${REALITY_SNI:-learn.microsoft.com}"
HY2_SNI="${HY2_SNI:-www.bing.com}"
NODE_PREFIX="${NODE_PREFIX:-SelfHosted}"

ARCH=$(uname -m)
case "$ARCH" in
  aarch64|arm64) XRAY_ARCH="linux-arm64-v8a" ;;
  x86_64|amd64)  XRAY_ARCH="linux-64" ;;
  *) echo "不支援的 CPU 架構: $ARCH"; exit 1 ;;
esac

echo "=== 1. 下載最新版 Xray-core ($XRAY_ARCH) ==="
mkdir -p bin certs
LATEST_TAG=$(curl -sL https://api.github.com/repos/XTLS/Xray-core/releases/latest | python3 -c "import sys,json; print(json.load(sys.stdin)['tag_name'])")
curl -sL "https://github.com/XTLS/Xray-core/releases/download/${LATEST_TAG}/Xray-${XRAY_ARCH}.zip" -o xray.zip
python3 -c "import zipfile; zipfile.ZipFile('xray.zip').extractall('bin')"
chmod +x bin/xray
rm -f xray.zip

echo "=== 2. 生成專屬加密金鑰與自簽憑證 ==="
UUID=$(./bin/xray uuid)
SID=$(python3 -c "import secrets; print(secrets.token_hex(8))")
HY2_AUTH=$(python3 -c "import secrets; print(secrets.token_urlsafe(24))")
KEYS=$(./bin/xray x25519)
PRIV_KEY=$(echo "$KEYS" | awk '/PrivateKey:/ {print $2}')
PUB_KEY=$(echo "$KEYS" | awk '/Password \(PublicKey\):|PublicKey:/ {print $NF}')

openssl req -x509 -nodes -newkey ec:<(openssl ecparam -name prime256v1) \
  -keyout certs/hy2.key -out certs/hy2.crt -subj "/CN=${HY2_SNI}" -days 3650 2>/dev/null
chmod 600 certs/hy2.key

echo "=== 3. 生成本機設定檔 config.json（已加入 .gitignore） ==="
python3 - <<PY
import json
with open("config.example.json", "r", encoding="utf-8") as f:
    cfg = json.load(f)

port = int("$VPN_PORT")
cfg["inbounds"][0]["port"] = port
cfg["inbounds"][0]["settings"]["clients"][0]["id"] = "$UUID"
cfg["inbounds"][0]["streamSettings"]["realitySettings"]["dest"] = "${REALITY_SNI}:443"
cfg["inbounds"][0]["streamSettings"]["realitySettings"]["serverNames"] = ["$REALITY_SNI"]
cfg["inbounds"][0]["streamSettings"]["realitySettings"]["privateKey"] = "$PRIV_KEY"
cfg["inbounds"][0]["streamSettings"]["realitySettings"]["shortIds"] = ["$SID"]

cfg["inbounds"][1]["port"] = port
cfg["inbounds"][1]["settings"]["clients"][0]["auth"] = "$HY2_AUTH"
cfg["inbounds"][1]["streamSettings"]["tlsSettings"]["certificates"][0]["certificateFile"] = "${INSTALL_DIR}/certs/hy2.crt"
cfg["inbounds"][1]["streamSettings"]["tlsSettings"]["certificates"][0]["keyFile"] = "${INSTALL_DIR}/certs/hy2.key"

with open("config.json", "w", encoding="utf-8") as f:
    json.dump(cfg, f, indent=2)
PY
chmod 600 config.json

cat <<EOF > .env.local
VPN_PORT=${VPN_PORT}
REALITY_SNI=${REALITY_SNI}
HY2_SNI=${HY2_SNI}
NODE_PREFIX=${NODE_PREFIX}
EOF
chmod 600 .env.local

PUBLIC_IP=$(curl -s --max-time 5 https://api.ipify.org || echo "YOUR_SERVER_IP")
LINK_REALITY="vless://${UUID}@${PUBLIC_IP}:${VPN_PORT}?encryption=none&flow=xtls-rprx-vision&security=reality&sni=${REALITY_SNI}&fp=chrome&pbk=${PUB_KEY}&sid=${SID}&type=tcp#${NODE_PREFIX}-Reality"
LINK_HY2="hysteria2://${HY2_AUTH}@${PUBLIC_IP}:${VPN_PORT}?sni=${HY2_SNI}&insecure=1#${NODE_PREFIX}-Hysteria2"

cat <<EOF > client-link.txt
# 1. 日常主力 (VLESS + XTLS-Vision + Reality, TCP ${VPN_PORT})
${LINK_REALITY}

# 2. 晚高峰防丟包備援 (Hysteria 2, UDP ${VPN_PORT})
${LINK_HY2}
EOF
chmod 600 client-link.txt

echo "=== 初始化完成！請接著執行 ./enable-root-setup.sh ==="
cat client-link.txt
