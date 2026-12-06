#!/usr/bin/env bash
set -euo pipefail

PROJECT_DIR="$(cd "$(dirname "$0")" && pwd)"
RUN_USER="$(id -un)"
RUN_GROUP="$(id -gn)"

if [[ ! -f "${PROJECT_DIR}/config.json" ]]; then
    echo "找不到 config.json，請先執行 ./install.sh"
    exit 1
fi

VPN_PORT=$(python3 -c "import json; print(json.load(open('${PROJECT_DIR}/config.json'))['inbounds'][0]['port'])")

echo "=== 1. 啟用 Linux TCP BBR 擁塞控制與 UDP 緩衝區優化 ==="
cat <<'EOF' | sudo tee /etc/sysctl.d/99-vpn-bbr.conf >/dev/null
net.core.default_qdisc = fq
net.ipv4.tcp_congestion_control = bbr
net.ipv4.ip_forward = 1
net.core.rmem_max = 16777216
net.core.wmem_max = 16777216
EOF
sudo sysctl --system | grep -E "tcp_congestion_control|default_qdisc|rmem_max" || true

echo "=== 2. 放行本機防火牆 TCP/UDP ${VPN_PORT} ==="
if command -v ufw >/dev/null 2>&1 && sudo ufw status | grep -q "Status: active"; then
    sudo ufw allow "${VPN_PORT}/tcp"
    sudo ufw allow "${VPN_PORT}/udp"
else
    sudo iptables -C INPUT -p tcp --dport "${VPN_PORT}" -j ACCEPT 2>/dev/null || sudo iptables -I INPUT -p tcp --dport "${VPN_PORT}" -j ACCEPT
    sudo iptables -C INPUT -p udp --dport "${VPN_PORT}" -j ACCEPT 2>/dev/null || sudo iptables -I INPUT -p udp --dport "${VPN_PORT}" -j ACCEPT
    if command -v netfilter-persistent >/dev/null 2>&1; then
        sudo netfilter-persistent save
    fi
fi

echo "=== 3. 安裝並啟動 systemd 常駐服務 ==="
cat <<EOF | sudo tee /etc/systemd/system/xray-gateway.service >/dev/null
[Unit]
Description=Xray Dual-Stack VPN Gateway (VLESS-Reality + Hysteria 2)
Documentation=https://xtls.github.io/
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

sudo systemctl daemon-reload
sudo systemctl enable xray-gateway.service
sudo systemctl restart xray-gateway.service
sudo systemctl status xray-gateway.service --no-pager
