// Derived from herdr v0.9.5 (2ecf19a) src/pane.rs (apply_pane_terminal_env, apply_pane_launch_env and their tests), src/integration/env.rs (apply_pane_base_env) and src/beamlink/server.rs (UserXdg, pane_xdg_overrides), Apache-2.0.
// Modified by BeamLink: TERM_PROGRAM=BeamLink with a caller-supplied version; no HERDR_* is set and inherited HERDR_* is removed; SSH agent indirection dropped; the XDG capture is an explicit value.

use std::ffi::OsString;
use std::path::PathBuf;

use portable_pty::CommandBuilder;

/// TERM advertised to pane children. Must match `ghostty_vt::TERM` (herdr
/// used `crate::ghostty::TERM`), the emulator that renders the pane.
pub const PANE_TERM: &str = "xterm-256color";
const PANE_COLORTERM: &str = "truecolor";
/// TERM_PROGRAM advertised to pane children (herdr: "herdr").
pub const PANE_TERM_PROGRAM: &str = "BeamLink";
const FISH_HANDLE_REFLOW_ENV_VAR: &str = "fish_handle_reflow";
const HERDR_ENV_PREFIX: &str = "HERDR_";

pub(crate) fn apply_pane_terminal_env(cmd: &mut CommandBuilder, program_version: &str) {
    // Each pane is rendered by BeamLink's own terminal layer, not the outer terminal
    // that launched the app. Advertising the inherited TERM leaks the host terminal
    // identity into shells and across SSH, which breaks redraw and cursor movement
    // when the remote side lacks matching terminfo entries.
    cmd.env("TERM", PANE_TERM);
    cmd.env("COLORTERM", PANE_COLORTERM);
    cmd.env("TERM_PROGRAM", PANE_TERM_PROGRAM);
    cmd.env("TERM_PROGRAM_VERSION", program_version);
    // fish only skips its own resize repaint for terminals it recognizes as
    // reflowing. BeamLink reflows too, and the competing repaint glues prompt copies.
    // Match the exact casing: fish only reads the lowercase name.
    if !cmd
        .iter_full_env_as_str()
        .any(|(key, _)| key == FISH_HANDLE_REFLOW_ENV_VAR)
    {
        cmd.env(FISH_HANDLE_REFLOW_ENV_VAR, "0");
    }
    // Host handles refer to the outer terminal, never to this pane.
    for key in [
        "ITERM_SESSION_ID",
        "LC_TERMINAL",
        "LC_TERMINAL_VERSION",
        "WEZTERM_PANE",
        "KITTY_WINDOW_ID",
        "WT_SESSION",
        "TMUX",
        "TMUX_PANE",
        "STY",
        "ZELLIJ",
        "ZELLIJ_SESSION_NAME",
        "ZELLIJ_PANE_ID",
    ] {
        cmd.env_remove(key);
    }
}

// BeamLink: herdr's PaneLaunchEnv also carried the HERDR_WORKSPACE_ID /
// HERDR_TAB_ID / HERDR_PANE_ID identity; only the caller's extra env is left.
pub(crate) fn apply_pane_launch_env(
    cmd: &mut CommandBuilder,
    extra_env: &[(String, String)],
    xdg_restore: Option<&XdgRestore>,
) {
    // BeamLink: herdr first pointed SSH_AUTH_SOCK at `<herdr.sock>.agent`
    // (platform::ssh_agent::apply_pane_env). That symlink is maintained by the
    // herdr API server's SSH agent registry for remote attachments and does
    // not exist without it, so panes keep the inherited SSH_AUTH_SOCK.
    //
    // A new pane is not a child agent of the process that started the server.
    // Explicit launch env below can opt back into an intentional child session.
    for key in [
        "CODEX_THREAD_ID",
        "OMPCODE",
        "CLAUDECODE",
        "CLAUDE_CODE_CHILD_SESSION",
        "CLAUDE_CODE_SESSION_ID",
        "CLAUDE_CODE_MESSAGING_TOKEN",
    ] {
        cmd.env_remove(key);
    }
    // BeamLink: herdr set HERDR_ENV, HERDR_SOCKET_PATH, HERDR_BIN_PATH and the
    // pane identity here. herdr is gone, so a pane must not look like a herdr
    // pane even when the runtime itself was started from one.
    let inherited_herdr: Vec<String> = cmd
        .iter_full_env_as_str()
        .filter(|(key, _)| key.starts_with(HERDR_ENV_PREFIX))
        .map(|(key, _)| key.to_owned())
        .collect();
    for key in inherited_herdr {
        cmd.env_remove(key);
    }
    for (key, value) in extra_env {
        cmd.env(key, value);
    }
    // integration::apply_pane_base_env (BeamLink hunk): restore the user's XDG
    // layout last, so it also wins over the extra env, as it did in herdr.
    if let Some(xdg_restore) = xdg_restore {
        for (key, value) in xdg_restore.pane_env() {
            cmd.env(key, value);
        }
    }
}

