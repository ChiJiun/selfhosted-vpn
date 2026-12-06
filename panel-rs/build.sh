#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
ROOT_DIR="$(cd "${SCRIPT_DIR}/.." && pwd)"

if ! command -v cargo >/dev/null 2>&1; then
  echo "找不到 cargo，請先安裝 Rust 工具鏈（https://rustup.rs）"
  exit 1
fi

ARCH="$(uname -m)"
case "$ARCH" in
  aarch64|arm64) TARGET="aarch64-unknown-linux-musl" ;;
  x86_64|amd64)  TARGET="x86_64-unknown-linux-musl" ;;
  *) echo "不支援的架構: $ARCH"; exit 1 ;;
esac

if command -v rustup >/dev/null 2>&1; then
  rustup target add "$TARGET" >/dev/null 2>&1 || true
fi

cd "$SCRIPT_DIR"
cargo build --release --target "$TARGET"

mkdir -p "${ROOT_DIR}/bin"
cp "target/${TARGET}/release/vpn-panel" "${ROOT_DIR}/bin/vpn-panel"
chmod +x "${ROOT_DIR}/bin/vpn-panel"

echo "Built static musl binary: ${ROOT_DIR}/bin/vpn-panel ($(du -h "${ROOT_DIR}/bin/vpn-panel" | cut -f1))"
