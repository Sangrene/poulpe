//! Dynamic Ratatui TUI dashboard driven directly by `poulpe.yaml` / `poulpe.json`.
//!
//! Runs in the left pane of tmux window `dash`; selecting a session joins its tmux window
//! into the right viewer pane.

pub mod collector;

use crate::config::schema::{ForgeType, LaneKind};
use crate::engine::actions::{self, MASTER, SendOpts, StartOpts, Watch, all_done};
use crate::engine::plan::{ATTENTION_LABELS, Row as BriefRow, Snapshot, WorkerRow, analyse, worker_rows};
use crate::engine::pool::{self, Counts as PoolCounts, ItemView};
use crate::engine::tmux::Tmux;
use crate::integrations::{docs, retro, tracker};
use crate::tui::collector::{Collector, Target, Targets};
use crate::workspace::brief::{load_briefs, read_artifact_front_matter};
use crate::workspace::state::{has_state, live, load_state, receipts};
use crate::workspace::{Ctx, age, fmt_age, now_ts};
use anyhow::Result;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, Clear, List, ListItem, ListState, Paragraph, Row, Table, TableState, Tabs, Wrap,
};
use ratatui::{DefaultTerminal, Frame};
use std::collections::{BTreeSet, HashSet, VecDeque};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

const STATE_EVERY: Duration = Duration::from_secs(2);

#[derive(Clone)]
struct SessionRow {
    who: String,
    agent: String,
    model: String,
    pane: String,
    alive: bool,
    label: String,
    detail: String,
}

#[derive(Default)]
struct AnchorView {
    name: String,
    lane_id: String,
    lane_kind: LaneKind,
    running: bool,
    gate_written: bool,
    verdict: String,
    fix: String,
    repos_meta: String,
    pool_items: Vec<ItemView>,
    pool_counts: PoolCounts,
    retro_exists: bool,
    docs_label: String,
    docs_complete: bool,
    rows: Vec<BriefRow>,
    workers: Vec<WorkerRow>,
    sessions: Vec<SessionRow>,
    targets: Vec<Target>,
    tickets: BTreeSet<String>,
    watch: Option<Watch>,
    last_activity: String,
    status_label: String,
    finished: bool,
    blockers: Vec<String>,
}

enum Modal {
    None,
    ConfirmSend { anchor: String, ready: Vec<String> },
    InputSay { anchor: String, who: String, buf: String },
    InputStart { lane_id: String, buf: String },
    ConfirmReopen { anchor: String, closed: usize },
}

#[derive(Clone)]
enum Screen {
    Lanes,
    Anchor(String),
}

struct App {
    ctx: Ctx,
    collector: Collector,
    tui_pane: String,
    lane_ids: Vec<String>,
    lane_idx: usize,
    screen: Screen,
    anchors: Vec<AnchorView>,
    anchor_table: TableState,
    session_list: ListState,
    detail_tabs: Vec<&'static str>,
    detail_tab: usize,
    detail_scroll: u16,
    events: VecDeque<String>,
    modal: Modal,
    last_refresh: Instant,
    should_quit: bool,
}

impl App {
    fn new(ctx: Ctx) -> Self {
        let collector = Collector::spawn(ctx.clone());
        let tui_pane = std::env::var("TMUX_PANE").unwrap_or_default();
        let lane_ids: Vec<String> = ctx.cfg.lanes.keys().cloned().collect();
        let mut detail_tabs = vec!["Briefs", "Repos"];
        if ctx.cfg.forge.kind != ForgeType::None {
            detail_tabs.push("PRs");
        }
        if tracker::enabled(&ctx) {
            detail_tabs.push("Tracker");
        }
        detail_tabs.push("Blockers");

        let mut app = App {
            ctx,
            collector,
            tui_pane,
            lane_ids,
            lane_idx: 0,
            screen: Screen::Lanes,
            anchors: Vec::new(),
            anchor_table: TableState::default(),
            session_list: ListState::default(),
            detail_tabs,
            detail_tab: 0,
            detail_scroll: 0,
            events: VecDeque::with_capacity(50),
            modal: Modal::None,
            last_refresh: Instant::now() - STATE_EVERY,
            should_quit: false,
        };
        app.refresh();
        app
    }

    fn current_lane_id(&self) -> &str {
        self.lane_ids
            .get(self.lane_idx)
            .map(String::as_str)
            .unwrap_or("feature")
    }

    fn log(&mut self, msg: impl Into<String>) {
        if self.events.len() >= 40 {
            self.events.pop_front();
        }
        self.events.push_back(msg.into());
    }

    fn refresh(&mut self) {
        let now = now_ts();
        let tmux = Tmux::new(&self.ctx);
        let _snap_guard = tmux.names_snapshot();
        let panes = tmux.all_panes();
        let doc_log = docs::Log::load(&self.ctx);
        let cache = self.collector.cache.lock().unwrap();

        let mut all_targets = Targets::default();
        let mut new_anchors = Vec::new();
        let mut prev_watches: std::collections::HashMap<String, Watch> = self
            .anchors
            .iter()
            .filter_map(|a| Some((a.name.clone(), a.watch.clone()?)))
            .collect();
        let mut new_events = Vec::new();

        for lane_id in &self.lane_ids {
            let Some(lane) = self.ctx.cfg.lanes.get(lane_id) else {
                continue;
            };
            for anchor in self.ctx.anchors_for_lane(lane_id) {
                let av = build_anchor_view(
                    &self.ctx,
                    lane_id,
                    lane,
                    &anchor,
                    &panes,
                    &doc_log,
                    &cache,
                    now,
                );
                if let (Some(prev), Some(cur)) = (prev_watches.remove(&anchor), &av.watch) {
                    for ev in actions::changes(&self.ctx, &anchor, lane, &prev, cur) {
                        new_events.push(format!("{anchor}: {ev}"));
                    }
                }
                all_targets.repos.extend(av.targets.clone());
                if tracker::enabled(&self.ctx) {
                    all_targets.tracker_keys.push(anchor.clone());
                    for t in &av.tickets {
                        all_targets.tracker_keys.push(t.clone());
                    }
                }
                new_anchors.push(av);
            }
        }
        drop(cache);

        all_targets.tracker_keys.sort();
        all_targets.tracker_keys.dedup();
        *self.collector.targets.lock().unwrap() = all_targets;

        // Sort unfinished anchors first, finished dimmed at the bottom
        new_anchors.sort_by(|a, b| a.finished.cmp(&b.finished).then_with(|| a.name.cmp(&b.name)));
        self.anchors = new_anchors;
        for ev in new_events {
            self.log(ev);
        }
        self.clamp_selection();
        self.last_refresh = Instant::now();
    }

