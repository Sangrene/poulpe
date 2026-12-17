use poulpe::config::schema::*;
use poulpe::engine::{actions, plan, stages, tmux::Tmux};
use poulpe::init::{self, InitFormat, InitOpts, InitPreset};
use poulpe::integrations::forge;
use poulpe::workspace::Ctx;
use poulpe::workspace::brief::{load_briefs, new_branch_demand, parse_brief_text};
use std::path::{Path, PathBuf};
use std::process::Command;

struct TempDir(PathBuf);
impl TempDir {
    fn new(tag: &str) -> Self {
        let p = std::env::temp_dir().join(format!(
            "poulpe-test-{tag}-{}-{}",
            std::process::id(),
            poulpe::workspace::now_ts()
        ));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        TempDir(p)
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn init_generates_yaml_json_skills_and_cross_agent_shims() {
    let dir = TempDir::new("init");
    let lines = init::init(
        &dir.0,
        &InitOpts {
            preset: InitPreset::FullSdlc,
            format: InitFormat::Yaml,
            project: Some("demo".into()),
            force: false,
            no_shims: false,
        },
    )
    .unwrap();
    assert!(lines.iter().any(|l| l.contains("poulpe.yaml")));
    assert!(dir.0.join("poulpe.yaml").is_file());
    assert!(dir.0.join("AGENTS.md").is_file());
    assert!(dir.0.join(".agents/skills/poulpe-orchestrate/SKILL.md").is_file());
    assert!(dir.0.join(".agents/skills/poulpe-investigate/SKILL.md").is_file());
    assert!(dir.0.join(".agents/skills/poulpe-triage/SKILL.md").is_file());
    assert!(dir.0.join(".claude/CLAUDE.md").is_file());
    assert!(dir.0.join(".claude/skills").exists());
    assert!(dir.0.join(".github/copilot-instructions.md").is_file());

    // Validate generated config & run doctor
    let cfg = poulpe::config::load_file(&dir.0.join("poulpe.yaml")).unwrap();
    let ctx = Ctx::new(dir.0.clone(), Some(dir.0.join("poulpe.yaml")), cfg);
    let doc = init::doctor(&ctx);
    assert!(doc.iter().any(|l| l.contains("Project        : demo")));

    // JSON preset too
    let dir2 = TempDir::new("init-json");
    init::init(
        &dir2.0,
        &InitOpts {
            preset: InitPreset::SingleRepo,
            format: InitFormat::Json,
            project: Some("mono".into()),
            force: false,
            no_shims: true,
        },
    )
    .unwrap();
    let cfg2 = poulpe::config::load_file(&dir2.0.join("poulpe.json")).unwrap();
    assert_eq!(cfg2.workspace.topology, Topology::Worktrees);
}

#[test]
fn brief_parsing_branch_templates_guards_and_hosted_library_dag() {
    let git = GitConfig::default();
    let b1 = parse_brief_text(
        Path::new("T-1-api.md"),
        "---\nticket: T-1\nrepo: api-service\nafter: [T-1-shared_lib]\n---\n\n# T-1 — Add webhook endpoint — api-service\n",
        &git,
    );
    assert_eq!(b1.branch, "feature/T-1-add-webhook-endpoint");
    assert_eq!(b1.after, vec!["T-1-shared_lib"]);

    let b2 = parse_brief_text(
        Path::new("B-9-web.md"),
        "---\nticket: B-9\nrepo: web\nkind: bug\n---\n\n# B-9 — Fix login spinner — web\n",
        &git,
    );
    assert_eq!(b2.branch, "fix/B-9-fix-login-spinner");

    assert_eq!(new_branch_demand("Never create a new branch."), None);
    assert!(new_branch_demand("Open a new PR for this tweak.").is_some());

    // Hosted library resolves into the waiting service
    let dir = TempDir::new("dag");
    let mut cfg = Config::default();
    cfg.workspace.hosted_libraries.names = vec!["shared_lib".into()];
    let ctx = Ctx::new(dir.0.clone(), None, cfg);
    let bdir = ctx.artifacts_dir("T-1");
    std::fs::create_dir_all(&bdir).unwrap();
    std::fs::write(bdir.join("contract.md"), "# Contract\n").unwrap();
    std::fs::write(
        bdir.join("T-1-shared_lib.md"),
        "---\nticket: T-1\nrepo: shared_lib\nafter: []\n---\n# T-1 — lib change — shared_lib\n",
    )
    .unwrap();
    std::fs::write(
        bdir.join("T-1-api.md"),
        "---\nticket: T-1\nrepo: api-service\nafter: [T-1-shared_lib]\n---\n# T-1 — api change — api-service\n",
    )
    .unwrap();

    let briefs = load_briefs(&ctx, "T-1").unwrap();
    let exec = plan::resolve_exec(&ctx, &briefs, &Default::default()).unwrap();
    assert_eq!(exec["T-1-shared_lib"], "api-service");
    assert_eq!(exec["T-1-api"], "api-service");
}

#[test]
fn pr_sync_markers_are_configurable_and_roundtrip() {
    let dir = TempDir::new("prsync");
    let mut cfg = Config::default();
    cfg.forge.pr_sync.start_marker = "<!-- custom-start -->".into();
    cfg.forge.pr_sync.end_marker = "<!-- custom-end -->".into();
    let ctx = Ctx::new(dir.0.clone(), None, cfg);
    let b = dir.0.join("T-1-api.md");
    std::fs::write(&b, "# Brief body").unwrap();
    let block = forge::briefs_block(&ctx, &[b]).unwrap();
    let body = forge::replace_block(&ctx, "Human intro", &block);
    assert!(body.contains("Human intro"));
    assert_eq!(forge::block_stems(&ctx, &body), vec!["T-1-api"]);
}

#[test]
fn end_to_end_worktrees_dag_and_stages_with_stub_agent_and_tmux() {
    // Skip gracefully only if tmux isn't available in the environment
    if Command::new("tmux").arg("-V").output().is_err() {
        return;
    }

    let dir = TempDir::new("e2e");
    // Init a real git repo for `Topology::Worktrees`
    let git = |args: &[&str]| {
        let o = Command::new("git")
            .args(args)
            .current_dir(&dir.0)
            .output()
            .unwrap();
        assert!(
            o.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&o.stderr)
        );
    };
    git(&["init", "-b", "main"]);
    git(&["config", "user.email", "test@poulpe.dev"]);
    git(&["config", "user.name", "Poulpe Test"]);
    std::fs::write(dir.0.join("README.md"), "hello\n").unwrap();
    git(&["add", "README.md"]);
    git(&["commit", "-m", "init"]);

    // Write a stub agent binary that simply sleeps so tmux pane stays alive
    let stub = dir.0.join("stub-agent.sh");
    std::fs::write(&stub, "#!/bin/sh\nsleep 30\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    let mut cfg = Config {
        project: format!("e2e-{}", std::process::id()),
        ..Default::default()
    };
    cfg.workspace.topology = Topology::Worktrees;
    cfg.agents.default = "antigravity".into();
    cfg.agents.master_model = Some("gemini-2.5-pro".into());
    cfg.agents.worker_model = Some("gemini-2.5-flash".into());
    cfg.agents
        .models_by_repo
        .insert("backend".into(), "claude-opus-4".into());
    cfg.lanes.get_mut("feature").unwrap().post_stages = vec![
        PostStageConfig {
            id: "notify".into(),
            kind: PostStageKind::Command,
            command: vec!["echo".into(), "notified-{anchor}".into()],
            ..Default::default()
        },
        PostStageConfig {
            id: "retro".into(),
            kind: PostStageKind::Retro,
            ..Default::default()
        },
    ];

    let sock = format!("poulpe-e2e-{}", std::process::id());
    let mut ctx = Ctx::new(dir.0.clone(), None, cfg);
    ctx.tmux_socket = Some(sock.clone());
    ctx.agent_bin_override = Some(stub.to_string_lossy().into_owned());
    ctx.dash_cmd_override = Some("sleep 60".into());

    // Skip cleanly if tmux client-server sockets are blocked in a restricted sandbox
    let probe_ok = Command::new("tmux")
        .args(["-L", &sock, "new-session", "-d", "-s", "probe", "sleep 5"])
        .output()
        .is_ok_and(|o| o.status.success())
        && Command::new("tmux")
            .args(["-L", &sock, "has-session", "-t", "probe"])
            .output()
            .is_ok_and(|o| o.status.success());
    let _ = Command::new("tmux")
        .args(["-L", &sock, "kill-server"])
        .output();
    if !probe_ok {
        return;
    }

    struct KillServer(String);
    impl Drop for KillServer {
        fn drop(&mut self) {
            let _ = Command::new("tmux")
                .args(["-L", &self.0, "kill-server"])
                .output();
        }
    }
    let _cleanup = KillServer(sock);

    // Create anchor briefs
    let bdir = ctx.artifacts_dir("TASK-1");
    std::fs::create_dir_all(&bdir).unwrap();
    std::fs::write(bdir.join("contract.md"), "# Contract\n").unwrap();
    std::fs::write(
        bdir.join("TASK-1-backend.md"),
        "---\nticket: TASK-1\nrepo: backend\nafter: []\n---\n# TASK-1 — Add API — backend\n",
    )
    .unwrap();
    std::fs::write(
        bdir.join("TASK-1-frontend.md"),
        "---\nticket: TASK-1\nrepo: frontend\nafter: [TASK-1-backend]\n---\n# TASK-1 — Add UI — frontend\n",
    )
    .unwrap();

    // 1. Start master
    let started = actions::start(&ctx, "TASK-1", &actions::StartOpts::default()).unwrap();
    assert!(
        started
            .iter()
            .any(|l| l.contains("agent=antigravity, model=gemini-2.5-pro")),
        "{started:?}"
    );

    // 2. Send ready briefs -> only backend is ready, gets per-repo model claude-opus-4 + worktree
    let sent = actions::send(
        &ctx,
        "TASK-1",
        &actions::SendOpts {
            stems: vec![],
            ready: true,
            force: false,
            resend: false,
        },
    )
    .unwrap();
    assert!(
        sent.iter()
            .any(|l| l.contains("spawned worker backend") && l.contains("model=claude-opus-4")),
        "{sent:?}"
    );
    assert!(ctx.worktrees_root().join("TASK-1/backend").is_dir());

    // 3. Report backend done -> frontend becomes ready and gets default worker_model gemini-2.5-flash
    let rep1 = actions::report(&ctx, "TASK-1", "TASK-1-backend", "done", None, Some("ok")).unwrap();
    assert!(rep1.iter().any(|l| l.contains("recorded TASK-1-backend: done")));

    let sent2 = actions::send(
        &ctx,
        "TASK-1",
        &actions::SendOpts {
            stems: vec![],
            ready: true,
            force: false,
            resend: false,
        },
    )
    .unwrap();
    assert!(
        sent2
            .iter()
            .any(|l| l.contains("spawned worker frontend") && l.contains("model=gemini-2.5-flash")),
        "{sent2:?}"
    );

    // 4. Report frontend done -> ALL DONE points to next stage `notify`
    let rep2 =
        actions::report(&ctx, "TASK-1", "TASK-1-frontend", "done", None, Some("ui ok")).unwrap();
    assert!(
        rep2.iter()
            .any(|l| l.contains("ALL DONE") && l.contains("poulpe stage notify TASK-1")),
        "{rep2:?}"
    );

    // 5. Run custom command stage and retro stage
    let st_out = stages::run_stage(&ctx, "notify", "TASK-1", false, false, None).unwrap();
    assert_eq!(st_out, vec!["notified-TASK-1"]);

    let retro_out = stages::run_stage(&ctx, "retro", "TASK-1", false, false, None).unwrap();
    assert!(retro_out.iter().any(|l| l.contains("retrospective.md")));
    assert!(bdir.join("retrospective.md").is_file());

    // 6. Verify tmux session actually has our panes alive
    let tmux = Tmux::new(&ctx);
    assert!(tmux.has_session());
}

#[test]
fn worktrees_dag_report_skip_if_and_stages_headless() {
    let dir = TempDir::new("headless");
    let git = |args: &[&str]| {
        let o = Command::new("git")
            .args(args)
            .current_dir(&dir.0)
            .output()
            .unwrap();
        assert!(o.status.success(), "git {:?} failed", args);
    };
    git(&["init", "-b", "main"]);
    git(&["config", "user.email", "test@poulpe.dev"]);
    git(&["config", "user.name", "Poulpe Test"]);
    std::fs::write(dir.0.join("README.md"), "hello\n").unwrap();
    git(&["add", "README.md"]);
    git(&["commit", "-m", "init"]);

    let mut cfg = Config::default();
    cfg.workspace.topology = Topology::Worktrees;
    cfg.lanes.get_mut("feature").unwrap().post_stages = vec![
        PostStageConfig {
            id: "security".into(),
            kind: PostStageKind::WorkerSession,
            repo: Some("security".into()),
            skip_if: Some(FrontMatterCondition {
                file: "investigation.md".into(),
                front_matter_key: "security".into(),
                equals: "skip".into(),
            }),
            ..Default::default()
        },
        PostStageConfig {
            id: "notify".into(),
            kind: PostStageKind::Command,
            command: vec!["echo".into(), "done-{anchor}".into()],
            ..Default::default()
        },
        PostStageConfig {
            id: "retro".into(),
            kind: PostStageKind::Retro,
            ..Default::default()
        },
    ];
    let ctx = Ctx::new(dir.0.clone(), None, cfg);

    // Create isolated worktrees for two workers in one repo
    let wt1 = ctx.worker_dir("A-1", "backend", None).unwrap();
    let wt2 = ctx.worker_dir("A-1", "frontend", None).unwrap();
    assert!(wt1.is_dir() && wt2.is_dir() && wt1 != wt2);

    // Create briefs + investigation.md with `security: skip`
    let bdir = ctx.artifacts_dir("A-1");
    std::fs::create_dir_all(&bdir).unwrap();
    std::fs::write(bdir.join("contract.md"), "# Contract\n").unwrap();
    std::fs::write(
        bdir.join("investigation.md"),
        "---\nverdict: bug\nsecurity: skip\n---\n# Inv\n",
    )
    .unwrap();
    std::fs::write(
        bdir.join("A-1-backend.md"),
        "---\nticket: A-1\nrepo: backend\nafter: []\n---\n# A-1 — API — backend\n",
    )
    .unwrap();
    std::fs::write(
        bdir.join("A-1-frontend.md"),
        "---\nticket: A-1\nrepo: frontend\nafter: [A-1-backend]\n---\n# A-1 — UI — frontend\n",
    )
    .unwrap();

    // Seed local state & test DAG readiness before/after receipt
    let st = poulpe::workspace::state::State {
        lane: "feature".into(),
        agent: "antigravity".into(),
        ..Default::default()
    };
    poulpe::workspace::state::save_state(&ctx, "A-1", &st).unwrap();

    let snap1 = plan::Snapshot::load(&ctx, "A-1").unwrap();
    let rows1 = plan::analyse(&ctx, &snap1).unwrap();
    assert!(rows1.iter().find(|r| r.brief.stem == "A-1-backend").unwrap().ready);
    assert!(!rows1.iter().find(|r| r.brief.stem == "A-1-frontend").unwrap().ready);

    // Report backend done -> frontend becomes ready
    actions::report(&ctx, "A-1", "A-1-backend", "done", None, Some("api ready")).unwrap();
    let snap2 = plan::Snapshot::load(&ctx, "A-1").unwrap();
    let rows2 = plan::analyse(&ctx, &snap2).unwrap();
    assert!(rows2.iter().find(|r| r.brief.stem == "A-1-frontend").unwrap().ready);

    // Report frontend done -> ALL DONE skips `security` (due to `security: skip`) and points to `notify`!
    let rep = actions::report(&ctx, "A-1", "A-1-frontend", "done", None, Some("ui ready")).unwrap();
    assert!(
        rep.iter()
            .any(|l| l.contains("ALL DONE") && l.contains("poulpe stage notify A-1")),
        "expected skip_if to bypass security and suggest notify: {rep:?}"
    );

    // Running skipped stage without --force fails
    assert!(stages::run_stage(&ctx, "security", "A-1", false, false, None).is_err());

    // Running command stage & retro stage succeed
    assert_eq!(
        stages::run_stage(&ctx, "notify", "A-1", false, false, None).unwrap(),
        vec!["done-A-1"]
    );
    let retro_out = stages::run_stage(&ctx, "retro", "A-1", false, false, None).unwrap();
    assert!(retro_out.iter().any(|l| l.contains("retrospective.md")));
    assert!(bdir.join("retrospective.md").is_file());
}
