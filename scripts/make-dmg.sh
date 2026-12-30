#!/bin/bash
#
# make-dmg.sh — packages the assembled app into a versioned, checksummed DMG
# and syncs the release metadata into the BeamLink homepage.
#
# Pipeline:
#   0. signing gate: Developer ID identity + notarytool profile are required
#   1. assemble-app.sh (Developer ID signing, notarize + staple)
#   2. wrap BeamLink.app + an Applications shortcut into a compressed DMG
#      named BeamLink-<VERSION>.dmg
#   3. compute SHA-256 of the DMG and write it (plus version/build/downloadUrl)
#      into ../Homepage/public/version.json — the download page reads this file
#      at runtime, so the site always reflects the shipped build.
#
# Version source of truth: Info.plist at the repo root of MacApp
#   CFBundleShortVersionString -> e.g. 0.10.0-beta.5  (DMG name, site version)
#   CFBundleVersion             -> e.g. 7              (site buildNumber)
#
# Output: build/BeamLink-<VERSION>.dmg
#
# Usage: scripts/make-dmg.sh
# Env:   CODESIGN_IDENTITY (default: Developer ID Application identity in the keychain)
#        NOTARY_PROFILE    (notarytool keychain profile name, required)
#        BEAMLINK_ALLOW_UNNOTARIZED=1  emergency only: build without notarization

set -euo pipefail

# A DMG is a distribution artifact: never apply the dev per-commit version
# stamp (assemble-app.sh skips it when BEAMLINK_RELEASE=1), so the packaged
# build reports the clean release version from the repo-root Info.plist.
export BEAMLINK_RELEASE=1

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
ROOT_DIR="$(cd "$PROJECT_DIR/.." && pwd)"
APP_BUNDLE="${PROJECT_DIR}/build/BeamLink.app"

# --- Version from Info.plist (single source of truth) -----------------------
PLIST="${PROJECT_DIR}/Info.plist"
VERSION="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$PLIST")"
BUILD_NUMBER="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleVersion' "$PLIST")"
# 변경 전 정책 - appcast 의 sparkle:minimumSystemVersion 을 13.0 으로 고정해 썼다.
# 변경 후 정책 - Info.plist 의 LSMinimumSystemVersion 을 그대로 쓴다(없으면 13.0).
# 변경 이유 - Rust 판은 최소 macOS 14 다. 13.0 으로 두면 macOS 13 사용자에게 Sparkle 이
#   실행되지 않는 업데이트를 내려 준다. 피드 값이 맞으면 13 사용자는 beta.39 에 머문다.
# 영향 범위 - appcast 항목의 최소 OS 값만. DMG·서명·version.json 은 그대로.
MIN_SYSTEM="$(/usr/libexec/PlistBuddy -c 'Print :LSMinimumSystemVersion' "$PLIST" 2>/dev/null || echo 13.0)"
DMG_BASENAME="BeamLink-${VERSION}.dmg"
DMG_PATH="${PROJECT_DIR}/build/${DMG_BASENAME}"
DMG_URL="https://getbeamlink.com/download/${DMG_BASENAME}"

# --- Distribution signing gate ------------------------------------------------
# 변경 전 정책 - 서명 env가 없으면 ad-hoc 서명 DMG를 그대로 만들어 배포했다.
# 변경 후 정책 - 배포 DMG는 Developer ID 서명 + 공증이 필수다. identity는 키체인에서
#   자동으로 찾고 공증 프로필은 NOTARY_PROFILE 환경변수로 받는다. 둘 중 하나라도 없거나
#   Apple이 자격 증명을 거절하면 빌드 전에 멈춘다. BEAMLINK_ALLOW_UNNOTARIZED=1이면
#   경고만 남기고 공증 없이 진행한다(Apple 공증 장애 같은 비상용).
# 변경 이유 - 공증 안 된 DMG는 Gatekeeper가 막고, ad-hoc 배포판은 Developer ID로
#   서명되는 개발판과 서명 조건이 달라 사용자 권한이 꼬인다.
# 영향 범위 - make dmg / release-dmg 시작 단계만. 버전·DMG·appcast·cask 생성은 그대로다.
if [ -z "${CODESIGN_IDENTITY:-}" ]; then
    CODESIGN_IDENTITY="$( { security find-identity -v -p codesigning 2>/dev/null || true; } \
        | awk -F'"' '/"Developer ID Application: /{print $2; exit}')"