    fn visible_anchors(&self) -> Vec<&AnchorView> {
        let lane = self.current_lane_id();
        self.anchors.iter().filter(|a| a.lane_id == lane).collect()
    }

    fn clamp_selection(&mut self) {
        let len = self.visible_anchors().len();
        if len == 0 {
            self.anchor_table.select(None);
        } else {
            let cur = self.anchor_table.selected().unwrap_or(0).min(len - 1);
            self.anchor_table.select(Some(cur));
        }
        if let Screen::Anchor(name) = &self.screen {
            let slen = self
                .anchors
                .iter()
                .find(|a| &a.name == name)
                .map(|a| a.sessions.len())
                .unwrap_or(0);
            if slen == 0 {
                self.session_list.select(None);
            } else {
                let cur = self.session_list.selected().unwrap_or(0).min(slen - 1);
                self.session_list.select(Some(cur));
            }
        }
    }

    fn selected_anchor_name(&self) -> Option<String> {
        let vis = self.visible_anchors();
        let idx = self.anchor_table.selected()?;
        vis.get(idx).map(|a| a.name.clone())
    }

    fn handle_key(&mut self, key: KeyEvent) {
        if key.kind != KeyEventKind::Press {
            return;
        }
        if !matches!(self.modal, Modal::None) {
            self.handle_modal_key(key);
            return;
        }
        match &self.screen {
            Screen::Lanes => self.handle_lanes_key(key),
            Screen::Anchor(name) => {
                let n = name.clone();
                self.handle_anchor_key(key, &n);
            }
        }
    }

    fn handle_modal_key(&mut self, key: KeyEvent) {
        let modal = std::mem::replace(&mut self.modal, Modal::None);
        match modal {
            Modal::None => {}
            Modal::ConfirmSend { anchor, ready } => match key.code {
                KeyCode::Char('y') | KeyCode::Enter => {
                    match actions::send(
                        &self.ctx,
                        &anchor,
                        &SendOpts {
                            stems: Vec::new(),
                            ready: true,
                            force: false,
                            resend: false,
                        },
                    ) {
                        Ok(lines) => {
                            for l in lines {
                                self.log(format!("{anchor}: {l}"));
                            }
                        }
                        Err(e) => self.log(format!("send error: {e}")),
                    }
                    self.refresh();
                }
                KeyCode::Char('n') | KeyCode::Esc => {}
                _ => {
                    self.modal = Modal::ConfirmSend { anchor, ready };
                }
            },
            Modal::ConfirmReopen { anchor, closed } => match key.code {
                KeyCode::Char('y') => {
                    match actions::reopen(&self.ctx, &anchor) {
                        Ok(lines) => {
                            for l in lines {
                                self.log(format!("{anchor}: {l}"));
                            }
                        }
                        Err(e) => self.log(format!("reopen error: {e}")),
                    }
                    self.enter_anchor(&anchor);
                }
                KeyCode::Char('n') | KeyCode::Enter => {
                    self.enter_anchor(&anchor);
                }
                KeyCode::Esc => {}
                _ => {
                    self.modal = Modal::ConfirmReopen { anchor, closed };
                }
            },
            Modal::InputSay {
                anchor,
                who,
                mut buf,
            } => match key.code {
                KeyCode::Esc => {}
                KeyCode::Enter => {
                    if !buf.trim().is_empty() {
                        match actions::say(&self.ctx, &anchor, &who, &buf) {
                            Ok(lines) => {
                                for l in lines {
                                    self.log(format!("{anchor}: {l}"));
                                }
                            }
                            Err(e) => self.log(format!("say error: {e}")),
                        }
                    }
                }
                KeyCode::Backspace => {
                    buf.pop();
                    self.modal = Modal::InputSay { anchor, who, buf };
                }
                KeyCode::Char(c) => {
                    buf.push(c);
                    self.modal = Modal::InputSay { anchor, who, buf };
                }
                _ => {
                    self.modal = Modal::InputSay { anchor, who, buf };
                }
            },
            Modal::InputStart { lane_id, mut buf } => match key.code {
                KeyCode::Esc => {}
                KeyCode::Enter => {
                    let key_s = buf.trim().to_string();
                    if !key_s.is_empty() {
                        match actions::start(
                            &self.ctx,
                            &key_s,
                            &StartOpts {
                                lane: Some(lane_id),
                                ..Default::default()
                            },
                        ) {
                            Ok(lines) => {
                                for l in lines {
                                    self.log(l);
                                }
                            }
                            Err(e) => self.log(format!("start error: {e}")),
                        }
                        self.refresh();
                    }
                }
                KeyCode::Backspace => {
                    buf.pop();
                    self.modal = Modal::InputStart { lane_id, buf };
                }
                KeyCode::Char(c) => {
                    buf.push(c);
                    self.modal = Modal::InputStart { lane_id, buf };
                }
                _ => {
                    self.modal = Modal::InputStart { lane_id, buf };
                }
            },
        }
    }

