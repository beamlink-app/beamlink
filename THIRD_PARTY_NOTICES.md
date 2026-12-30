# Third-Party Notices

BeamLink bundles or links the following third-party components. Each entry
lists the license, the pinned upstream revision, and where the code lives.

---

## Herdr (BeamLink terminal engine, derived work)

- **Source:** https://github.com/herdrdev/herdr
- **License:** Apache License 2.0
- **Derived from:** `2ecf19a92fc3a7fff75b6ce3655ef04f4625ec01` (`v0.9.5`)
- **License text:** `terminal/runtime/crates/ghostty-vt/LICENSE` (herdr's
  Apache-2.0 text; the same text ships with the derived tree)

The terminal runtime is BeamLink-owned code in `terminal/runtime/`
(`beamlink-terminal-runtime`, BLT1 daemon). Its engine crates are derived
from herdr v0.9.5: `crates/ghostty-vt` (libghostty-vt binding), `blt-pane`
(pane core), `blt-pty` (PTY layer), `blt-frame` (frame encoder), `blt-detect`
(agent detection, incl. manifests), plus `blt-runtime`'s protocol/persistence
modules. Every ported file carries a `Derived from herdr v0.9.5 …` notice
naming its origin; modified files state what BeamLink changed. The vendored
`libghostty-vt` source (MIT, from ghostty-org — see the next section) and its
local patches live under `terminal/runtime/patches/libghostty-vt/`, and
`portable-pty` (MIT, from rust-lang) enters through crates.io.

Herdr's server, client and API are not used or bundled. The product does not
use Herdr's name or branding in its UI.

---

## libghostty-vt (Ghostty terminal core)

- **Source:** https://github.com/ghostty-org/ghostty (pinned `44f2a44df`
  plus local patches under `terminal/runtime/patches/libghostty-vt/`)
- **License:** MIT
- **License text:** `third_party/libghostty-vt/LICENSE` (fetched with the
  source; the same file ships in the patch tree)

The terminal runtime daemon and the macOS app's workspace terminal renderer
both link libghostty-vt through the same binding,
`terminal/runtime/crates/ghostty-vt`.

---

## Sparkle (macOS self-update)

- **Source:** https://github.com/sparkle-project/Sparkle
- **License:** MIT
- **Location:** `third_party/sparkle/Sparkle.xcframework` (fetched by
  `scripts/fetch-sparkle.sh`)

---

## MsQuic (QUIC transport)

- **Source:** https://github.com/microsoft/msquic
- **License:** MIT
- **Pinned version:** 2.6.4
- **Location:** `third_party/msquic/` (fetched by `scripts/fetch-msquic.sh`,
  built by `scripts/build-msquic-macos.sh`)

---

## gpui (GUI framework, modified)

- **Source:** https://crates.io/crates/gpui (Zed Industries)
- **License:** Apache License 2.0
- **Pinned version:** 0.2.2 (sha256 `979b45cf…bee707`)
- **Location:** `third_party/gpui/` (fetched by `scripts/fetch-gpui.sh`; the
  crate's `LICENSE-APACHE` ships in that folder)
- **Modifications:** local patches under `patches/gpui/`, listed with their
  reason in `patches/gpui/PATCHES.md` (0001: glyph baselines snap to device
  pixels vertically on macOS; 0002: measured content widths round up to device
  pixels; 0003: key events reach the input method through
  `interpretKeyEvents:`; 0004: key equivalents go to a focused subview first;
  0005: light glyphs on dark backgrounds are rasterized with font smoothing;
  0006: a window shown by the app is dragged only from the areas the app picks).
  Each changed function carries a notice.

---

## Built-in editor bundles (CodeMirror 6, Prettier, Mermaid, marked)

- **Built by:** `tools/editor-bundle` (`npm ci && npm run build`)
- **Location:** `crates/beamlink-app/src/ext/assets/files/{codemirror.js,format.js,mermaid.js}`
  (`codemirror.js` is also served to the notes tab's memo editor)
- **Licenses:** each bundle starts with the full list of included packages,
  their versions and licenses. Summary:
  - CodeMirror 6 (`@codemirror/*`, `@lezer/*`), Prettier, marked: MIT
  - Mermaid and its dependencies: MIT, ISC (d3), BSD-3-Clause (d3-ease,
    d3-sankey), Apache-2.0 (chevrotain), DOMPurify (MPL-2.0 OR Apache-2.0,
    used under Apache-2.0), elkjs (EPL-2.0 OR GPL-3.0-or-later, used under
    EPL-2.0; source: https://github.com/kieler/elkjs)

---

## transcribe.cpp (on-device speech-to-text engine)

- **Source:** https://github.com/handy-computer/transcribe.cpp (Rust binding
  `transcribe-cpp` / `transcribe-cpp-sys` 0.6.0 from crates.io)
- **License:** MIT; its vendored ggml and miniz are MIT as well
  (attributed in the crate's `THIRD-PARTY-LICENSES.md`)
- **Location:** compiled into the app from the crates.io source (Metal backend)

Speech models are not bundled. The app downloads the one the user picks on
first use, from a pinned Hugging Face revision checked by SHA-256
(`crates/beamlink-app/src/voice/mod.rs`): Cohere Transcribe 2 nano (the default)
and Cohere Transcribe 2 (Apache-2.0, Cohere), Whisper large-v3 turbo (MIT,
OpenAI), Qwen3-ASR 1.7B (Apache-2.0, Alibaba Qwen) and Voxtral Mini 4B Realtime
(Apache-2.0, Mistral AI), in the GGUF conversions published by handy-computer.

---

## xterm.js (web terminal page)

- **Source:** https://github.com/xtermjs/xterm.js (6.0.0, `@xterm/addon-fit` 0.11.0)
- **License:** MIT
- **License text:** `crates/beamlink-app/resources/bundle/Web/xterm-LICENSE.txt`

---

## iTerm2-Color-Schemes (bundled terminal themes)

- **Source:** https://github.com/mbadolato/iTerm2-Color-Schemes (`ghostty/`)
- **License:** MIT
- **Notice and license text:** `crates/beamlink-app/resources/THEMES-NOTICE.md`,
  `crates/beamlink-app/resources/THEMES-LICENSE.txt`
