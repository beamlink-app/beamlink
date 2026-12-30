# BeamLink MacApp — thin convenience wrappers.
#
# SINGLE PACKAGING PATH: scripts/assemble-app.sh builds the release binaries
# and assembles/signs build/BeamLink.app using the repo-root Info.plist as the
# only source of bundle id (com.beamlink.mac), LSUIElement, icon and versions.
# Do NOT add plist-generation or codesigning logic here — extend the script.
#
# Signing: every build uses the keychain's Developer ID Application identity
# (ad-hoc only on Macs without one), so dev and release share one signature
# requirement and Accessibility / Screen Recording grants stay put.
#   CODESIGN_IDENTITY=- make app       # force ad-hoc (e.g. to attach lldb)
#   make dmg                           # requires Developer ID + notarytool profile
#                                      # (NOTARY_PROFILE keychain profile, env)

.PHONY: all fetch-gpui fetch-ghostty build build-cli build-terminal-runtime app release dmg release-dmg publish publish-check install run run-debug dev clean fclean rr info help test test-rust test-pages

APP_NAME    := BeamLink
APP_BUNDLE  := $(CURDIR)/build/$(APP_NAME).app
INSTALL_APP := /Applications/$(APP_NAME).app
BACKUP_APP  := $(CURDIR)/build/$(APP_NAME).prev.app
LEGACY_APP  := $(HOME)/Applications/$(APP_NAME).app
BUNDLE_ID   := com.beamlink.mac
ASSEMBLE    := bash scripts/assemble-app.sh
MAKE_DMG    := bash scripts/make-dmg.sh
# The terminal runtime host is the same BeamLinkApp executable started with
# --terminal-host. It must survive installs (it holds the terminal sessions),
# so only the menu-bar GUI process counts as "BeamLink is running".
GUI_PIDS    := pgrep -x BeamLinkApp | while read -r pid; do ps -o args= -p "$$pid" | grep -q -- '--terminal-host' || echo "$$pid"; done

# Default target
all: app

# gpui 0.2.2 + 로컬 패치(patches/gpui)를 git 제외 폴더 third_party/gpui 에 준비한다. 루트 Cargo.toml 의
# [patch.crates-io] 가 그 폴더를 쓰므로 cargo 를 부르는 대상은 모두 먼저 이것을 부른다(이미 있으면 바로 끝).
fetch-gpui:
	@bash scripts/fetch-gpui.sh

# 터미널 화면이 쓰는 libghostty-vt 소스(고정 커밋 + 로컬 패치)를 git 제외 폴더 third_party/libghostty-vt 에
# 준비한다(이미 있으면 바로 끝). 새로 받은 저장소에서도 build·test 가 바로 돌게 한다.
fetch-ghostty:
	@bash scripts/fetch-libghostty-vt.sh

# Debug build of the GUI binary only (fast dev iteration, no bundling).
build: fetch-gpui fetch-ghostty
	@echo "🔨 Building BeamLinkApp (debug)..."
	@cargo build -p beamlink-app --bin BeamLinkApp

# Debug build of the CLI binary only
build-cli: fetch-gpui fetch-ghostty
	@echo "🔨 Building BeamLinkHost (debug)..."
	@cargo build -p beamlink-host --bin BeamLinkHost

# Build the BeamLink terminal runtime (BeamLink engine on libghostty-vt; needs zig@0.16)
build-terminal-runtime:
	@echo "🔨 Building beamlink-terminal-runtime..."
	@bash scripts/build-terminal-runtime.sh

# Assemble + sign build/BeamLink.app via the single packaging path.
# assemble-app.sh always builds the release configuration.
app:
	@$(ASSEMBLE)

# Same pipeline as `app`; set CODESIGN_IDENTITY/NOTARY_PROFILE for distribution
# Distribution build → suppress the dev per-commit version stamp.
release:
	@BEAMLINK_RELEASE=1 $(ASSEMBLE)