    fn enter_anchor(&mut self, anchor: &str) {
        self.screen = Screen::Anchor(anchor.to_string());
        self.detail_tab = 0;
        self.detail_scroll = 0;
        self.session_list.select(Some(0));
        self.refresh();
        // Auto-show master pane if alive
        if let Some(av) = self.anchors.iter().find(|a| a.name == anchor)
            && let Some(s) = av.sessions.first()
            && s.alive
            && !self.tui_pane.is_empty()
        {
            let _ = Tmux::new(&self.ctx).show(&self.tui_pane, &s.pane);
        }
    }

    fn handle_lanes_key(&mut self, key: KeyEvent) {
        let vis_len = self.visible_anchors().len();
        match key.code {
            KeyCode::Char('q') => self.should_quit = true,
            KeyCode::Tab | KeyCode::Char(']') => {
                if !self.lane_ids.is_empty() {
                    self.lane_idx = (self.lane_idx + 1) % self.lane_ids.len();
                    self.anchor_table.select(Some(0));
                    self.clamp_selection();
                }
            }
            KeyCode::BackTab | KeyCode::Char('[') => {
                if !self.lane_ids.is_empty() {
                    self.lane_idx = (self.lane_idx + self.lane_ids.len() - 1) % self.lane_ids.len();
                    self.anchor_table.select(Some(0));
                    self.clamp_selection();
                }
            }
            KeyCode::Char('j') | KeyCode::Down => {
                if vis_len > 0 {
                    let next = (self.anchor_table.selected().unwrap_or(0) + 1) % vis_len;
                    self.anchor_table.select(Some(next));
                }
            }
            KeyCode::Char('k') | KeyCode::Up => {
                if vis_len > 0 {
                    let cur = self.anchor_table.selected().unwrap_or(0);
                    let prev = if cur == 0 { vis_len - 1 } else { cur - 1 };
                    self.anchor_table.select(Some(prev));
                }
            }
            KeyCode::Enter => {
                if let Some(name) = self.selected_anchor_name() {
                    let closed = self
                        .anchors
                        .iter()
                        .find(|a| a.name == name)
                        .map(|a| a.sessions.iter().filter(|s| !s.alive).count())
                        .unwrap_or(0);
                    if closed > 0 {
                        self.modal = Modal::ConfirmReopen {
                            anchor: name,
                            closed,
                        };
                    } else {
                        self.enter_anchor(&name);
                    }
                }
            }
            KeyCode::Char('o') => {
                if let Some(name) = self.selected_anchor_name() {
                    match actions::reopen(&self.ctx, &name) {
                        Ok(lines) => {
                            for l in lines {
                                self.log(format!("{name}: {l}"));
                            }
                        }
                        Err(e) => self.log(format!("reopen error: {e}")),
                    }
                    self.enter_anchor(&name);
                }
            }
            KeyCode::Char('r') => {
                self.collector.force.store(true, Ordering::Relaxed);
                self.refresh();
                self.log("refreshed");
            }
            KeyCode::Char('s') => {
                let lane_id = self.current_lane_id().to_string();
                let kind = self
                    .ctx
                    .cfg
                    .lanes
                    .get(&lane_id)
                    .map(|l| l.kind.clone())
                    .unwrap_or(LaneKind::Dag);
                if kind == LaneKind::Pool {
                    match pool::start(
                        &self.ctx,
                        &lane_id,
                        &pool::PoolStartOpts {
                            query: None,
                            keys: Vec::new(),
                            limit: None,
                            parallel: None,
                            agent: None,
                            master_model: None,
                            worker_model: None,
                        },
                    ) {
                        Ok(lines) => {
                            for l in lines {
                                self.log(l);
                            }
                        }
                        Err(e) => self.log(format!("pool start error: {e}")),
                    }
                    self.refresh();
                } else if let Some(name) = self.selected_anchor_name() {
                    match actions::start(
                        &self.ctx,
                        &name,
                        &StartOpts {
                            lane: Some(lane_id),
                            ..Default::default()
                        },
                    ) {
                        Ok(lines) => {
                            for l in lines {
                                self.log(l);
                            }
                        }
                        Err(e) => self.log(format!("start error: {e}")),
                    }
                    self.refresh();
                } else {
                    self.modal = Modal::InputStart {
                        lane_id,
                        buf: String::new(),
                    };
                }
            }
            KeyCode::Char('n') => {
                let lane_id = self.current_lane_id().to_string();
                self.modal = Modal::InputStart {
                    lane_id,
                    buf: String::new(),
                };
            }
            KeyCode::Char(c) => {
                // Check configured lane shortcuts
                if let Some((lid, lane)) = self
                    .ctx
                    .cfg
                    .lanes
                    .iter()
                    .find(|(_, l)| l.shortcut == Some(c))
                    .map(|(k, v)| (k.clone(), v.clone()))
                {
                    if let Some(pos) = self.lane_ids.iter().position(|x| x == &lid) {
                        self.lane_idx = pos;
                    }
                    if lane.kind == LaneKind::Pool {
                        match pool::start(
                            &self.ctx,
                            &lid,
                            &pool::PoolStartOpts {
                                query: None,
                                keys: Vec::new(),
                                limit: None,
                                parallel: None,
                                agent: None,
                                master_model: None,
                                worker_model: None,
                            },
                        ) {
                            Ok(lines) => {
                                for l in lines {
                                    self.log(l);
                                }
                            }
                            Err(e) => self.log(format!("pool start error: {e}")),
                        }
                        self.refresh();
                    } else {
                        self.modal = Modal::InputStart {
                            lane_id: lid,
                            buf: String::new(),
                        };
                    }
                }
            }
            _ => {}
        }
    }

