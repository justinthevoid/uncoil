#!/usr/bin/env bash
set -euo pipefail

CERT_NAME="${1:-uncoil Local Signing}"
KEYCHAIN="${HOME}/Library/Keychains/login.keychain-db"

if security find-identity -v -p codesigning "${KEYCHAIN}" 2>/dev/null | grep -Fq "\"${CERT_NAME}\""; then
  echo "Code signing identity '${CERT_NAME}' is already installed in ${KEYCHAIN}."
  exit 0
fi

TMPDIR="$(mktemp -d)"
chmod 700 "${TMPDIR}"
trap 'rm -rf "${TMPDIR}"' EXIT

cat > "${TMPDIR}/openssl.cnf" <<EOF
[req]
distinguished_name = dn
x509_extensions = ext
prompt = no

[dn]
CN = ${CERT_NAME}

[ext]
basicConstraints = critical, CA:FALSE
keyUsage = critical, digitalSignature
extendedKeyUsage = critical, codeSigning
EOF

/usr/bin/openssl req -x509 -newkey rsa:2048 -nodes \
  -keyout "${TMPDIR}/key.pem" \
  -out "${TMPDIR}/cert.pem" \
  -days 3650 \
  -config "${TMPDIR}/openssl.cnf" \
  2>/dev/null

PASS="$(/usr/bin/openssl rand -hex 16)"
/usr/bin/openssl pkcs12 -export \
  -inkey "${TMPDIR}/key.pem" \
  -in "${TMPDIR}/cert.pem" \
  -out "${TMPDIR}/cert.p12" \
  -passout "pass:${PASS}" \
  -name "${CERT_NAME}"

security import "${TMPDIR}/cert.p12" \
  -k "${KEYCHAIN}" \
  -P "${PASS}" \
  -T /usr/bin/codesign \
  -T /usr/bin/security

echo "macOS will prompt for Touch ID or your login password to trust '${CERT_NAME}' for code signing..."
security add-trusted-cert -r trustRoot -p codeSign -k "${KEYCHAIN}" "${TMPDIR}/cert.pem"

if security find-identity -v -p codesigning "${KEYCHAIN}" 2>/dev/null | grep -Fq "\"${CERT_NAME}\""; then
  echo "Successfully installed and trusted '${CERT_NAME}' in ${KEYCHAIN}."
else
  echo "error: '${CERT_NAME}' was not found among valid code-signing identities" >&2
  exit 1
fi