# Build the distributable DMG and sync version/checksum into the homepage.
# Output: build/BeamLink-<VERSION>.dmg  (version from Info.plist)
# The DMG filename, version.json, and the download page update automatically.
dmg:
	@$(MAKE_DMG)

# Full distribution pipeline: signed/notarized app → DMG → homepage metadata.
# Set CODESIGN_IDENTITY/NOTARY_PROFILE to distribute.
release-dmg: dmg

# 배포 한 번에(scripts/release.py): 버전 올리기 → 빌드·공증과 전체 시험을 동시에 → 공개·push.
# 시험이 하나라도 실패하면 공개하지 않는다. NOTARY_PROFILE 필요.
#   make publish-check NOTES=notes.json      연습(공개하지 않고 바꾼 파일을 되돌린다)
#   make publish NOTES=notes.json            공개
#   make publish NOTES=notes.json RESUME=1   공개 단계에서 끊겼을 때 이어서
publish:
	@python3 scripts/release.py --notes "$(NOTES)" --publish $(if $(RESUME),--resume)

publish-check:
	@python3 scripts/release.py --notes "$(NOTES)"

# Install the assembled bundle IN PLACE over /Applications/BeamLink.app.
#
# 변경 전 정책 - ~/Applications/BeamLink.app에 복사했다(실행 중인 배포본은 그대로).
# 변경 후 정책 - 실행 중인 앱을 종료하고, 기존 /Applications 앱을
#   build/BeamLink.prev.app으로 옮겨 둔 뒤 같은 경로에 설치하고 다시 실행한다.
# 변경 이유 - 같은 bundle id 사본이 두 경로에 생기면 TerminalAgent가 launchd
#   plist를 새 경로로 다시 써서 터미널 런타임이 재시작되고(세션 소실),
#   Sparkle/LaunchServices가 두 사본을 헷갈렸다. 경로가 같으면 plist가 그대로라
#   런타임과 세션이 유지된다.
# 영향 범위 - 이 맥의 설치본(배포판/Homebrew 설치 포함)을 개발 빌드로 교체한다.
#   되돌리기: 아래 완료 메시지의 mv 명령, 또는 build/BeamLink-<VERSION>.dmg.
#   런타임은 재시작되지 않으므로 herdr/런타임 코드를 고쳤다면 따로 재시작한다.
#   런타임 host(BeamLinkApp --terminal-host)는 GUI가 아니므로 종료 대기에서 뺀다.
install: app
	@echo "📲 Installing in place → $(INSTALL_APP)"
	@if [ -n "$$($(GUI_PIDS))" ]; then \
		echo "  … Quitting the running BeamLink (an active phone session will drop)"; \
		osascript -e 'tell application id "$(BUNDLE_ID)" to quit' >/dev/null 2>&1 || true; \
		for i in $$(seq 1 30); do [ -n "$$($(GUI_PIDS))" ] || pgrep -xq BeamLinkHost || break; sleep 0.5; done; \
	fi
	@if [ -n "$$($(GUI_PIDS))" ]; then echo "❌ BeamLink did not quit — quit it manually and re-run"; exit 1; fi
	@rm -rf "$(BACKUP_APP)"
	@if [ -d "$(INSTALL_APP)" ]; then mv "$(INSTALL_APP)" "$(BACKUP_APP)" && echo "  ✓ Previous app kept at build/$(APP_NAME).prev.app"; fi
	@ditto "$(APP_BUNDLE)" "$(INSTALL_APP)"
	@open "$(INSTALL_APP)"
	@echo "✅ Installed $$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$(INSTALL_APP)/Contents/Info.plist") and relaunched"
	@echo "   Roll back:        rm -rf \"$(INSTALL_APP)\" && mv \"$(BACKUP_APP)\" \"$(INSTALL_APP)\""
	@echo "   Permissions:      kept with Developer ID builds; ad-hoc builds (no Developer ID / CODESIGN_IDENTITY=-) ask again"
	@echo "   Runtime changed?  bash scripts/restart-terminal-runtime.sh --yes  (ends every terminal session)"
	@if [ -d "$(LEGACY_APP)" ]; then echo "⚠️  Old copy at $(LEGACY_APP) (from the previous make install) — delete it to avoid duplicate apps"; fi