    fn handle_anchor_key(&mut self, key: KeyEvent, anchor: &str) {
        let sessions_len = self
            .anchors
            .iter()
            .find(|a| a.name == anchor)
            .map(|a| a.sessions.len())
            .unwrap_or(0);
        match key.code {
            KeyCode::Char('q') => self.should_quit = true,
            KeyCode::Esc => {
                if !self.tui_pane.is_empty() {
                    Tmux::new(&self.ctx).park_viewer(&self.tui_pane);
                }
                self.screen = Screen::Lanes;
                self.refresh();
            }
            KeyCode::Char('j') | KeyCode::Down => {
                if sessions_len > 0 {
                    let next = (self.session_list.selected().unwrap_or(0) + 1) % sessions_len;
                    self.session_list.select(Some(next));
                }
            }
            KeyCode::Char('k') | KeyCode::Up => {
                if sessions_len > 0 {
                    let cur = self.session_list.selected().unwrap_or(0);
                    let prev = if cur == 0 { sessions_len - 1 } else { cur - 1 };
                    self.session_list.select(Some(prev));
                }
            }
            KeyCode::Char('J') => {
                self.detail_scroll = self.detail_scroll.saturating_add(3);
            }
            KeyCode::Char('K') => {
                self.detail_scroll = self.detail_scroll.saturating_sub(3);
            }
            KeyCode::Char(']') => {
                self.detail_tab = (self.detail_tab + 1) % self.detail_tabs.len();
                self.detail_scroll = 0;
            }
            KeyCode::Char('[') => {
                self.detail_tab =
                    (self.detail_tab + self.detail_tabs.len() - 1) % self.detail_tabs.len();
                self.detail_scroll = 0;
            }
            KeyCode::Char(d @ '1'..='9') => {
                let idx = (d as usize) - ('1' as usize);
                if idx < self.detail_tabs.len() {
                    self.detail_tab = idx;
                    self.detail_scroll = 0;
                }
            }
            KeyCode::Enter => {
                if let Some(s) = self.selected_session(anchor)
                    && !self.tui_pane.is_empty()
                {
                    if let Err(e) = Tmux::new(&self.ctx).show(&self.tui_pane, &s.pane) {
                        self.log(format!("viewer: {e}"));
                    }
                }
            }
            KeyCode::Tab => {
                if let Some(s) = self.selected_session(anchor)
                    && !self.tui_pane.is_empty()
                {
                    let t = Tmux::new(&self.ctx);
                    if t.show(&self.tui_pane, &s.pane).is_ok() {
                        let _ = t.focus(&s.pane);
                    }
                }
            }
            KeyCode::Char('z') => {
                if !self.tui_pane.is_empty() {
                    let t = Tmux::new(&self.ctx);
                    if let Some(v) = t.viewer(&self.tui_pane) {
                        let _ = t.zoom(&v);
                    }
                }
            }
            KeyCode::Char('S') => {
                if let Some(av) = self.anchors.iter().find(|a| a.name == anchor) {
                    let ready: Vec<String> = av
                        .rows
                        .iter()
                        .filter(|r| r.ready)
                        .map(|r| r.brief.stem.clone())
                        .collect();
                    if ready.is_empty() {
                        self.log(format!("{anchor}: no ready briefs to send"));
                    } else {
                        self.modal = Modal::ConfirmSend {
                            anchor: anchor.to_string(),
                            ready,
                        };
                    }
                }
            }
            KeyCode::Char('y') => {
                if let Some(s) = self.selected_session(anchor) {
                    self.modal = Modal::InputSay {
                        anchor: anchor.to_string(),
                        who: s.who,
                        buf: String::new(),
                    };
                }
            }
            KeyCode::Char('o') => {
                match actions::reopen(&self.ctx, anchor) {
                    Ok(lines) => {
                        for l in lines {
                            self.log(format!("{anchor}: {l}"));
                        }
                    }
                    Err(e) => self.log(format!("reopen error: {e}")),
                }
                self.refresh();
            }
            KeyCode::Char('s') => {
                match actions::start(&self.ctx, anchor, &StartOpts::default()) {
                    Ok(lines) => {
                        for l in lines {
                            self.log(l);
                        }
                    }
                    Err(e) => self.log(format!("start error: {e}")),
                }
                self.refresh();
            }
            KeyCode::Char('r') => {
                self.collector.force.store(true, Ordering::Relaxed);
                self.refresh();
                self.log("refreshed");
            }
            _ => {}
        }
    }

    fn selected_session(&self, anchor: &str) -> Option<SessionRow> {
        let av = self.anchors.iter().find(|a| a.name == anchor)?;
        let idx = self.session_list.selected()?;
        av.sessions.get(idx).cloned()
    }

    fn draw(&mut self, f: &mut Frame) {
        match self.screen.clone() {
            Screen::Lanes => self.draw_lanes(f),
            Screen::Anchor(name) => self.draw_anchor(f, &name),
        }
        self.draw_modal(f);
    }

