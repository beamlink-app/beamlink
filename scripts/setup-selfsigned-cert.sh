#!/bin/bash
# Creates a stable self-signed code-signing certificate for BeamLink.
#
# Why: ad-hoc signatures change on every build, so macOS TCC permissions
# (Screen Recording, Accessibility) reset on every update. A stable
# self-signed identity keeps the designated requirement constant, so users
# grant permissions once and keep them across updates.
#
# This does NOT bypass Gatekeeper — users still need right-click → Open
# (or `xattr -dr com.apple.quarantine`) on first launch. Only an Apple
# Developer ID certificate + notarization removes that.
#
# Idempotent: exits without changes if the certificate already exists.
# Run once:  scripts/setup-selfsigned-cert.sh

set -euo pipefail

CERT_NAME="BeamLink Self-Signed"
DAYS=3650

if security find-certificate -c "${CERT_NAME}" >/dev/null 2>&1; then
    echo "✓ '${CERT_NAME}' already exists in the login keychain — nothing to do."
    exit 0
fi

WORKDIR="$(mktemp -d)"
trap 'rm -rf "${WORKDIR}"' EXIT

cat > "${WORKDIR}/cert.cnf" <<EOF
[ req ]
distinguished_name = dn
x509_extensions = ext

[ dn ]

[ ext ]
basicConstraints = critical, CA:FALSE
keyUsage = critical, digitalSignature
extendedKeyUsage = critical, codeSigning
subjectKeyIdentifier = hash
EOF

echo "🔐 Generating self-signed code-signing certificate '${CERT_NAME}' (${DAYS} days)…"
openssl req -x509 -newkey rsa:2048 -nodes \
    -keyout "${WORKDIR}/key.pem" -out "${WORKDIR}/cert.pem" \
    -days "${DAYS}" -subj "/CN=${CERT_NAME}" \
    -config "${WORKDIR}/cert.cnf" -extensions ext 2>/dev/null

# macOS `security import` rejects OpenSSL 3's default PKCS#12 algorithms
# ("MAC verification failed"); -legacy (RC2/3DES) is required.
# A random throwaway password protects the ephemeral container.
P12_PASS="$(openssl rand -hex 16)"
openssl pkcs12 -export -legacy \
    -inkey "${WORKDIR}/key.pem" -in "${WORKDIR}/cert.pem" \
    -out "${WORKDIR}/cert.p12" -passout "pass:${P12_PASS}" -name "${CERT_NAME}"

echo "📥 Importing into the login keychain (may ask for your keychain password)…"
security import "${WORKDIR}/cert.p12" \
    -k "${HOME}/Library/Keychains/login.keychain-db" \
    -P "${P12_PASS}" -T /usr/bin/codesign

if ! security find-certificate -c "${CERT_NAME}" >/dev/null 2>&1; then
    echo "❌ Import failed — '${CERT_NAME}' not found in the login keychain." >&2
    exit 1
fi

echo ""
echo "✅ Done. Note: 'security find-identity -v -p codesigning' reports self-signed"
echo "   certs as invalid (no trusted anchor) — that is expected; codesign can"
echo "   still use it by name. From now on scripts/assemble-app.sh signs with"
echo "   this certificate automatically (Developer ID still takes precedence)."