fi
NOTARY_PROFILE="${NOTARY_PROFILE:-}"
GATE_ERRORS=""
if [ -z "$CODESIGN_IDENTITY" ] || [ "$CODESIGN_IDENTITY" = "-" ]; then
    GATE_ERRORS="${GATE_ERRORS}   - No Developer ID Application identity in the keychain (security find-identity -v -p codesigning)\n"
fi
if [ -z "$NOTARY_PROFILE" ]; then
    GATE_ERRORS="${GATE_ERRORS}   - NOTARY_PROFILE is not set (xcrun notarytool keychain profile name)\n"
    GATE_ERRORS="${GATE_ERRORS}     (xcrun notarytool store-credentials <profile> --apple-id <Apple ID> --team-id <TeamID>, then export NOTARY_PROFILE=<profile>)\n"
elif ! xcrun notarytool history --keychain-profile "$NOTARY_PROFILE" >/dev/null 2>&1; then
    GATE_ERRORS="${GATE_ERRORS}   - notarytool profile '${NOTARY_PROFILE}' is missing, rejected by Apple, or Apple is unreachable\n"
    GATE_ERRORS="${GATE_ERRORS}     (xcrun notarytool store-credentials ${NOTARY_PROFILE} --apple-id <Apple ID> --team-id <TeamID>)\n"
    NOTARY_PROFILE=""
fi
if [ -n "$GATE_ERRORS" ]; then
    if [ "${BEAMLINK_ALLOW_UNNOTARIZED:-}" = "1" ]; then
        echo "⚠️  BEAMLINK_ALLOW_UNNOTARIZED=1 — this DMG will NOT be notarized:"
        printf '%b' "$GATE_ERRORS"
    else
        echo "❌ A release DMG must be Developer ID signed and notarized:"
        printf '%b' "$GATE_ERRORS"
        echo "   Emergency only: BEAMLINK_ALLOW_UNNOTARIZED=1 make dmg"
        exit 1
    fi
fi
export CODESIGN_IDENTITY NOTARY_PROFILE

echo "🔨 Building app bundle (v${VERSION} · build ${BUILD_NUMBER})..."
"$SCRIPT_DIR/assemble-app.sh"

if [ ! -d "$APP_BUNDLE" ]; then
    echo "❌ ${APP_BUNDLE} not found after assemble."
    exit 1
fi

echo "📦 Creating DMG: ${DMG_BASENAME}"
STAGING="$(mktemp -d)"
trap 'rm -rf "$STAGING"' EXIT

cp -R "$APP_BUNDLE" "$STAGING/"
ln -s /Applications "$STAGING/Applications"

rm -f "$DMG_PATH"
hdiutil create \
    -volname "BeamLink" \
    -srcfolder "$STAGING" \
    -ov \
    -format UDZO \
    "$DMG_PATH"

SIZE="$(du -sh "$DMG_PATH" | cut -f1)"
echo "✅ ${DMG_PATH} (${SIZE})"

# --- Checksum ----------------------------------------------------------------
CHECKSUM="$(shasum -a 256 "$DMG_PATH" | awk '{print $1}')"
echo "🔐 SHA-256: ${CHECKSUM}"

# --- Sync homepage release metadata ------------------------------------------
# BEAMLINK_HOMEPAGE_DIR: 워크트리처럼 프로젝트 부모에 Homepage 가 없는 곳에서 빌드할 때(BEAMLINK_TAP_DIR 와 같은 방식).
HOMEPAGE_DIR="${BEAMLINK_HOMEPAGE_DIR:-${ROOT_DIR}/Homepage}"
HOMEPAGE_PUBLIC="${HOMEPAGE_DIR}/public"
VERSION_JSON="${HOMEPAGE_PUBLIC}/version.json"