    fn draw_lanes(&mut self, f: &mut Frame) {
        let chunks = Layout::vertical([
            Constraint::Length(3),
            Constraint::Min(10),
            Constraint::Length(7),
            Constraint::Length(4),
            Constraint::Length(1),
        ])
        .split(f.area());

        // Dynamic Lane Tabs
        let titles: Vec<Line> = self
            .lane_ids
            .iter()
            .map(|id| {
                let label = self
                    .ctx
                    .cfg
                    .lanes
                    .get(id)
                    .map(|l| l.label.as_str())
                    .unwrap_or(id);
                let count = self.anchors.iter().filter(|a| &a.lane_id == id).count();
                Line::from(format!(" {label} ({count}) "))
            })
            .collect();
        let tabs = Tabs::new(titles)
            .select(self.lane_idx)
            .block(
                Block::bordered().title(format!(
                    " Poulpe — {} [tmux: {}] ",
                    self.ctx.cfg.project,
                    self.ctx.cfg.tmux_session()
                )),
            )
            .highlight_style(
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            );
        f.render_widget(tabs, chunks[0]);

        // Anchors table for active lane
        let lane_id = self.current_lane_id().to_string();
        let lane_kind = self
            .ctx
            .cfg
            .lanes
            .get(&lane_id)
            .map(|l| l.kind.clone())
            .unwrap_or(LaneKind::Dag);
        let has_tracker = tracker::enabled(&self.ctx);
        let has_docs = docs::enabled(&self.ctx);
        let cache = self.collector.cache.lock().unwrap();

        let vis: Vec<&AnchorView> = self
            .anchors
            .iter()
            .filter(|a| a.lane_id == lane_id)
            .collect();

        let (header, rows, widths): (Row, Vec<Row>, Vec<Constraint>) = match lane_kind {
            LaneKind::Pool => {
                let h = Row::new(["Run", "Swept", "Queued", "Running", "Reported", "Blocked", "Status"])
                    .style(Style::default().add_modifier(Modifier::BOLD));
                let rs = vis
                    .iter()
                    .map(|a| {
                        let style = if a.finished {
                            Style::default().fg(Color::DarkGray)
                        } else {
                            Style::default()
                        };
                        Row::new([
                            a.name.clone(),
                            a.pool_counts.swept.to_string(),
                            a.pool_counts.queued.to_string(),
                            a.pool_counts.running.to_string(),
                            a.pool_counts.reported.to_string(),
                            a.pool_counts.blocked.to_string(),
                            a.status_label.clone(),
                        ])
                        .style(style)
                    })
                    .collect();
                (
                    h,
                    rs,
                    vec![
                        Constraint::Length(18),
                        Constraint::Length(7),
                        Constraint::Length(8),
                        Constraint::Length(9),
                        Constraint::Length(10),
                        Constraint::Length(9),
                        Constraint::Min(14),
                    ],
                )
            }
            LaneKind::Staged => {
                let mut cols = vec!["Anchor", "Verdict", "Fix", "Sessions", "Status"];
                let mut w = vec![
                    Constraint::Length(14),
                    Constraint::Length(14),
                    Constraint::Length(14),
                    Constraint::Length(12),
                    Constraint::Min(18),
                ];
                if has_tracker {
                    cols.push("Tracker");
                    w.push(Constraint::Length(18));
                }
                let h = Row::new(cols).style(Style::default().add_modifier(Modifier::BOLD));
                let rs = vis
                    .iter()
                    .map(|a| {
                        let open = a.sessions.iter().filter(|s| s.alive).count();
                        let sess = if a.sessions.is_empty() {
                            String::new()
                        } else {
                            format!("{open}/{} open", a.sessions.len())
                        };
                        let mut cells = vec![
                            a.name.clone(),
                            a.verdict.clone(),
                            a.fix.clone(),
                            sess,
                            a.status_label.clone(),
                        ];
                        if has_tracker {
                            let st = cache
                                .issues
                                .get(&a.name)
                                .map(|i| i.status.clone())
                                .unwrap_or_default();
                            cells.push(st);
                        }
                        let style = if a.finished {
                            Style::default().fg(Color::DarkGray)
                        } else {
                            Style::default()
                        };
                        Row::new(cells).style(style)
                    })
                    .collect();
                (h, rs, w)
            }
            LaneKind::Dag => {
                let mut cols = vec!["Anchor", "Briefs", "Sessions", "Status"];
                let mut w = vec![
                    Constraint::Length(16),
                    Constraint::Length(9),
                    Constraint::Length(12),
                    Constraint::Min(22),
                ];
                if has_docs {
                    cols.push("Docs");
                    w.push(Constraint::Length(16));
                }
                if has_tracker {
                    cols.push("Tracker");
                    w.push(Constraint::Length(18));
                }
                let h = Row::new(cols).style(Style::default().add_modifier(Modifier::BOLD));
                let rs = vis
                    .iter()
                    .map(|a| {
                        let done = a.rows.iter().filter(|r| r.state == "done").count();
                        let briefs = format!("{done}/{}", a.rows.len());
                        let open = a.sessions.iter().filter(|s| s.alive).count();
                        let sess = if a.sessions.is_empty() {
                            String::new()
                        } else {
                            format!("{open}/{} open", a.sessions.len())
                        };
                        let mut cells = vec![a.name.clone(), briefs, sess, a.status_label.clone()];
                        if has_docs {
                            cells.push(a.docs_label.clone());
                        }
                        if has_tracker {
                            let st = cache
                                .issues
                                .get(&a.name)
                                .map(|i| i.status.clone())
                                .unwrap_or_default();
                            cells.push(st);
                        }
                        let style = if a.finished {
                            Style::default().fg(Color::DarkGray)
                        } else {
                            Style::default()
                        };
                        Row::new(cells).style(style)
                    })
                    .collect();
                (h, rs, w)
            }
        };
        drop(cache);

        let table = Table::new(rows, widths)
            .header(header)
            .block(Block::bordered().title(format!(" {lane_id} ")))
            .row_highlight_style(Style::default().bg(Color::DarkGray).add_modifier(Modifier::BOLD));
        f.render_stateful_widget(table, chunks[1], &mut self.anchor_table);

        // Blockers across current lane
        let blockers: Vec<ListItem> = self
            .anchors
            .iter()
            .filter(|a| a.lane_id == lane_id)
            .flat_map(|a| {
                a.blockers
                    .iter()
                    .map(|b| ListItem::new(format!("{:<14} {b}", a.name)))
            })
            .collect();
        let blockers_widget = if blockers.is_empty() {
            List::new(vec![ListItem::new("No active blockers").style(Style::default().fg(Color::DarkGray))])
        } else {
            List::new(blockers).style(Style::default().fg(Color::Yellow))
        };
        f.render_widget(
            blockers_widget.block(Block::bordered().title(" Blockers ")),
            chunks[2],
        );

        // Recent events
        let evs: Vec<ListItem> = self
            .events
            .iter()
            .rev()
            .take(2)
            .map(|e| ListItem::new(e.as_str()))
            .collect();
        f.render_widget(
            List::new(evs).block(Block::bordered().title(" Events ")),
            chunks[3],
        );

        let help = Paragraph::new(
            " Tab/[/]: lanes  j/k: move  Enter: open  s: start  n: new anchor  o: reopen  r: refresh  q: quit ",
        )
        .style(Style::default().fg(Color::Cyan));
        f.render_widget(help, chunks[4]);
    }

