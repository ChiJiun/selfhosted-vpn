#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")"
INSTALL_DIR="$(pwd)"

# 可透過環境變數自訂連接埠、偽裝域名、面板設定與節點前綴
VPN_PORT="${VPN_PORT:-8443}"
SB_PORT="${SB_PORT:-9443}"
ANYTLS_PORT="${ANYTLS_PORT:-9444}"
PANEL_BIND="${PANEL_BIND:-127.0.0.1}"
PANEL_PORT="${PANEL_PORT:-8090}"
REALITY_SNI="${REALITY_SNI:-learn.microsoft.com}"
HY2_SNI="${HY2_SNI:-www.bing.com}"
NODE_PREFIX="${NODE_PREFIX:-SelfHosted}"
PANEL_REPO="${PANEL_REPO:-ChiJiun/selfhosted-vpn}"

GH_HOST="https://github.com"
GH_API="https://api.github.com"

ARCH=$(uname -m)
case "$ARCH" in
  aarch64|arm64)
    XRAY_ARCH="linux-arm64-v8a"
    SB_ARCH="linux-arm64"
    PANEL_ARCH="linux-arm64"
    ;;
  x86_64|amd64)
    XRAY_ARCH="linux-64"
    SB_ARCH="linux-amd64"
    PANEL_ARCH="linux-amd64"
    ;;
  *)
    echo "不支援的 CPU 架構: $ARCH"
    exit 1
    ;;
esac

mkdir -p bin certs

echo "=== 1. 下載最新版 Xray-core ($XRAY_ARCH) ==="
XRAY_TAG=$(curl -sL "${GH_API}/repos/XTLS/Xray-core/releases/latest" | python3 -c "import sys,json; print(json.load(sys.stdin)['tag_name'])")
curl -sL "${GH_HOST}/XTLS/Xray-core/releases/download/${XRAY_TAG}/Xray-${XRAY_ARCH}.zip" -o xray.zip
python3 -c "import zipfile; zipfile.ZipFile('xray.zip').extractall('bin')"
chmod +x bin/xray
rm -f xray.zip

echo "=== 2. 下載最新版 sing-box ($SB_ARCH) ==="
SB_TAG=$(curl -sL "${GH_API}/repos/SagerNet/sing-box/releases/latest" | python3 -c "import sys,json; print(json.load(sys.stdin)['tag_name'])")
SB_VER="${SB_TAG#v}"
curl -sL "${GH_HOST}/SagerNet/sing-box/releases/download/${SB_TAG}/sing-box-${SB_VER}-${SB_ARCH}.tar.gz" -o sb.tar.gz
tar -xzf sb.tar.gz
mv "sing-box-${SB_VER}-${SB_ARCH}/sing-box" bin/sing-box
chmod +x bin/sing-box
rm -rf sb.tar.gz "sing-box-${SB_VER}-${SB_ARCH}"

if [[ "${BINARIES_ONLY:-0}" == "1" ]]; then
    # 控制端（筆電）或要沿用既有金鑰的節點：只更新核心執行檔，不產生新金鑰、不覆蓋設定
    echo "=== BINARIES_ONLY=1：已下載 xray 與 sing-box，略過金鑰與設定產生 ==="
    exit 0
fi

echo "=== 3. 安裝超低記憶體 Rust 控制面板 (vpn-panel-${PANEL_ARCH}) ==="
PANEL_URL="${GH_HOST}/${PANEL_REPO}/releases/download/latest/vpn-panel-${PANEL_ARCH}"
if curl -fsSL "$PANEL_URL" -o bin/vpn-panel 2>/dev/null && [[ -s bin/vpn-panel ]]; then
    chmod +x bin/vpn-panel
    echo "已下載預編譯靜態 Rust 執行檔: bin/vpn-panel"
elif command -v cargo >/dev/null 2>&1 && [[ -f panel-rs/build.sh ]]; then
    echo "未取得預編譯檔，偵測到本機 cargo，正在本地編譯 Rust 控制面板..."
    bash panel-rs/build.sh
