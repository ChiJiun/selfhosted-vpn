#!/usr/bin/env bash
set -euo pipefail

PROJECT_DIR="$(cd "$(dirname "$0")" && pwd)"
RUN_USER="$(id -un)"
RUN_GROUP="$(id -gn)"

if [[ ! -f "${PROJECT_DIR}/config.json" || ! -f "${PROJECT_DIR}/singbox.json" ]]; then
    echo "找不到 config.json 或 singbox.json，請先執行 ./install.sh"
    exit 1
fi

XRAY_PORT=$(python3 -c "import json; print(json.load(open('${PROJECT_DIR}/config.json'))['inbounds'][0]['port'])")
SB_PORT=$(python3 -c "import json; print(json.load(open('${PROJECT_DIR}/singbox.json'))['inbounds'][0]['listen_port'])")
ANYTLS_PORT=$(python3 -c "import json; print(json.load(open('${PROJECT_DIR}/singbox.json'))['inbounds'][2]['listen_port'])")

PANEL_BIND="127.0.0.1"
PANEL_PORT="8090"
if [[ -f "${PROJECT_DIR}/.env.local" ]]; then
    # shellcheck disable=SC1091
    source "${PROJECT_DIR}/.env.local"
fi

echo "=== 1. 啟用 Linux TCP BBR 擁塞控制與 16MB UDP 緩衝區優化 ==="
cat <<'EOF' | sudo tee /etc/sysctl.d/99-vpn-bbr.conf >/dev/null
net.core.default_qdisc = fq
net.ipv4.tcp_congestion_control = bbr
net.ipv4.ip_forward = 1
net.core.rmem_max = 16777216
net.core.wmem_max = 16777216
EOF
sudo sysctl --system | grep -E "tcp_congestion_control|default_qdisc|rmem_max" || true

echo "=== 2. 放行本機防火牆雙核心連接埠 ==="
allow_port() {
    local proto="$1"
    local port="$2"
    if command -v ufw >/dev/null 2>&1 && sudo ufw status | grep -q "Status: active"; then
        sudo ufw allow "${port}/${proto}" >/dev/null
    else
        sudo iptables -C INPUT -p "${proto}" --dport "${port}" -j ACCEPT 2>/dev/null || \
            sudo iptables -I INPUT -p "${proto}" --dport "${port}" -j ACCEPT
    fi
}

allow_port tcp "${XRAY_PORT}"
allow_port udp "${XRAY_PORT}"
allow_port tcp "${SB_PORT}"
allow_port udp "${SB_PORT}"
allow_port tcp "${ANYTLS_PORT}"

if [[ "${PANEL_BIND}" == "0.0.0.0" ]]; then
    allow_port tcp "${PANEL_PORT}"
fi

if command -v netfilter-persistent >/dev/null 2>&1; then
    sudo netfilter-persistent save >/dev/null 2>&1 || true
fi

echo "=== 3. 設定 Web 後台免密碼重啟核心權限 (sudoers) ==="
SYSTEMCTL_BIN="$(command -v systemctl)"
cat <<EOF | sudo tee /etc/sudoers.d/vpn-panel >/dev/null
${RUN_USER} ALL=(root) NOPASSWD: ${SYSTEMCTL_BIN} restart xray-gateway.service, ${SYSTEMCTL_BIN} restart singbox-gateway.service
EOF
sudo chmod 440 /etc/sudoers.d/vpn-panel

echo "=== 4. 註冊並啟動三個 systemd 常駐服務 ==="
cat <<EOF | sudo tee /etc/systemd/system/xray-gateway.service >/dev/null
[Unit]
Description=Xray Dual-Stack VPN Gateway (VLESS-Reality + Hysteria 2)
After=network.target nss-lookup.target

[Service]
Type=simple
User=${RUN_USER}
Group=${RUN_GROUP}
CapabilityBoundingSet=CAP_NET_ADMIN CAP_NET_BIND_SERVICE
AmbientCapabilities=CAP_NET_ADMIN CAP_NET_BIND_SERVICE
NoNewPrivileges=true
ExecStart=${PROJECT_DIR}/bin/xray run -c ${PROJECT_DIR}/config.json
Restart=on-failure
RestartPreventExitStatus=23
LimitNPROC=10000
LimitNOFILE=1000000

[Install]
WantedBy=multi-user.target
EOF

cat <<EOF | sudo tee /etc/systemd/system/singbox-gateway.service >/dev/null
[Unit]
Description=sing-box Multi-Protocol VPN Gateway (Reality + Hysteria 2 + AnyTLS)
After=network.target nss-lookup.target

[Service]
Type=simple
User=${RUN_USER}
Group=${RUN_GROUP}
CapabilityBoundingSet=CAP_NET_ADMIN CAP_NET_BIND_SERVICE
AmbientCapabilities=CAP_NET_ADMIN CAP_NET_BIND_SERVICE
NoNewPrivileges=true
ExecStart=${PROJECT_DIR}/bin/sing-box run -c ${PROJECT_DIR}/singbox.json
Restart=on-failure
LimitNPROC=10000
LimitNOFILE=1000000

[Install]
WantedBy=multi-user.target
EOF

if [[ -x "${PROJECT_DIR}/bin/vpn-panel" ]]; then
    PANEL_EXEC="${PROJECT_DIR}/bin/vpn-panel"
    echo "使用超低記憶體 Rust 版後台執行檔: ${PANEL_EXEC}"
else
    PANEL_EXEC="/usr/bin/python3 ${PROJECT_DIR}/panel/server.py"
    echo "使用零依賴 Python 版後台: ${PANEL_EXEC}"
fi

cat <<EOF | sudo tee /etc/systemd/system/vpn-panel.service >/dev/null
[Unit]
Description=Self-Hosted VPN Gateway Web Dashboard & Subscription Server
After=network.target

[Service]
Type=simple
User=${RUN_USER}
Group=${RUN_GROUP}
WorkingDirectory=${PROJECT_DIR}
Environment=VPN_BASE_DIR=${PROJECT_DIR}
ExecStart=${PANEL_EXEC}
Restart=on-failure

[Install]
WantedBy=multi-user.target
EOF

SERVICES=(xray-gateway.service singbox-gateway.service vpn-panel.service)
if [[ "${NODE_ONLY:-0}" == "1" ]]; then
    # 由筆電控制端管理的純節點：不在節點上跑控制面板
    SERVICES=(xray-gateway.service singbox-gateway.service)
    sudo systemctl disable --now vpn-panel.service 2>/dev/null || true
fi

sudo systemctl daemon-reload
sudo systemctl enable "${SERVICES[@]}"
sudo systemctl restart "${SERVICES[@]}"

echo "=== 服務啟動完成狀態檢查 ==="
systemctl is-active "${SERVICES[@]}"
