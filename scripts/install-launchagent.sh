#!/usr/bin/env bash
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BIN_DIR="${HOME}/.local/bin"
PLIST_DIR="${HOME}/Library/LaunchAgents"
LABEL="io.github.justinthevoid.uncoil.daemon"
PLIST_PATH="${PLIST_DIR}/${LABEL}.plist"
SUPPORT_DIR="${HOME}/Library/Application Support/uncoil"
DAEMON_APP="${SUPPORT_DIR}/uncoild.app"
DAEMON_BIN="${DAEMON_APP}/Contents/MacOS/uncoild"

if [[ ! -x "${REPO_ROOT}/target/release/uncoild" || ! -x "${REPO_ROOT}/target/release/uncoil" ]]; then
  echo "error: release binaries missing; run 'cargo build --release -p uncoild -p uncoil-cli' first" >&2
  exit 1
fi

DOMAIN="gui/$(id -u)"
if launchctl bootout "${DOMAIN}/${LABEL}" 2>/dev/null; then
  sleep 1
fi

mkdir -p "${BIN_DIR}" "${PLIST_DIR}" "${SUPPORT_DIR}" "${DAEMON_APP}/Contents/MacOS"
install -m 0755 "${REPO_ROOT}/target/release/uncoild" "${DAEMON_BIN}"

cat > "${DAEMON_APP}/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleIdentifier</key>
  <string>${LABEL}</string>
  <key>CFBundleExecutable</key>
  <string>uncoild</string>
  <key>CFBundleName</key>
  <string>uncoild</string>
  <key>CFBundleDisplayName</key>
  <string>uncoil Engine</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>CFBundleShortVersionString</key>
  <string>0.1.0</string>
  <key>CFBundleVersion</key>
  <string>1</string>
  <key>LSBackgroundOnly</key>
  <false/>
  <key>LSUIElement</key>
  <true/>
  <key>NSAudioCaptureUsageDescription</key>
  <string>uncoil reads the system audio volume level to drive the Audio meter lighting effect. Audio is never recorded, stored, or sent anywhere.</string>
</dict>
</plist>
EOF

DEFAULT_SIGN_IDENTITY="uncoil Local Signing"
SIGN_IDENTITY="${UNCOIL_SIGN_IDENTITY:-}"
if [[ -z "${SIGN_IDENTITY}" ]]; then
  if security find-identity -v -p codesigning 2>/dev/null | grep -Fq "\"${DEFAULT_SIGN_IDENTITY}\""; then
    SIGN_IDENTITY="${DEFAULT_SIGN_IDENTITY}"
  else
    SIGN_IDENTITY="-"
  fi
fi

if [[ "${SIGN_IDENTITY}" == "-" ]]; then
  codesign --force --sign - --identifier "${LABEL}" "${DAEMON_APP}"
  echo "note: signed ad-hoc (macOS TCC permissions reset on rebuild; run scripts/setup-macos-signing.sh once to persist them)" >&2
else
  codesign --force --sign "${SIGN_IDENTITY}" --identifier "${LABEL}" "${DAEMON_APP}"
  echo "Signed ${DAEMON_APP} with '${SIGN_IDENTITY}'"
fi
ln -sf "${DAEMON_BIN}" "${BIN_DIR}/uncoild"
install -m 0755 "${REPO_ROOT}/target/release/uncoil" "${BIN_DIR}/uncoil"

cat > "${PLIST_PATH}" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>${LABEL}</string>
  <key>ProgramArguments</key>
  <array>
    <string>${DAEMON_BIN}</string>
  </array>
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  <true/>
  <key>StandardOutPath</key>
  <string>${SUPPORT_DIR}/launchd.out.log</string>
  <key>StandardErrorPath</key>
  <string>${SUPPORT_DIR}/launchd.err.log</string>
</dict>
</plist>
EOF

launchctl bootstrap "${DOMAIN}" "${PLIST_PATH}"
echo "Installed ${LABEL} (${DAEMON_APP}, ${BIN_DIR}/uncoil)"
echo "Ensure ${BIN_DIR} is on your PATH to invoke 'uncoil' directly."
