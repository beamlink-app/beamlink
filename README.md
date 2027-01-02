**English** · [한국어](README.ko.md)

# BeamLink for Mac

See and control your Mac from an Android phone. Scan one QR code, and your
Mac's screen is on the phone over a direct, encrypted connection. No account,
no cloud relay, free.

[Website](https://getbeamlink.com) · [Download](https://getbeamlink.com/download) ·
[Android app](https://play.google.com/store/apps/details?id=com.getbeamlink) ·
[Changelog](https://getbeamlink.com/changelog) ·
[Troubleshooting](https://getbeamlink.com/troubleshooting)

<p>
  <img src="docs/screenshots/mac.webp" width="620" alt="A Mac desktop with the BeamLink workspace open: code and terminals">
  <img src="docs/screenshots/phone.webp" width="174" alt="The same Mac seen and controlled from the BeamLink app on an Android phone">
</p>

Remote desktop apps usually route your screen through someone's servers and
ask you to sign in first. Your phone and your Mac are often on the same Wi-Fi
or the same Tailscale network already. BeamLink connects the two directly:
the Mac streams its screen, the phone sends touches and keys back, and
nothing sits in between.

## Quick start

| Device | Requirements | Get it |
|---|---|---|
| Mac (the one you control) | Apple Silicon, macOS 14 or later | [DMG](https://getbeamlink.com/download) or Homebrew (below) |
| Android phone | Android 8.0 or later | [Google Play](https://play.google.com/store/apps/details?id=com.getbeamlink) |

```bash
brew tap beamlink-app/beamlink
brew trust beamlink-app/beamlink   # Homebrew 6 or later asks for this once
brew install --cask beamlink
```

1. Open BeamLink on the Mac and go to Settings (⌘,) › Mac Connection. It shows
   a pairing QR code.
2. Scan the code with the Android app. If the Mac asks for approval, check
   that it is your phone and approve it.
3. The Mac's screen appears on the phone. Tap to click, drag, scroll and type.

BeamLink needs two macOS permissions: Screen Recording to send the screen, and
Accessibility to apply touches and keys. A paired phone reconnects on its own
next time.

### Let a coding agent install it

Give your agent this prompt:

```text
Read https://getbeamlink.com/SKILL.md and install BeamLink on this Mac.
```

[SKILL.md](SKILL.md) walks the agent through checking the Mac, installing,
checking permissions and showing the pairing QR. The agent never grants
permissions or approves a phone for you.

### Command line

```bash
/Applications/BeamLink.app/Contents/MacOS/BeamLinkApp status   # app, listener, addresses, permissions
/Applications/BeamLink.app/Contents/MacOS/BeamLinkApp qr       # pairing QR code in the terminal
```

`status` prints `Key: Value` lines and exits with 1 when BeamLink is not
running or the listener is off.

## What you can do

**Screen control**

- Up to 1440p and 120 fps on phones that support it. Pick a preset, or set the
  resolution, frame rate, bitrate and codec (H.264 or HEVC) yourself.
- Fit to phone: a virtual screen in the shape of the phone, without black bars.
- Tap, drag, two-finger scroll and pinch zoom; long press for a right click.
- Keyboard input in any language, plus Esc, Tab and F1–F12; clipboard both
  ways.
- Pick which monitor to view, browse Mac folders, upload and download files
  (up to 64 MB per upload).
- Mac sound on the phone (48 kHz stereo), when you turn it on.
- Hide My Screen: work on virtual screens while the Mac's own monitors show
  nothing of it. Lock the Mac when you disconnect.
- No app at hand? Turn on web access and use the screen and the terminals in
  Chrome, after you approve that browser on the Mac.

**Terminal workspace**

![Terminal workspace with a file list, the code editor and a terminal running tests](docs/screenshots/workspace.webp)

- Terminals per project, with tabs, splits, a file tree, an editor and a Git
  panel in one window.
- Sessions live in a background runtime, so they keep running when the app
  quits, updates or loses the connection. Pick them up on the phone.
- Coding agents such as Claude Code and Codex are detected per tab. When one
  finishes or waits for input, the phone gets a notification. The phone also
  shows the subagents of Claude Code and XITA sessions.
- Send photos and files from the phone into a terminal; their paths go into the
  prompt. The files are kept outside the project, in `~/.beamlink/uploads`.
- Drag files from Finder into a terminal, or paste copied files and screenshots with
  ⌘V. For a terminal on another Mac, they are uploaded there first.
- Open another Mac's workspace from this Mac, and open saved SSH servers in a
  new tab.
- Work with GitHub and Linear issues and pull requests, and hand them to an
  agent.
- Notes, a quick memo and a quick terminal you can open from any app, and voice
  input that is transcribed on the Mac.

## How it works

```mermaid
sequenceDiagram
    participant P as Android phone
    participant M as Mac (BeamLink)
    P->>M: scan QR: address, port, certificate fingerprint
    P->>M: connect, checking the fingerprint
    M->>M: you approve, if the Mac asks
    M-->>P: pairing token
    M-->>P: screen video and sound
    P->>M: touches, keys, clipboard, files
```

- The phone trusts only the certificate fingerprint it scanned, and the Mac
  accepts only paired phones.
- Connections come from private networks and Tailscale only; public
  addresses are refused.
- Agent notifications are the one thing that leaves your devices. They go
  through a push service, encrypted with a key the phone registered.

## Network

| Port | Protocol | Used for |
|---|---|---|
| 8484 | UDP | Phone connection (screen, input, files, terminal) |
| 8485 | TCP | Browser web access, only when you turn it on |
| any | UDP | Mac screen in the browser (a port the app picks for each view) |

Both ports can be changed in the Mac app's settings. On networks that block
traffic between devices (work, school, public Wi-Fi, CGNAT), turn on
Tailscale on the Mac and the phone.

## Not yet

- No iPhone or iPad app.
- Only an Apple Silicon Mac can share its screen; no Intel Mac, Windows or
  Linux host.
- A sleeping Mac can be woken only from the same network, and only when
  "Wake for network access" is on (most reliable over Ethernet).
  Over Tailscale it can't be woken.

## Under the hood

| Part | Built with |
|---|---|
| Mac app | Rust, GPUI (patched, see `patches/gpui`) |
| Transport | QUIC on MsQuic, TLS with a pinned certificate fingerprint |
| Video | ScreenCaptureKit capture, VideoToolbox H.264 / HEVC encoding |
| Audio | AAC through AudioToolbox |
| Terminal | Background runtime on libghostty-vt, BLT1 protocol to clients |
| Updates | Sparkle with a signed appcast |

The wire protocol is documented in [`docs/protocol`](docs/protocol), and
the terminal engine in [`docs/terminal-workspace`](docs/terminal-workspace).

## Build from source

Requirements:

- macOS 14+, Xcode command line tools
- Rust 1.96+ (`rustup`)
- Zig 0.16 (`brew install zig`), used to build libghostty-vt
- CMake, Ninja and OpenSSL 3 (`brew install cmake ninja openssl@3`), used to
  build MsQuic and the on-device speech engine
- Node.js 20+, only for the web page tests

```bash
make build                    # debug build of the app binary
make build-terminal-runtime   # terminal runtime daemon
make app                      # assemble build/BeamLink.app (ad-hoc signed without a Developer ID)
make run                      # assemble and launch
```

Third-party sources (gpui, MsQuic, Sparkle, libghostty-vt) are fetched into
`third_party/` by the build scripts on first use.

`make dmg` and `make publish` are for releases. They need a Developer ID
certificate and a notarization profile.

## Tests

```bash
make test-rust    # cargo test --workspace
make test-pages   # node --test tools/page-tests
```

## Repository layout

| Path | What |
|---|---|
| `crates/beamlink-app` | macOS app (GPUI): workspace, settings, web access |
| `crates/beamlink-host` | Host session, pairing, terminal bridge |
| `crates/beamlink-quic` | QUIC transport on MsQuic |
| `crates/beamlink-media` | Media types and adaptive quality |
| `crates/beamlink-protocol` | Wire protocol types and codecs |
| `crates/beamlink-git` | Git, forge and search helpers for the workspace |
| `crates/beamlink-usage` | AI usage panel (provider limits) |
| `crates/beamlink-virtual-display` | Helper that creates the virtual screens |
| `terminal/runtime` | Terminal runtime daemon (separate Cargo workspace) |
| `docs/protocol` | Protocol specification |

The Android app is in
[beamlink-android](https://github.com/beamlink-app/beamlink-android).

## Feedback

Bug reports and feature requests: GitHub Issues, or help@getbeamlink.com.
For connection problems, include the app version and what Settings › Logs
shows. Please report security issues privately to help@getbeamlink.com.

## Support

BeamLink is free. If it helps you, you can
[sponsor its development](https://github.com/sponsors/wjchoi87).

## License

Apache License 2.0. See [LICENSE](LICENSE). Bundled third-party components
and their licenses are listed in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).