else
    rm -f bin/vpn-panel
    echo "提示：尚無預編譯 Rust 執行檔且本機未安裝 cargo，將自動使用零依賴 Python 後備後台 (panel/server.py)"
fi

echo "=== 4. 生成共用自簽 ECDSA TLS 憑證 ==="
openssl req -x509 -nodes -newkey ec:<(openssl ecparam -name prime256v1) \
  -keyout certs/hy2.key -out certs/hy2.crt -subj "/CN=${HY2_SNI}" -days 3650 2>/dev/null
chmod 600 certs/hy2.key

echo "=== 5. 生成 Xray-core 雙協定設定 (config.json) ==="
XRAY_UUID=$(./bin/xray uuid)
XRAY_SID=$(python3 -c "import secrets; print(secrets.token_hex(8))")
XRAY_HY2_AUTH=$(python3 -c "import secrets; print(secrets.token_urlsafe(24))")
XRAY_KEYS=$(./bin/xray x25519)
XRAY_PRIV=$(echo "$XRAY_KEYS" | awk '/PrivateKey:/ {print $2}')
XRAY_PUB=$(echo "$XRAY_KEYS" | awk '/Password \(PublicKey\):|PublicKey:/ {print $NF}')

python3 - <<PY
import json
with open("config.example.json", "r", encoding="utf-8") as f:
    cfg = json.load(f)

port = int("$VPN_PORT")
cfg["inbounds"][0]["port"] = port
cfg["inbounds"][0]["settings"]["clients"][0]["id"] = "$XRAY_UUID"
cfg["inbounds"][0]["streamSettings"]["realitySettings"]["dest"] = "${REALITY_SNI}:443"
cfg["inbounds"][0]["streamSettings"]["realitySettings"]["serverNames"] = ["$REALITY_SNI"]
cfg["inbounds"][0]["streamSettings"]["realitySettings"]["privateKey"] = "$XRAY_PRIV"
cfg["inbounds"][0]["streamSettings"]["realitySettings"]["shortIds"] = ["$XRAY_SID"]

cfg["inbounds"][1]["port"] = port
cfg["inbounds"][1]["settings"]["clients"][0]["auth"] = "$XRAY_HY2_AUTH"
cfg["inbounds"][1]["streamSettings"]["tlsSettings"]["certificates"][0]["certificateFile"] = "${INSTALL_DIR}/certs/hy2.crt"
cfg["inbounds"][1]["streamSettings"]["tlsSettings"]["certificates"][0]["keyFile"] = "${INSTALL_DIR}/certs/hy2.key"

with open("config.json", "w", encoding="utf-8") as f:
    json.dump(cfg, f, indent=2)
PY
chmod 600 config.json

echo "=== 6. 生成 sing-box 三協定設定 (singbox.json) ==="
SB_UUID=$(./bin/sing-box generate uuid)
SB_SID=$(python3 -c "import secrets; print(secrets.token_hex(8))")
SB_HY2_AUTH=$(python3 -c "import secrets; print(secrets.token_urlsafe(24))")
SB_ANYTLS_AUTH=$(python3 -c "import secrets; print(secrets.token_urlsafe(24))")
SB_KEYS=$(./bin/sing-box generate reality-keypair)
SB_PRIV=$(echo "$SB_KEYS" | awk '/PrivateKey:/ {print $2}')
SB_PUB=$(echo "$SB_KEYS" | awk '/PublicKey:/ {print $2}')

python3 - <<PY
import json
with open("singbox.example.json", "r", encoding="utf-8") as f:
    scfg = json.load(f)

sb_port = int("$SB_PORT")
any_port = int("$ANYTLS_PORT")

scfg["inbounds"][0]["listen_port"] = sb_port
scfg["inbounds"][0]["users"][0]["uuid"] = "$SB_UUID"
scfg["inbounds"][0]["tls"]["server_name"] = "$REALITY_SNI"
scfg["inbounds"][0]["tls"]["reality"]["handshake"]["server"] = "$REALITY_SNI"
scfg["inbounds"][0]["tls"]["reality"]["private_key"] = "$SB_PRIV"
scfg["inbounds"][0]["tls"]["reality"]["short_id"] = ["$SB_SID"]