    fn draw_anchor(&mut self, f: &mut Frame, anchor: &str) {
        let outer = Layout::vertical([Constraint::Min(8), Constraint::Length(1)]).split(f.area());
        let cols =
            Layout::horizontal([Constraint::Length(30), Constraint::Min(32)]).split(outer[0]);

        let Some(av) = self.anchors.iter().find(|a| a.name == anchor) else {
            f.render_widget(
                Paragraph::new(format!("Anchor {anchor} not found (press Esc)")),
                outer[0],
            );
            return;
        };

        // Left: sessions list
        let items: Vec<ListItem> = av
            .sessions
            .iter()
            .map(|s| {
                let dot = if s.alive { "●" } else { "○" };
                let model = if s.model.is_empty() {
                    s.agent.clone()
                } else {
                    format!("{}:{}", s.agent, s.model)
                };
                let style = if ATTENTION_LABELS.iter().any(|l| s.label.contains(l)) {
                    Style::default().fg(Color::Yellow)
                } else if !s.alive {
                    Style::default().fg(Color::DarkGray)
                } else {
                    Style::default()
                };
                let sub = if s.detail.is_empty() {
                    format!("   [{model}]")
                } else {
                    format!("   [{model}] {}", s.detail)
                };
                ListItem::new(vec![
                    Line::from(format!("{dot} {} ({})", s.who, s.label)),
                    Line::from(Span::styled(sub, Style::default().fg(Color::DarkGray))),
                ])
                .style(style)
            })
            .collect();
        let sess_list = List::new(items)
            .block(Block::bordered().title(format!(" {anchor} sessions ")))
            .highlight_style(Style::default().bg(Color::DarkGray).add_modifier(Modifier::BOLD));
        f.render_stateful_widget(sess_list, cols[0], &mut self.session_list);

        // Right/center: detail tabs
        let right = Layout::vertical([Constraint::Length(3), Constraint::Min(5)]).split(cols[1]);
        let tab_titles: Vec<Line> = self
            .detail_tabs
            .iter()
            .enumerate()
            .map(|(i, t)| Line::from(format!(" {} {t} ", i + 1)))
            .collect();
        let tabs = Tabs::new(tab_titles)
            .select(self.detail_tab)
            .block(Block::bordered().title(format!(" {anchor} [{}] ", av.lane_id)))
            .highlight_style(Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD));
        f.render_widget(tabs, right[0]);

        let tab_name = self.detail_tabs[self.detail_tab];
        let cache = self.collector.cache.lock().unwrap();
        let body_lines: Vec<Line> = match tab_name {
            "Briefs" => {
                if av.lane_kind == LaneKind::Pool {
                    av.pool_items
                        .iter()
                        .map(|iv| {
                            Line::from(format!(
                                "{:<12} {:<11} {:<12} {:<14} {}",
                                iv.item.key,
                                iv.item.sweep,
                                iv.progress.label(),
                                iv.verdict,
                                iv.fix
                            ))
                        })
                        .collect()
                } else if av.rows.is_empty() {
                    vec![Line::from("No briefs yet (staged pre-DAG phase or empty).")]
                } else {
                    av.rows
                        .iter()
                        .map(|r| {
                            Line::from(format!(
                                "{:<8} {:<30} {:<18} {}",
                                r.state,
                                r.brief.stem,
                                r.exec,
                                r.why()
                            ))
                        })
                        .collect()
                }
            }
            "Repos" => av
                .targets
                .iter()
                .map(|t| match cache.repos.get(&(anchor.to_string(), t.repo.clone())) {
                    Some(info) if info.error.is_none() => Line::from(format!(
                        "{:<22} cur={:<24} dirty={} +{} -{}",
                        t.repo,
                        info.current,
                        info.dirty,
                        info.ahead.unwrap_or(0),
                        info.behind.unwrap_or(0)
                    )),
                    Some(info) => Line::from(format!(
                        "{:<22} ERROR: {}",
                        t.repo,
                        info.error.as_deref().unwrap_or("")
                    )),
                    None => Line::from(format!("{:<22} loading...", t.repo)),
                })
                .collect(),
            "PRs" => av
                .targets
                .iter()
                .map(|t| match cache.prs.get(&(anchor.to_string(), t.repo.clone())) {
                    Some(p) => Line::from(format!(
                        "{:<22} {:<7} checks={:<7} rev={:<10} {}",
                        t.repo, p.state, p.checks, p.review, p.url
                    )),
                    None => Line::from(format!("{:<22} (no PR found)", t.repo)),
                })
                .collect(),
            "Tracker" => {
                let mut ls = Vec::new();
                if let Some(err) = &cache.tracker_error {
                    ls.push(Line::from(format!("Tracker error: {err}")));
                }
                for key in std::iter::once(anchor.to_string()).chain(av.tickets.iter().cloned()) {
                    if let Some(iss) = cache.issues.get(&key) {
                        ls.push(Line::from(format!(
                            "{:<12} [{:<18}] {:<16} {}",
                            key, iss.status, iss.assignee, iss.summary
                        )));
                    }
                }
                if ls.is_empty() {
                    ls.push(Line::from("No tracker records fetched yet."));
                }
                ls
            }
            "Blockers" => {
                if av.blockers.is_empty() {
                    vec![Line::from("No blockers for this anchor.")]
                } else {
                    av.blockers.iter().map(|b| Line::from(b.as_str())).collect()
                }
            }
            _ => Vec::new(),
        };
        drop(cache);

