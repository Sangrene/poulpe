//! Parameterized tmux host for all agent sessions.
//!
//! Each project uses its configured session (`poulpe-<project>` by default). Window `dash` hosts
//! the Ratatui TUI on the left and the active session viewer slot on the right; every master,
//! worker, and post-stage session runs in its own window until joined into the viewer slot.

use crate::workspace::Ctx;
use anyhow::{Context, Result, bail};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::process::{Command, Stdio};

thread_local! {
    static NAMES: RefCell<Option<HashMap<String, String>>> = const { RefCell::new(None) };
}

pub struct NamesSnapshot {
    prev: Option<HashMap<String, String>>,
}

impl Drop for NamesSnapshot {
    fn drop(&mut self) {
        let prev = self.prev.take();
        NAMES.with(|n| *n.borrow_mut() = prev);
    }
}

fn parse_names(out: &str) -> HashMap<String, String> {
    out.lines()
        .filter(|l| !l.is_empty())
        .map(|l| {
            let (pane, name) = l.split_once('\t').unwrap_or((l, ""));
            (pane.to_string(), name.to_string())
        })
        .collect()
}

const NAME_OPT: &str = "@poulpe_name";
const DASH_BORDER: &str = " #{?pane_active,#[fg=black#,bg=yellow#,bold] keys go here #[default] ,}\
#{?#{==:#{@poulpe_name},dash},dashboard,#{?#{@poulpe_name},#{@poulpe_name},#{pane_title}}} ";

pub struct Tmux<'a> {
    ctx: &'a Ctx,
    session: String,
}

impl<'a> Tmux<'a> {
    pub fn new(ctx: &'a Ctx) -> Self {
        Tmux {
            ctx,
            session: ctx.cfg.tmux_session(),
        }
    }

    pub fn session_name(&self) -> &str {
        &self.session
    }

    fn cmd(&self) -> Command {
        let mut c = Command::new("tmux");
        if let Some(s) = &self.ctx.tmux_socket {
            c.args(["-L", s]);
        }
        c
    }