# Run the .app bundle
run: app
	@echo "🚀 Launching $(APP_BUNDLE)..."
	@open "$(APP_BUNDLE)"

# Run with console output visible (for debugging)
run-debug: app
	@echo "🚀 Launching $(APP_BUNDLE) with console output..."
	@"$(APP_BUNDLE)/Contents/MacOS/BeamLinkApp"

# Fastest dev loop — debug build, no bundle assembly. The GUI spawns the CLI
# that sits next to it (target/debug/BeamLinkHost), so build that first.
# Note: TCC permissions are granted to the debug binary separately from the
# packaged app.
dev: build-cli
	@echo "🚀 cargo run BeamLinkApp (debug, no bundle)..."
	@cargo run -p beamlink-app --bin BeamLinkApp

# Clean build artifacts
clean:
	@echo "🧹 Cleaning..."
	@cargo clean

# Full clean including .app bundle
fclean: clean
	@echo "🧹 Removing $(APP_BUNDLE)..."
	@rm -rf "$(APP_BUNDLE)"

# Quick rebuild and run (most common workflow)
rr: app run

# cargo workspace 시험 → 내장 페이지 JS 시험. 런타임 E2E 와 실제 CLI·네트워크 시험은 --ignored 라 여기서 돌지 않는다.
test: test-rust test-pages

test-rust: fetch-gpui fetch-ghostty
	@echo "🧪 cargo test (workspace)..."
	@cargo test --workspace

test-pages:
	@echo "🧪 node --test tools/page-tests..."
	@node --test tools/page-tests

# Show build info
info:
	@echo "App: $(APP_NAME)"
	@echo "Bundle: $(APP_BUNDLE)"
	@echo "Install target: $(INSTALL_APP)"
	@echo "Packaging: scripts/assemble-app.sh (single source of truth: Info.plist)"
	@echo "Signing: $${CODESIGN_IDENTITY:-auto (keychain Developer ID, else ad-hoc)}"
	@echo "Notarization: $${NOTARY_PROFILE:-make dmg only (NOTARY_PROFILE keychain profile)}"

# Help
help:
	@echo "BeamLink MacApp - Makefile (thin wrappers over scripts/assemble-app.sh)"
	@echo ""
	@echo "Targets:"
	@echo "  make build      - Debug-build the GUI binary only (no bundling)"
	@echo "  make build-cli  - Debug-build the CLI binary only"
	@echo "  make app        - Build release + assemble/sign build/BeamLink.app (default)"
	@echo "  make release    - Like 'app' without the dev version stamp (release version)"
	@echo "  make dmg        - Notarized DMG (BeamLink-<VERSION>.dmg) + sync homepage version.json/checksum"
	@echo "  make release-dmg- Same as 'dmg' (Developer ID + notarytool profile required)"
	@echo "  make publish-check NOTES=f - Rehearse a release: build, notarize, test, then undo"
	@echo "  make publish NOTES=f - Release: build, notarize, test, upload, deploy, push"
	@echo "  make install    - Assemble and install in place over /Applications (dev test install)"
	@echo "  make run        - Assemble and launch the app"
	@echo "  make run-debug  - Run bundled binary directly (see console output)"
	@echo "  make dev        - cargo run BeamLinkApp (fastest loop, no bundle)"
	@echo "  make clean      - Clean build artifacts"
	@echo "  make fclean     - Full clean (including .app bundle)"
	@echo "  make rr         - Quick rebuild and run"
	@echo "  make info       - Show build configuration"
	@echo "  make help       - Show this help"