        let body = Paragraph::new(body_lines)
            .block(Block::bordered().title(format!(" {tab_name} ")))
            .wrap(Wrap { trim: false })
            .scroll((self.detail_scroll, 0));
        f.render_widget(body, right[1]);

        let help = Paragraph::new(
            " Esc: back  j/k: session  Enter: view  Tab: focus  z: zoom  1-5/[/]: tabs  S: send ready  y: say  o: reopen  q: quit ",
        )
        .style(Style::default().fg(Color::Cyan));
        f.render_widget(help, outer[1]);
    }

    fn draw_modal(&self, f: &mut Frame) {
        let (title, body) = match &self.modal {
            Modal::None => return,
            Modal::ConfirmSend { anchor, ready } => (
                format!(" Send ready briefs ({anchor}) "),
                format!(
                    "Send {} ready brief(s)?\n\n{}\n\n[y/Enter] yes   [n/Esc] cancel",
                    ready.len(),
                    ready.join("\n")
                ),
            ),
            Modal::ConfirmReopen { anchor, closed } => (
                format!(" Reopen closed sessions ({anchor}) "),
                format!(
                    "{closed} closed session(s) found.\n\n[y] reopen & enter   [n/Enter] enter without reopening   [Esc] cancel"
                ),
            ),
            Modal::InputSay { anchor, who, buf } => (
                format!(" Say to {anchor}/{who} "),
                format!("> {buf}_\n\n[Enter] send   [Esc] cancel"),
            ),
            Modal::InputStart { lane_id, buf } => (
                format!(" Start new anchor in lane `{lane_id}` "),
                format!("Anchor key: {buf}_\n\n[Enter] start   [Esc] cancel"),
            ),
        };
        let area = centered_rect(60, 30, f.area());
        f.render_widget(Clear, area);
        let p = Paragraph::new(body)
            .block(
                Block::bordered()
                    .title(title)
                    .style(Style::default().fg(Color::Yellow)),
            )
            .wrap(Wrap { trim: false });
        f.render_widget(p, area);
    }
}

fn centered_rect(percent_x: u16, percent_y: u16, r: Rect) -> Rect {
    let v = Layout::vertical([
        Constraint::Percentage((100 - percent_y) / 2),
        Constraint::Percentage(percent_y),
        Constraint::Percentage((100 - percent_y) / 2),
    ])
    .split(r);
    Layout::horizontal([
        Constraint::Percentage((100 - percent_x) / 2),
        Constraint::Percentage(percent_x),
        Constraint::Percentage((100 - percent_x) / 2),
    ])
    .split(v[1])[1]
}