    pub fn run(&self, args: &[&str]) -> Result<String> {
        let out = self.cmd().args(args).output().context("run tmux")?;
        if !out.status.success() {
            bail!(
                "tmux {}: {}",
                args.first().unwrap_or(&""),
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    }

    pub fn has_session(&self) -> bool {
        self.run(&["has-session", "-t", &self.session]).is_ok()
    }

    fn dash_cmd(&self) -> String {
        self.ctx
            .dash_cmd_override
            .clone()
            .unwrap_or_else(|| format!("{} tui", self.ctx.self_cmd()))
    }

    pub fn ensure_session(&self) -> Result<()> {
        if self.has_session() {
            return Ok(());
        }
        let tui = self.dash_cmd();
        let pane = self.run(&[
            "new-session",
            "-d",
            "-s",
            &self.session,
            "-n",
            "dash",
            "-x",
            "240",
            "-y",
            "60",
            "-c",
            &self.ctx.root.to_string_lossy(),
            "-P",
            "-F",
            "#{pane_id}",
            &tui,
        ])?;
        self.run(&["set-option", "-p", "-t", &pane, NAME_OPT, "dash"])?;
        let _ = self.run(&["set-option", "-t", &self.session, "mouse", "on"]);
        self.style_dash();
        Ok(())
    }

    fn style_dash(&self) {
        let w = format!("{}:dash", self.session);
        for (opt, val) in [
            ("pane-border-status", "top"),
            ("pane-active-border-style", "fg=yellow,bold"),
            ("pane-border-format", DASH_BORDER),
        ] {
            let _ = self.run(&["set-option", "-w", "-t", &w, opt, val]);
        }
    }

    pub fn ensure_dash(&self) -> Result<()> {
        if !self.has_session() {
            return self.ensure_session();
        }
        let panes = self.run(&[
            "list-panes",
            "-s",
            "-t",
            &self.session,
            "-F",
            &format!("#{{{NAME_OPT}}}"),
        ])?;
        if !panes.lines().any(|n| n == "dash") {
            let tui = self.dash_cmd();
            let pane = self.run(&[
                "new-window",
                "-t",
                &format!("{}:", self.session),
                "-n",
                "dash",
                "-c",
                &self.ctx.root.to_string_lossy(),
                "-P",
                "-F",
                "#{pane_id}",
                &tui,
            ])?;
            self.run(&["set-option", "-p", "-t", &pane, NAME_OPT, "dash"])?;
        }
        self.style_dash();
        self.run(&["select-window", "-t", &format!("{}:dash", self.session)])
            .map(|_| ())
    }

    pub fn park_viewer(&self, tui_pane: &str) {
        for p in self.viewer_panes(tui_pane) {
            let name = self
                .run(&["show-options", "-p", "-v", "-t", &p, NAME_OPT])
                .unwrap_or_else(|_| "session".into());
            let _ = self.run(&["break-pane", "-d", "-s", &p, "-n", &name]);
        }
    }

    pub fn new_window(&self, name: &str, cwd: &str, cmd: &str) -> Result<String> {
        self.ensure_session()?;
        let target = format!("{}:", self.session);
        let pane = self.run(&[
            "new-window",
            "-d",
            "-t",
            &target,
            "-n",
            name,
            "-c",
            cwd,
            "-P",
            "-F",
            "#{pane_id}",
            cmd,
        ])?;
        self.run(&["set-option", "-p", "-t", &pane, NAME_OPT, name])?;
        Ok(pane)
    }

    pub fn all_panes(&self) -> HashSet<String> {
        self.run(&["list-panes", "-a", "-F", "#{pane_id}"])
            .map(|s| s.lines().map(String::from).collect())
            .unwrap_or_default()
    }

    pub fn alive(&self, pane: &str) -> bool {
        pane.starts_with('%')
            && self
                .run(&["display-message", "-p", "-t", pane, "#{pane_id}"])
                .is_ok_and(|p| p == pane)
    }

    pub fn belongs_to(&self, pane: &str, anchor: &str) -> bool {
        let snap = NAMES.with(|n| {
            n.borrow()
                .as_ref()
                .map(|m| m.get(pane).cloned().unwrap_or_default())
        });
        let name = match snap {
            Some(name) => name,
            None => self
                .run(&["show-options", "-p", "-v", "-t", pane, NAME_OPT])
                .unwrap_or_default(),
        };
        name.is_empty() || name.starts_with(&format!("{anchor}/"))
    }

    pub fn names_snapshot(&self) -> NamesSnapshot {
        let names = self
            .run(&[
                "list-panes",
                "-a",
                "-F",
                &format!("#{{pane_id}}\t#{{{NAME_OPT}}}"),
            ])
            .map(|s| parse_names(&s))
            .unwrap_or_default();
        let prev = NAMES.with(|n| n.borrow_mut().replace(names));
        NamesSnapshot { prev }
    }

    /// Bracketed paste into `pane`, then Enter.
    pub fn type_text(&self, pane: &str, text: &str) -> Result<()> {
        if !self.alive(pane) {
            bail!("session pane {pane} is closed: run `poulpe reopen`");
        }
        let buf = format!("poulpe-{}", std::process::id());
        let mut child = self
            .cmd()
            .args(["load-buffer", "-b", &buf, "-"])
            .stdin(Stdio::piped())
            .spawn()?;
        child
            .stdin
            .take()
            .context("tmux stdin")?
            .write_all(text.as_bytes())?;
        if !child.wait()?.success() {
            bail!("tmux load-buffer failed");
        }
        self.run(&["paste-buffer", "-p", "-d", "-b", &buf, "-t", pane])?;
        std::thread::sleep(std::time::Duration::from_millis(400));
        self.run(&["send-keys", "-t", pane, "Enter"])?;
        Ok(())
    }

    pub fn kill(&self, pane: &str) -> Result<()> {
        self.run(&["kill-pane", "-t", pane]).map(|_| ())
    }

    pub fn capture(&self, pane: &str, lines: usize) -> Result<String> {
        let start = format!("-{lines}");
        self.run(&["capture-pane", "-p", "-J", "-t", pane, "-S", &start])
    }

    fn viewer_panes(&self, tui_pane: &str) -> Vec<String> {
        self.run(&["list-panes", "-t", tui_pane, "-F", "#{pane_id}"])
            .map(|s| {
                s.lines()
                    .filter(|p| *p != tui_pane)
                    .map(String::from)
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn show(&self, tui_pane: &str, pane: &str) -> Result<()> {
        if !self.alive(pane) {
            bail!("session is closed: press o to reopen");
        }
        if self.viewer_panes(tui_pane).iter().any(|p| p == pane) {
            return Ok(());
        }
        self.park_viewer(tui_pane);
        self.run(&[
            "join-pane",
            "-d",
            "-h",
            "-l",
            "62%",
            "-s",
            pane,
            "-t",
            tui_pane,
        ])?;
        Ok(())
    }

    pub fn viewer(&self, tui_pane: &str) -> Option<String> {
        self.viewer_panes(tui_pane).into_iter().next()
    }

    pub fn focus(&self, pane: &str) -> Result<()> {
        self.run(&["select-pane", "-t", pane]).map(|_| ())
    }

    pub fn zoom(&self, pane: &str) -> Result<()> {
        self.run(&["resize-pane", "-Z", "-t", pane]).map(|_| ())
    }

    pub fn attach(&self) -> Result<()> {
        if std::env::var_os("TMUX").is_some() {
            self.run(&["switch-client", "-t", &self.session])?;
            return Ok(());
        }
        use std::os::unix::process::CommandExt;
        Err(self
            .cmd()
            .args(["attach-session", "-t", &self.session])
            .exec()
            .into())
    }

    pub fn current_session(&self) -> Option<String> {
        let pane = std::env::var("TMUX_PANE").ok()?;
        self.run(&["display-message", "-p", "-t", &pane, "#S"]).ok()
    }
}
