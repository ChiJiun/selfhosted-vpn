#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")"

CERT_DIR="${CERT_DIR:-certs}"
DAYS="${DAYS:-3650}"
CN="${CN:-localhost}"
SYNC_AFTER="${SYNC_AFTER:-1}"

mkdir -p "${CERT_DIR}"

if ! command -v openssl >/dev/null 2>&1; then
    echo "找不到 openssl，無法換發自簽憑證"
    exit 1
fi

echo "正在產生新的 TLS 自簽憑證（有效期限 ${DAYS} 天，CN=${CN}）..."
openssl req -x509 -newkey rsa:2048 -nodes \
    -keyout "${CERT_DIR}/private.key" \
    -out "${CERT_DIR}/fullchain.pem" \
    -days "${DAYS}" \
    -subj "/CN=${CN}" >/dev/null 2>&1

chmod 600 "${CERT_DIR}/private.key"
chmod 644 "${CERT_DIR}/fullchain.pem"

echo "已更新憑證於 ${CERT_DIR}/:"
ls -lh "${CERT_DIR}/private.key" "${CERT_DIR}/fullchain.pem"

if [[ "${SYNC_AFTER}" == "1" && -f "${NODES_FILE:-nodes.json}" ]]; then
    ./sync-nodes.sh
fi