#[allow(clippy::too_many_arguments)]
fn build_anchor_view(
    ctx: &Ctx,
    lane_id: &str,
    lane: &crate::config::schema::LaneConfig,
    anchor: &str,
    panes: &HashSet<String>,
    doc_log: &docs::Log,
    _cache: &collector::Cache,
    now: i64,
) -> AnchorView {
    let mut av = AnchorView {
        name: anchor.to_string(),
        lane_id: lane_id.to_string(),
        lane_kind: lane.kind.clone(),
        retro_exists: retro::retro_path(ctx, anchor).exists(),
        ..Default::default()
    };

    if lane.kind == LaneKind::Pool {
        if let Ok(run) = pool::load_run(ctx, lane_id, anchor) {
            let items = pool::view(ctx, lane_id, &run, panes, now);
            av.pool_counts = pool::counts(&items);
            for iv in &items {
                if !iv.attention.is_empty() {
                    av.blockers
                        .push(format!("{}: {}", iv.item.key, iv.attention));
                }
            }
            av.pool_items = items;
        }
        if let Ok(st) = load_state(ctx, anchor) {
            let alive = panes.contains(&st.master);
            av.running = alive;
            let live_m = live(ctx, anchor).remove(MASTER);
            av.sessions.push(SessionRow {
                who: MASTER.into(),
                agent: st.agent.clone(),
                model: st.master_model.clone().unwrap_or_default(),
                pane: st.master,
                alive,
                label: live_m
                    .as_ref()
                    .map(|l| l.state.clone())
                    .unwrap_or_else(|| if alive { "running".into() } else { "closed".into() }),
                detail: live_m.map(|l| l.detail).unwrap_or_default(),
            });
        }
        let report_exists = ctx
            .pool_runs_dir(lane)
            .join(anchor)
            .join(&lane.report_file)
            .exists();
        av.finished = report_exists && !av.running;
        av.status_label = if report_exists {
            "report written".into()
        } else if av.running {
            format!("running ({} active)", av.pool_counts.running)
        } else {
            "paused".into()
        };
        return av;
    }

    // Staged gate metadata
    if let Some(gf) = &lane.gate_file {
        let fm = read_artifact_front_matter(ctx, anchor, gf);
        if !fm.is_empty() {
            av.gate_written = true;
            av.verdict = fm.get("verdict").cloned().unwrap_or_default();
            av.fix = fm.get("fix").cloned().unwrap_or_default();
            av.repos_meta = fm.get("repos").cloned().unwrap_or_default();
        }
    }

    let briefs = load_briefs(ctx, anchor).unwrap_or_default();
    for b in briefs.values() {
        av.tickets.insert(b.ticket.clone());
    }
    if docs::enabled(ctx) {
        let sync = doc_log.sync(&av.tickets);
        av.docs_complete = sync.complete();
        av.docs_label = sync.label(&doc_log.push);
    }

    if has_state(ctx, anchor)
        && let Ok(snap) = Snapshot::load(ctx, anchor)
    {
        if let Ok(rows) = analyse(ctx, &snap) {
            let workers = worker_rows(ctx, &snap, &rows, now);
            av.watch = Some(actions::watch_of(&snap, &workers));
            for w in &workers {
                if ATTENTION_LABELS.contains(&w.label.as_str()) {
                    av.blockers
                        .push(format!("{}: {} ({})", w.repo, w.label, w.note));
                }
            }
            // Master session row
            let m_alive = panes.contains(&snap.state.master);
            let m_live = snap.live.get(MASTER);
            av.sessions.push(SessionRow {
                who: MASTER.into(),
                agent: snap.state.agent.clone(),
                model: snap.state.master_model.clone().unwrap_or_default(),
                pane: snap.state.master.clone(),
                alive: m_alive,
                label: m_live
                    .map(|l| l.state.clone())
                    .unwrap_or_else(|| if m_alive { "running".into() } else { "closed".into() }),
                detail: m_live.map(|l| l.detail.clone()).unwrap_or_default(),
            });
            for w in &workers {
                let pane = snap.state.workers.get(&w.repo).cloned().unwrap_or_default();
                let alive = panes.contains(&pane);
                av.sessions.push(SessionRow {
                    who: w.repo.clone(),
                    agent: w.agent.clone(),
                    model: w.model.clone(),
                    pane,
                    alive,
                    label: if alive {
                        format!("{}/{} {}", w.done, w.total, w.label)
                    } else {
                        format!("{}/{} closed", w.done, w.total)
                    },
                    detail: w.note.clone(),
                });
            }
            av.running = av.sessions.iter().any(|s| s.alive);
            let done_all = all_done(&snap);
            if done_all && ctx.cfg.retro.enabled && !av.retro_exists {
                av.blockers.push("all briefs done, no retrospective".into());
            }
            av.rows = rows;
            av.workers = workers;
        }

        // Collect repo targets
        let rc = receipts(ctx, anchor);
        for b in briefs.values() {
            if ctx.cfg.is_hosted_library(&b.repo) {
                continue;
            }
            if av.targets.iter().any(|t| t.repo == b.repo) {
                continue;
            }
            let branch = snap
                .state
                .branches
                .get(&b.repo)
                .cloned()
                .unwrap_or_else(|| b.branch.clone());
            let pr = briefs
                .values()
                .filter(|o| o.repo == b.repo)
                .filter_map(|o| rc.get(&o.stem))
                .filter_map(|r| r.pr.clone())
                .next_back();
            let path = snap
                .state
                .worktrees
                .get(&b.repo)
                .map(std::path::PathBuf::from)
                .or_else(|| ctx.find_repo(&b.repo).ok());
            av.targets.push(Target {
                anchor: anchor.into(),
                repo: b.repo.clone(),
                path,
                branch,
                pr,
                alt: Vec::new(),
            });
        }
        av.last_activity = snap
            .live
            .values()
            .map(|l| l.at.as_str())
            .max()
            .map(|iso| format!("{} ago", fmt_age(age(iso, now))))
            .unwrap_or_default();
    } else {
        // No local state yet
        for b in briefs.values() {
            av.rows.push(BriefRow {
                brief: b.clone(),
                exec: b.repo.clone(),
                lib: ctx.cfg.is_hosted_library(&b.repo),
                state: "pending".into(),
                unmet: b.after.clone(),
                busy: false,
                ready: b.after.is_empty(),
            });
            if !ctx.cfg.is_hosted_library(&b.repo) && !av.targets.iter().any(|t| t.repo == b.repo) {
                av.targets.push(Target {
                    anchor: anchor.into(),
                    repo: b.repo.clone(),
                    path: ctx.find_repo(&b.repo).ok(),
                    branch: b.branch.clone(),
                    pr: None,
                    alt: Vec::new(),
                });
            }
        }
    }

    // Derive status label & finished flag
    let closed_verdict = !av.verdict.is_empty()
        && lane
            .closed_verdicts
            .iter()
            .any(|v| v.eq_ignore_ascii_case(&av.verdict));
    let waiting_verdict = !av.verdict.is_empty()
        && lane
            .waiting_verdicts
            .iter()
            .any(|v| v.eq_ignore_ascii_case(&av.verdict));

    if av.retro_exists {
        av.status_label = "finished (retrospective)".into();
        av.finished = !av.running;
    } else if closed_verdict && av.rows.is_empty() {
        av.status_label = format!("closed: {}", av.verdict);
        av.finished = !av.running;
    } else if waiting_verdict && av.rows.is_empty() {
        av.status_label = format!("waiting: {}", av.verdict);
    } else if lane.kind == LaneKind::Staged && av.gate_written && av.rows.is_empty() {
        av.status_label = "awaiting your go".into();
        av.blockers.push("investigation written: awaiting human gate".into());
    } else if av.running {
        let closed = av.sessions.iter().filter(|s| !s.alive).count();
        av.status_label = if closed > 0 {
            format!("running, {closed} closed")
        } else {
            "running".into()
        };
    } else if !av.sessions.is_empty() {
        let done = av.rows.iter().filter(|r| r.state == "done").count();
        if !av.rows.is_empty() && done == av.rows.len() {
            av.status_label = "all briefs done".into();
        } else {
            av.status_label = "paused (sessions closed)".into();
        }
    } else {
        av.status_label = "not started".into();
    }

    av
}

pub fn run(ctx: Ctx) -> Result<()> {
    let mut terminal = ratatui::init();
    let res = run_loop(&mut terminal, ctx);
    ratatui::restore();
    res
}

fn run_loop(terminal: &mut DefaultTerminal, ctx: Ctx) -> Result<()> {
    let mut app = App::new(ctx);
    while !app.should_quit {
        if app.last_refresh.elapsed() >= STATE_EVERY {
            app.refresh();
        }
        terminal.draw(|f| app.draw(f))?;
        if event::poll(Duration::from_millis(200))?
            && let Event::Key(key) = event::read()?
        {
            app.handle_key(key);
        }
    }
    if !app.tui_pane.is_empty() {
        Tmux::new(&app.ctx).park_viewer(&app.tui_pane);
    }
    Ok(())
}
