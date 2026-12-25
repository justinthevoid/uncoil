#!/usr/bin/env bash
set -euo pipefail

BIN_DIR="${HOME}/.local/bin"
LABEL="io.github.justinthevoid.uncoil.daemon"
PLIST_PATH="${HOME}/Library/LaunchAgents/${LABEL}.plist"
DOMAIN="gui/$(id -u)"

SUPPORT_DIR="${HOME}/Library/Application Support/uncoil"

launchctl bootout "${DOMAIN}/${LABEL}" 2>/dev/null || true
rm -rf "${SUPPORT_DIR}/uncoild.app"
rm -f "${PLIST_PATH}" "${BIN_DIR}/uncoild" "${BIN_DIR}/uncoil"
echo "Uninstalled ${LABEL} and removed ${SUPPORT_DIR}/uncoild.app, ${BIN_DIR}/uncoild, and ${BIN_DIR}/uncoil"