if [ -f "$VERSION_JSON" ]; then
    TMP_JSON="$(mktemp)"
    trap 'rm -rf "$STAGING" "$TMP_JSON"' EXIT
    # Preserve releaseNotes; overwrite version/buildNumber/downloadUrl/checksum,
    # and refresh releasedAt to now (UTC ISO-8601).
    python3 - "$VERSION_JSON" "$TMP_JSON" "$VERSION" "$BUILD_NUMBER" "$DMG_URL" "$CHECKSUM" <<'PY'
import json, sys, datetime
src, dst, version, build, url, checksum = sys.argv[1:]
data = json.load(open(src, encoding="utf-8"))
data["version"] = version
data["buildNumber"] = int(build)
data["downloadUrl"] = url
data["releasedAt"] = datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%d")
data["checksum"] = {"algorithm": "SHA-256", "value": checksum}
with open(dst, "w", encoding="utf-8") as f:
    json.dump(data, f, ensure_ascii=False, indent=2)
    f.write("\n")
PY
    mv "$TMP_JSON" "$VERSION_JSON"
    echo "✅ Synced ${VERSION_JSON} → v${VERSION} (build ${BUILD_NUMBER}), checksum ${CHECKSUM:0:12}…"
else
    echo "⚠️  ${VERSION_JSON} not found — homepage version.json NOT updated"
fi

# --- Generate Sparkle appcast + EdDSA signature ------------------------------
# We hand-build appcast.xml and sign the DMG with Sparkle's sign_update tool.
# (generate_appcast in 2.9.6 would not emit edSignature in our self-signed
# setup, so we drive sign_update directly — it signs the same EdDSA key.)
# Requires the Sparkle signing key. Look for it in ~/.config/beamlink by
# default, or override with SPARKLE_ED_KEY.
SPARKLE_TOOLS="${PROJECT_DIR}/third_party/sparkle"
SIGN_UPDATE="${SPARKLE_TOOLS}/sign_update"
APPCAST_OUT="${PROJECT_DIR}/build/appcast.xml"
SPARKLE_ED_KEY="${SPARKLE_ED_KEY:-${HOME}/.config/beamlink/sparkle-ed25519.key}"

if [ -x "$SIGN_UPDATE" ] && [ -f "$SPARKLE_ED_KEY" ]; then
    echo "📡 Signing DMG + generating Sparkle appcast…"
    SIG_ATTRS="$( "$SIGN_UPDATE" --ed-key-file "$SPARKLE_ED_KEY" "$DMG_PATH" )"
    RELEASE_NOTES="$(python3 - "$VERSION_JSON" <<'PY'
import json, sys
try:
    with open(sys.argv[1], encoding="utf-8") as f:
        print(json.load(f).get("releaseNotes", ""))
except (OSError, json.JSONDecodeError):
    print("")
PY
    )"
    # Escape release notes for XML text. The appcast enclosure must use the
    # public /download/ URL, not a path relative to /appcast.xml.
    RELEASE_NOTES_XML="$(python3 - "$RELEASE_NOTES" <<'PY'
import html, sys
print(html.escape(sys.argv[1]))
PY
    )"
    FIRST_ITEM="$(cat <<EOF
        <item>
            <title>${VERSION}</title>
            <sparkle:version>${BUILD_NUMBER}</sparkle:version>
            <sparkle:shortVersionString>${VERSION}</sparkle:shortVersionString>
            <sparkle:minimumSystemVersion>${MIN_SYSTEM}</sparkle:minimumSystemVersion>
            <description>${RELEASE_NOTES_XML}</description>
            <enclosure url="${DMG_URL}" ${SIG_ATTRS} type="application/octet-stream"/>
        </item>
EOF
        )"
    {
        echo '<?xml version="1.0" standalone="yes"?>'
        echo '<rss xmlns:sparkle="http://www.andymatuschak.org/xml-namespaces/sparkle" version="2.0">'
        echo '    <channel>'
        echo '        <title>BeamLink</title>'
        echo "$FIRST_ITEM"
        echo '    </channel>'
        echo '</rss>'
    } > "$APPCAST_OUT"
    echo "  ✓ Signed DMG (${SIG_ATTRS})"
    # Publish appcast next to the homepage so SUFeedURL resolves.
    cp "$APPCAST_OUT" "${HOMEPAGE_PUBLIC}/appcast.xml"
    echo "  ✓ appcast.xml → ${HOMEPAGE_PUBLIC}/appcast.xml"