scfg["inbounds"][1]["listen_port"] = sb_port
scfg["inbounds"][1]["users"][0]["password"] = "$SB_HY2_AUTH"
scfg["inbounds"][1]["tls"]["server_name"] = "$HY2_SNI"
scfg["inbounds"][1]["tls"]["certificate_path"] = "${INSTALL_DIR}/certs/hy2.crt"
scfg["inbounds"][1]["tls"]["key_path"] = "${INSTALL_DIR}/certs/hy2.key"

scfg["inbounds"][2]["listen_port"] = any_port
scfg["inbounds"][2]["users"][0]["password"] = "$SB_ANYTLS_AUTH"
scfg["inbounds"][2]["tls"]["server_name"] = "$HY2_SNI"
scfg["inbounds"][2]["tls"]["certificate_path"] = "${INSTALL_DIR}/certs/hy2.crt"
scfg["inbounds"][2]["tls"]["key_path"] = "${INSTALL_DIR}/certs/hy2.key"

with open("singbox.json", "w", encoding="utf-8") as f:
    json.dump(scfg, f, indent=2)
PY
chmod 600 singbox.json

./bin/xray run -test -c config.json >/dev/null
./bin/sing-box check -c singbox.json >/dev/null

echo "=== 7. 生成管理後台與訂閱憑證 (.env.local) ==="
PUBLIC_IP=$(curl -s --max-time 5 https://api.ipify.org || echo "YOUR_SERVER_IP")
PANEL_PASS=$(python3 -c "import secrets; print(secrets.token_urlsafe(16))")
SUB_TOKEN=$(python3 -c "import secrets; print(secrets.token_urlsafe(24))")

cat <<EOF > .env.local
NODE_PREFIX=${NODE_PREFIX}
REALITY_SNI=${REALITY_SNI}
HY2_SNI=${HY2_SNI}
PANEL_BIND=${PANEL_BIND}
PANEL_PORT=${PANEL_PORT}
PANEL_PASS=${PANEL_PASS}
SUB_TOKEN=${SUB_TOKEN}
PUBLIC_IP=${PUBLIC_IP}
EOF
chmod 600 .env.local

HY2_PIN=$(openssl x509 -in certs/hy2.crt -noout -fingerprint -sha256 2>/dev/null | cut -d= -f2 | tr -d ':' | tr 'A-F' 'a-f' || true)
# 自簽憑證沒有 SAN，官方用戶端的一般驗證必定失敗，所以仍需 insecure=1；
# pinSHA256 會在略過一般驗證後另外比對憑證指紋，確保連到的是自己的伺服器。
if [[ -n "${HY2_PIN}" ]]; then
    HY2_TLS_PARAM="insecure=1&pinSHA256=${HY2_PIN}"
else
    echo "警告：無法計算 certs/hy2.crt 的指紋，Hysteria 2 連結將不驗證伺服器憑證" >&2
    HY2_TLS_PARAM="insecure=1"
fi

LINK_XRAY_REALITY="vless://${XRAY_UUID}@${PUBLIC_IP}:${VPN_PORT}?encryption=none&flow=xtls-rprx-vision&security=reality&sni=${REALITY_SNI}&fp=chrome&pbk=${XRAY_PUB}&sid=${XRAY_SID}&type=tcp#${NODE_PREFIX}-Xray-Reality"
LINK_XRAY_HY2="hysteria2://${XRAY_HY2_AUTH}@${PUBLIC_IP}:${VPN_PORT}?sni=${HY2_SNI}&${HY2_TLS_PARAM}#${NODE_PREFIX}-Xray-Hysteria2"
LINK_SB_REALITY="vless://${SB_UUID}@${PUBLIC_IP}:${SB_PORT}?encryption=none&flow=xtls-rprx-vision&security=reality&sni=${REALITY_SNI}&fp=chrome&pbk=${SB_PUB}&sid=${SB_SID}&type=tcp#${NODE_PREFIX}-SB-Reality"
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

echo "=== 初始化全部完成！請接著執行 ./enable-root-setup.sh 啟動背景服務 ==="
cat client-link.txt