/// The XDG layout the runtime inherited from the Host (the real user
/// environment). Capture it before anything changes the runtime's own XDG
/// variables and pass it to every pane spawn.
///
/// Why: herdr isolated itself by pointing XDG_CONFIG_HOME/XDG_DATA_HOME at
/// BeamLink's state directory, and a pane child that inherits
/// XDG_DATA_HOME=<state dir> silently gets a fresh, empty data store (that is
/// how opencode/mise "lost" the user's sessions). The new runtime does not
/// override its own XDG variables, but restoring the captured values keeps a
/// future isolation change from breaking agent CLIs again. XDG spec defaults
/// are spelled out explicitly because portable_pty can inherit but not unset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XdgRestore {
    config: PathBuf,
    data: PathBuf,
    state: PathBuf,
    cache: PathBuf,
}

impl XdgRestore {
    /// Capture from this process's environment. `None` without HOME.
    pub fn capture() -> Option<Self> {
        Self::capture_from(|var| std::env::var_os(var))
    }

    /// Capture from an explicit environment lookup. Empty values fall back to
    /// the XDG defaults under HOME. `None` without HOME.
    pub fn capture_from(lookup: impl Fn(&str) -> Option<OsString>) -> Option<Self> {
        // BeamLink: an empty HOME is treated as missing (herdr used it as a
        // relative path).
        let home = lookup("HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)?;
        let pick = |var: &str, fallback: PathBuf| -> PathBuf {
            lookup(var)
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
                .unwrap_or(fallback)
        };
        Some(Self {
            config: pick("XDG_CONFIG_HOME", home.join(".config")),
            data: pick("XDG_DATA_HOME", home.join(".local").join("share")),
            state: pick("XDG_STATE_HOME", home.join(".local").join("state")),
            cache: pick("XDG_CACHE_HOME", home.join(".cache")),
        })
    }

    /// Environment a pane child must receive so agent CLIs keep operating on
    /// the user's own data.
    pub fn pane_env(&self) -> Vec<(String, String)> {
        vec![
            (
                "XDG_CONFIG_HOME".to_owned(),
                self.config.display().to_string(),
            ),
            ("XDG_DATA_HOME".to_owned(), self.data.display().to_string()),
            (
                "XDG_STATE_HOME".to_owned(),
                self.state.display().to_string(),
            ),
            (
                "XDG_CACHE_HOME".to_owned(),
                self.cache.display().to_string(),
            ),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::ffi::OsStr;

    const TEST_VERSION: &str = "0.0.0-test";

    #[test]
    fn pane_launch_env_removes_outer_agent_identity() {
        let keys = [
            "CODEX_THREAD_ID",
            "OMPCODE",
            "CLAUDECODE",
            "CLAUDE_CODE_CHILD_SESSION",
            "CLAUDE_CODE_SESSION_ID",
            "CLAUDE_CODE_MESSAGING_TOKEN",
        ];
        let mut cmd = CommandBuilder::new("shell");
        for key in keys {
            cmd.env(key, "outer-session");
        }
        cmd.env("ANTHROPIC_API_KEY", "fake-api-key");
        cmd.env("DISPLAY", ":42");

        apply_pane_launch_env(&mut cmd, &[], None);

        for key in keys {
            assert!(cmd.get_env(key).is_none(), "{key} must not leak into panes");
        }
        assert_eq!(
            cmd.get_env("ANTHROPIC_API_KEY"),
            Some(OsStr::new("fake-api-key"))
        );
        assert_eq!(cmd.get_env("DISPLAY"), Some(OsStr::new(":42")));
    }

    #[test]
    fn pane_terminal_identity_removes_outer_terminal_identity() {
        let keys = [
            "ITERM_SESSION_ID",
            "LC_TERMINAL",
            "LC_TERMINAL_VERSION",
            "WEZTERM_PANE",
            "KITTY_WINDOW_ID",
            "WT_SESSION",
            "TMUX",
            "TMUX_PANE",
            "STY",
            "ZELLIJ",
            "ZELLIJ_SESSION_NAME",
            "ZELLIJ_PANE_ID",
        ];
        let mut cmd = CommandBuilder::new("shell");
        for key in keys {
            cmd.env(key, "outer-session");
        }
        cmd.env("TERM_PROGRAM", "iTerm.app");
        cmd.env("TERM_PROGRAM_VERSION", "outer-version");

        apply_pane_terminal_env(&mut cmd, TEST_VERSION);

        for key in keys {
            assert!(cmd.get_env(key).is_none(), "{key} must not leak into panes");
        }
        assert_eq!(cmd.get_env("TERM_PROGRAM"), Some(OsStr::new("BeamLink")));
        assert_eq!(
            cmd.get_env("TERM_PROGRAM_VERSION"),
            Some(OsStr::new(TEST_VERSION))
        );
    }

    #[test]
    fn pane_terminal_env_tells_fish_that_beamlink_reflows() {
        let mut cmd = CommandBuilder::new("shell");
        cmd.env_remove(FISH_HANDLE_REFLOW_ENV_VAR);
        apply_pane_terminal_env(&mut cmd, TEST_VERSION);
        assert_eq!(
            cmd.get_env(FISH_HANDLE_REFLOW_ENV_VAR),
            Some(OsStr::new("0"))
        );
    }

    #[test]
    fn pane_terminal_env_keeps_existing_fish_handle_reflow_entry() {
        let mut cmd = CommandBuilder::new("shell");
        cmd.env(FISH_HANDLE_REFLOW_ENV_VAR, "1");
        apply_pane_terminal_env(&mut cmd, TEST_VERSION);
        apply_pane_launch_env(&mut cmd, &[], None);
        assert_eq!(
            cmd.get_env(FISH_HANDLE_REFLOW_ENV_VAR),
            Some(OsStr::new("1"))
        );
    }

    #[test]
    fn pane_terminal_env_sets_lowercase_fish_handle_reflow_beside_other_casing() {
        let mut cmd = CommandBuilder::new("shell");
        cmd.env_remove(FISH_HANDLE_REFLOW_ENV_VAR);
        cmd.env("FISH_HANDLE_REFLOW", "1");
        apply_pane_terminal_env(&mut cmd, TEST_VERSION);
        assert!(cmd
            .iter_full_env_as_str()
            .any(|entry| entry == (FISH_HANDLE_REFLOW_ENV_VAR, "0")));
    }

    #[test]
    fn pane_launch_env_explicit_fish_handle_reflow_wins() {
        let mut explicit = CommandBuilder::new("shell");
        explicit.env_remove(FISH_HANDLE_REFLOW_ENV_VAR);
        apply_pane_terminal_env(&mut explicit, TEST_VERSION);
        apply_pane_launch_env(
            &mut explicit,
            &[(FISH_HANDLE_REFLOW_ENV_VAR.into(), "1".into())],
            None,
        );
        assert_eq!(
            explicit.get_env(FISH_HANDLE_REFLOW_ENV_VAR),
            Some(OsStr::new("1"))
        );
    }

    #[test]
    fn pane_launch_env_allows_explicit_session_identity() {
        let extra: Vec<(String, String)> = vec![
            ("CLAUDE_CODE_CHILD_SESSION".into(), "1".into()),
            ("CLAUDE_CODE_SESSION_ID".into(), "intentional-child".into()),
            ("CLAUDE_CODE_MESSAGING_TOKEN".into(), "fake-token".into()),
            ("ITERM_SESSION_ID".into(), "intentional-host".into()),
        ];
        let mut cmd = CommandBuilder::new("shell");
        apply_pane_terminal_env(&mut cmd, TEST_VERSION);
        apply_pane_launch_env(&mut cmd, &extra, None);

        for (key, value) in extra {
            assert_eq!(cmd.get_env(key), Some(OsStr::new(&value)));
        }
    }

    #[test]
    fn pane_launch_env_never_advertises_herdr() {
        let mut cmd = CommandBuilder::new("shell");
        for key in [
            "HERDR_ENV",
            "HERDR_SOCKET_PATH",
            "HERDR_PANE_ID",
            "HERDR_BIN_PATH",
        ] {
            cmd.env(key, "inherited");
        }
        apply_pane_terminal_env(&mut cmd, TEST_VERSION);
        apply_pane_launch_env(&mut cmd, &[], None);

        let herdr: Vec<_> = cmd
            .iter_full_env_as_str()
            .filter(|(key, _)| key.starts_with("HERDR"))
            .collect();
        assert!(
            herdr.is_empty(),
            "herdr variables reached the pane: {herdr:?}"
        );
    }

    fn lookup(vars: &[(&str, &str)]) -> impl Fn(&str) -> Option<OsString> {
        let vars: HashMap<String, OsString> = vars
            .iter()
            .map(|(key, value)| (key.to_string(), OsString::from(value)))
            .collect();
        move |key| vars.get(key).cloned()
    }

    #[test]
    fn xdg_capture_defaults_missing_and_empty_values_under_home() {
        let xdg =
            XdgRestore::capture_from(lookup(&[("HOME", "/Users/someone"), ("XDG_DATA_HOME", "")]))
                .unwrap();
        assert_eq!(
            xdg.pane_env(),
            vec![
                ("XDG_CONFIG_HOME".into(), "/Users/someone/.config".into()),
                ("XDG_DATA_HOME".into(), "/Users/someone/.local/share".into()),
                (
                    "XDG_STATE_HOME".into(),
                    "/Users/someone/.local/state".into()
                ),
                ("XDG_CACHE_HOME".into(), "/Users/someone/.cache".into()),
            ]
        );
    }

    #[test]
    fn xdg_capture_keeps_inherited_values() {
        let xdg = XdgRestore::capture_from(lookup(&[
            ("HOME", "/Users/someone"),
            ("XDG_CONFIG_HOME", "/custom/config"),
            ("XDG_DATA_HOME", "/custom/data"),
            ("XDG_STATE_HOME", "/custom/state"),
            ("XDG_CACHE_HOME", "/custom/cache"),
        ]))
        .unwrap();
        assert_eq!(
            xdg.pane_env(),
            vec![
                ("XDG_CONFIG_HOME".into(), "/custom/config".into()),
                ("XDG_DATA_HOME".into(), "/custom/data".into()),
                ("XDG_STATE_HOME".into(), "/custom/state".into()),
                ("XDG_CACHE_HOME".into(), "/custom/cache".into()),
            ]
        );
    }

    #[test]
    fn xdg_capture_requires_home() {
        assert!(XdgRestore::capture_from(lookup(&[("XDG_DATA_HOME", "/custom/data")])).is_none());
        assert!(XdgRestore::capture_from(lookup(&[("HOME", "")])).is_none());
    }

    #[test]
    fn xdg_restore_overrides_isolated_and_extra_values() {
        let xdg = XdgRestore::capture_from(lookup(&[
            ("HOME", "/Users/someone"),
            ("XDG_DATA_HOME", "/custom/data"),
        ]))
        .unwrap();
        let mut cmd = CommandBuilder::new("shell");
        cmd.env("XDG_CONFIG_HOME", "/state-dir");
        cmd.env("XDG_DATA_HOME", "/state-dir");
        apply_pane_launch_env(
            &mut cmd,
            &[("XDG_CACHE_HOME".into(), "/extra/cache".into())],
            Some(&xdg),
        );
        assert_eq!(
            cmd.get_env("XDG_CONFIG_HOME"),
            Some(OsStr::new("/Users/someone/.config"))
        );
        assert_eq!(
            cmd.get_env("XDG_DATA_HOME"),
            Some(OsStr::new("/custom/data"))
        );
        assert_eq!(
            cmd.get_env("XDG_CACHE_HOME"),
            Some(OsStr::new("/Users/someone/.cache"))
        );
    }

    // BeamLink: herdr ran these with the test process environment; they now
    // use an explicit environment so the user's shell setup cannot leak in.
    fn capture_shell_output(command: &str, extra_env: &[(&str, &str)]) -> String {
        use portable_pty::{native_pty_system, PtySize};

        let dir = crate::test_support::TempDir::new("pane-term");
        let pair = native_pty_system()
            .openpty(PtySize {
                rows: 24,
                cols: 80,
                pixel_width: 0,
                pixel_height: 0,
            })
            .unwrap();
        let output_path = dir.path().join("out.txt");
        let mut cmd = CommandBuilder::new("/bin/sh");
        cmd.arg("-c");
        cmd.arg(format!("{command} > '{}'", output_path.display()));
        cmd.cwd(dir.path());
        cmd.env_clear();
        cmd.env("HOME", dir.path());
        cmd.env("PATH", "/usr/bin:/bin");
        cmd.env("TERM", "xterm-ghostty");
        cmd.env("COLORTERM", "falsecolor");
        apply_pane_terminal_env(&mut cmd, TEST_VERSION);
        for (key, value) in extra_env {
            cmd.env(key, value);
        }

        let mut child = pair.slave.spawn_command(cmd).unwrap();
        let status = child.wait().unwrap();
        assert!(status.success(), "shell command failed: {status:?}");

        std::fs::read_to_string(&output_path).unwrap()
    }

    #[test]
    fn pane_terminal_identity_overrides_outer_terminal_env() {
        let output = capture_shell_output("printf '%s\\n%s\\n' \"$TERM\" \"$COLORTERM\"", &[]);
        assert_eq!(output, "xterm-256color\ntruecolor\n");
    }

    #[test]
    fn pane_terminal_identity_allows_explicit_override() {
        let output = capture_shell_output(
            "printf '%s\\n%s\\n' \"$TERM\" \"$COLORTERM\"",
            &[("TERM", "vt100"), ("COLORTERM", "24bit")],
        );
        assert_eq!(output, "vt100\n24bit\n");
    }
}