else
    echo "⚠️  sign_update or Sparkle signing key not found — appcast NOT generated"
    echo "    Run scripts/fetch-sparkle.sh and export the key (generate_keys -x ~/.config/beamlink/sparkle-ed25519.key)"
fi

# --- Sync Homebrew tap -------------------------------------------------------
# The tap is its own public repo (github.com/beamlink-app/homebrew-beamlink), because
# `brew tap` needs a repository named homebrew-*. It is checked out next to this
# one as HomebrewTap. Absence is not an error — DMG-only
# machines just skip this step.
#
# 변경 전 정책 - cask postflight가 xattr로 quarantine을 지워 Gatekeeper 확인을 건너뛰었다.
# 변경 후 정책 - postflight를 두지 않는다. 앱이 공증돼 quarantine이 있어도 실행되고,
#   brew 사용자도 DMG처럼 첫 실행 때 macOS 확인 창(열기)이 한 번 뜬다.
# 변경 이유 - Homebrew 7이 postflight를 deprecated로 경고하고, 공증된 앱에는 우회가
#   필요 없다. 새 postflight_steps 문법은 오래된 Homebrew가 읽지 못할 수 있다.
# 영향 범위 - brew 설치본의 첫 실행 확인 창만. 설치 경로·자동 업데이트(Sparkle)는 그대로다.
#
# 설치할 수 있는 Mac 제한
# 변경 전 정책 - cask에 제한이 없어 Intel Mac이나 macOS 13에서도 실행되지 않는 앱이 설치됐다.
# 변경 후 정책 - Apple Silicon(arm64)과 macOS 14 이상에서만 설치된다. 아니면 brew가 이유를 알리고 멈춘다.
# 변경 이유 - 앱은 arm64 전용이고 최소 macOS 14다(Info.plist LSMinimumSystemVersion). 그 값을 올리면
#   아래 depends_on macos도 함께 올린다.
# 영향 범위 - brew 새 설치만. DMG 설치·Sparkle 업데이트는 그대로다.
TAP_DIR="${BEAMLINK_TAP_DIR:-${ROOT_DIR}/HomebrewTap}"
TAP_CASK="${TAP_DIR}/Casks/beamlink.rb"

if [ -d "${TAP_DIR}/Casks" ]; then
    cat > "${TAP_CASK}" <<EOF
cask "beamlink" do
  version "${VERSION}"
  sha256 "${CHECKSUM}"

  url "https://getbeamlink.com/download/BeamLink-#{version}.dmg"
  name "BeamLink"
  desc "Screen sharing and remote control of your Mac from Android"
  homepage "https://getbeamlink.com/"

  # Updates ship through the app's built-in Sparkle updater.
  auto_updates true
  depends_on arch: :arm64
  depends_on macos: :sonoma

  app "BeamLink.app"
end
EOF
    echo "  ✓ Homebrew cask updated → ${TAP_CASK}"
    echo "    Ship it: git -C '${TAP_DIR}' commit -am 'beamlink ${VERSION}' && git -C '${TAP_DIR}' push"
else
    echo "⚠️  ${TAP_DIR} not found — Homebrew cask NOT updated (git submodule update --init HomebrewTap)"
fi

echo ""
echo "Local artifacts ready:"
echo "  ${DMG_PATH}"
echo "  ${HOMEPAGE_PUBLIC}/version.json"
echo "  ${HOMEPAGE_PUBLIC}/appcast.xml"
echo ""
echo "Deploy:"
echo "  1. npx wrangler r2 object put beamlink-downloads/downloads/${DMG_BASENAME} --file '${DMG_PATH}' --remote"
echo "  2. cd '${HOMEPAGE_DIR}' && bun run build && npx wrangler deploy"
echo "  3. git -C '${TAP_DIR}' commit -am 'beamlink ${VERSION}' && git -C '${TAP_DIR}' push"
