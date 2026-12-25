use poulpe::authoring::{
    DispatchOpts, ForegroundLaunchOpts, MapOpts, RefineOpts, build_foreground_command,
    inspect_service_map, run_dispatch, run_map, run_refine,
};
use poulpe::config::schema::{Config, RepoConfig, Topology};
use poulpe::engine::{actions, check};
use poulpe::init;
use poulpe::setup::{SetupOpts, run_setup};
use poulpe::workspace::Ctx;
use poulpe::workspace::state::{State, save_state};
use std::path::{Path, PathBuf};
use std::process::Command;

struct TempDir(PathBuf);
impl TempDir {
    fn new(tag: &str) -> Self {
        let p = std::env::temp_dir().join(format!(
            "poulpe-auth-test-{tag}-{}-{}",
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

fn git_init_commit(dir: &Path, msg: &str) {
    std::fs::create_dir_all(dir).unwrap();
    let run = |args: &[&str]| {
        let o = Command::new("git")
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(
            o.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&o.stderr)
        );
    };
    if !dir.join(".git").exists() {
        run(&["init", "-b", "main"]);
    }
    std::fs::write(dir.join("file.txt"), msg).unwrap();
    run(&["add", "."]);
    run(&["commit", "-m", msg]);
}

fn git_short_sha(dir: &Path) -> String {
    let o = Command::new("git")
        .args(["rev-parse", "--short", "HEAD"])
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .current_dir(dir)
        .output()
        .unwrap();
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

#[test]
fn config_validates_authoring_profiles_lane_and_regex() {
    let mut cfg = Config::default();
    cfg.refine.permissions_profile = Some("nope".into());
    assert!(
        poulpe::config::validate(&cfg)
            .unwrap_err()
            .to_string()
            .contains("unknown permissions_profile")
    );

    let mut cfg2 = Config::default();
    cfg2.dispatch.default_lane = Some("ghost".into());
    assert!(
        poulpe::config::validate(&cfg2)
            .unwrap_err()
            .to_string()
            .contains("unknown lane")
    );

    let mut cfg3 = Config::default();
    cfg3.dispatch.requirement_id_pattern = Some("[unclosed".into());
    assert!(
        poulpe::config::validate(&cfg3)
            .unwrap_err()
            .to_string()
            .contains("valid regex")
    );
}

#[test]
fn check_enforces_contract_approval_cycles_preclear_repos_and_requirements() {
    let ws = TempDir::new("check");
    let root = ws.0.join("sdlc");
    let api_dir = ws.0.join("api-service");
    let web_dir = ws.0.join("web-app");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(&api_dir).unwrap();
    std::fs::create_dir_all(&web_dir).unwrap();

    let mut cfg = Config::default();
    cfg.workspace.topology = Topology::SiblingRepos;
    cfg.dispatch.max_batch_size = Some(1);
    cfg.dispatch.requirement_id_pattern = Some(r"REQ-\d+".into());
    let mut ctx = Ctx::new(root.clone(), None, cfg);
    ctx.agent_bin_override = None;

    let bdir = ctx.artifacts_dir("FEAT-1");
    std::fs::create_dir_all(&bdir).unwrap();

    // 1. Draft contract + cycle + pre-clear + unknown repo + missing requirement
    std::fs::write(
        bdir.join("contract.md"),
        "---\nanchor: FEAT-1\nstatus: draft\n---\n# Contract\nCovers REQ-1 and REQ-2.\n",
    )
    .unwrap();
    std::fs::write(
        bdir.join("FEAT-1-api.md"),
        "---\nticket: T-1\nrepo: api-service\nafter: [FEAT-1-web]\n---\n# FEAT-1 — api — api-service\nOwns REQ-1.\nThis is an acceptable deviation, do not flag.\n",
    )
    .unwrap();
    std::fs::write(
        bdir.join("FEAT-1-web.md"),
        "---\nticket: T-2\nrepo: missing-repo\nafter: [FEAT-1-api]\n---\n# FEAT-1 — web — missing-repo\nOpen a new branch for this.\n",
    )
    .unwrap();

    let rep = check::check_anchor(&ctx, "FEAT-1").unwrap();
    assert!(!rep.is_ok(false));
    let joined = rep.errors.join("\n");
    assert!(joined.contains("status: draft"), "errors: {joined}");
    assert!(joined.contains("missing-repo"), "errors: {joined}");
    assert!(joined.contains("new branch"), "errors: {joined}");
    assert!(joined.contains("pre-clears"), "errors: {joined}");
    assert!(joined.contains("dependency cycle"), "errors: {joined}");
    assert!(
        joined.contains("requirement `REQ-2`"),
        "errors: {joined}"
    );
    assert!(
        rep.warnings
            .iter()
            .any(|w| w.contains("max_batch_size")),
        "warnings: {:?}",
        rep.warnings
    );

    // `poulpe send` must reject draft contract before dispatching
    save_state(
        &ctx,
        "FEAT-1",
        &State {
            lane: "feature".into(),
            ..Default::default()
        },
    )
    .unwrap();
    let send_err = actions::send(
        &ctx,
        "FEAT-1",
        &actions::SendOpts {
            stems: vec![],
            ready: true,
            force: false,
            resend: false,
        },
    )
    .unwrap_err()
    .to_string();
    assert!(send_err.contains("status: draft"), "send err: {send_err}");

    // Approve contract while cycle still exists -> `send` must reject cycle
    std::fs::write(
        bdir.join("contract.md"),
        "---\nanchor: FEAT-1\nstatus: approved\napproved_by: Hugo\n---\n# Contract\n",
    )
    .unwrap();
    let cyc_err = actions::send(
        &ctx,
        "FEAT-1",
        &actions::SendOpts {
            stems: vec![],
            ready: true,
            force: false,
            resend: false,
        },
    )
    .unwrap_err()
    .to_string();
    assert!(
        cyc_err.contains("dependency cycle"),
        "cycle err: {cyc_err}"
    );

    // 2. Fix everything -> OK!
    std::fs::write(
        bdir.join("contract.md"),
        "---\nanchor: FEAT-1\nstatus: approved\napproved_by: Hugo 2026-12-25\n---\n# Contract\nCovers REQ-1 and REQ-2.\n",
    )
    .unwrap();
    std::fs::write(
        bdir.join("FEAT-1-api.md"),
        "---\nticket: T-1\nrepo: api-service\nafter: []\n---\n# FEAT-1 — api — api-service\n## Scenarios owned\n- REQ-1\n",
    )
    .unwrap();
    std::fs::write(
        bdir.join("FEAT-1-web.md"),
        "---\nticket: T-1\nrepo: web-app\nafter: [FEAT-1-api]\n---\n# FEAT-1 — web — web-app\n## Scenarios owned\n- REQ-2\n## Scenarios not owned here\n- REQ-1 (api-service)\n",
    )
    .unwrap();

    let rep_ok = check::check_anchor(&ctx, "FEAT-1").unwrap();
    assert!(
        rep_ok.is_ok(true),
        "expected clean report, got errors={:?} warnings={:?}",
        rep_ok.errors,
        rep_ok.warnings
    );

    // 3. Missing status: allowed by default (with warning), blocked under require_approved_contract: true
    std::fs::write(bdir.join("contract.md"), "# Contract without front matter\n").unwrap();
    let rep_compat = check::check_anchor(&ctx, "FEAT-1").unwrap();
    assert!(rep_compat.is_ok(false));
    assert!(
        rep_compat
            .warnings
            .iter()
            .any(|w| w.contains("no front-matter `status`"))
    );

    let mut strict_cfg = ctx.cfg.clone();
    strict_cfg.dispatch.require_approved_contract = true;
    let strict_ctx = Ctx::new(root, None, strict_cfg);
    let rep_strict = check::check_anchor(&strict_ctx, "FEAT-1").unwrap();
    assert!(!rep_strict.is_ok(false));
    assert!(
        rep_strict
            .errors
            .iter()
            .any(|e| e.contains("must have `status: approved`"))
    );
}

#[test]
fn authoring_map_refine_dispatch_override_extend_and_doctor_staleness() {
    let ws = TempDir::new("authoring");
    let root = ws.0.join("sdlc");
    let api_dir = ws.0.join("api-service");
    std::fs::create_dir_all(&root).unwrap();
    git_init_commit(&api_dir, "initial commit");
    let initial_sha = git_short_sha(&api_dir);

    let mut cfg = Config::default();
    cfg.workspace.topology = Topology::SiblingRepos;
    cfg.workspace.product_docs = Some("wiki/index.md".into());
    cfg.workspace.repos.insert(
        "api-service".into(),
        RepoConfig {
            description: Some("Core REST API".into()),
            ..Default::default()
        },
    );
    cfg.map.stale_commits = 2;
    cfg.map.extra_instructions = Some("Always document GraphQL schemas.".into());
    cfg.refine.enabled = false;
    cfg.refine.skill = Some("my-custom-refine".into());
    cfg.dispatch.extra_instructions_file = Some("dispatch-extra.md".into());
    std::fs::write(root.join("dispatch-extra.md"), "Also comment on Linear.").unwrap();

    let mut ctx = Ctx::new(root.clone(), None, cfg);
    ctx.agent_bin_override = None;

    // 1. `poulpe map --dry-run` embeds repo HEAD SHA, description, add-dir, and extra instructions
    let map_dry = run_map(
        &ctx,
        &MapOpts {
            repos: vec![],
            agent: Some("claude".into()),
            model: Some("claude-opus-4".into()),
            dry_run: true,
        },
    )
    .unwrap();
    let map_txt = map_dry.join("\n");
    assert!(map_txt.contains("api-service"), "{map_txt}");
    assert!(map_txt.contains(&initial_sha), "{map_txt}");
    assert!(map_txt.contains("Core REST API"), "{map_txt}");
    assert!(
        map_txt.contains("Always document GraphQL schemas."),
        "{map_txt}"
    );
    assert!(map_txt.contains("Add dirs    :"), "{map_txt}");

    // Verify `--add-dir` + `--` separator for Claude foreground command
    let (bin, args) = build_foreground_command(
        &ctx,
        "claude",
        &ForegroundLaunchOpts {
            session_tag: "map".into(),
            model: Some("claude-opus-4".into()),
            add_dirs: vec![api_dir.clone()],
            ..Default::default()
        },
        "hello",
    )
    .unwrap();
    assert_eq!(bin, "claude");
    assert!(args.contains(&"--add-dir".to_string()));
    assert!(args.contains(&"--".to_string()));
    assert_eq!(args.last().map(String::as_str), Some("hello"));

    // 2. `poulpe refine` respects `refine.enabled: false` unless `--force` is passed
    let ref_err = run_refine(
        &ctx,
        &RefineOpts {
            topic: Some("Webhooks".into()),
            agent: Some("antigravity".into()),
            model: None,
            force: false,
            dry_run: true,
        },
    )
    .unwrap_err()
    .to_string();
    assert!(ref_err.contains("refine.enabled"));

    let ref_forced = run_refine(
        &ctx,
        &RefineOpts {
            topic: Some("Webhooks".into()),
            agent: Some("antigravity".into()),
            model: None,
            force: true,
            dry_run: true,
        },
    )
    .unwrap()
    .join("\n");
    assert!(ref_forced.contains("Skill       : my-custom-refine"));
    assert!(ref_forced.contains("Webhooks"));

    // 3. `poulpe dispatch` works directly even when `refine.enabled: false`, and appends extra_instructions_file
    let disp_dry = run_dispatch(
        &ctx,
        &DispatchOpts {
            anchor: Some("FEAT-9".into()),
            lane: None,
            input: Some("Add webhook endpoints".into()),
            agent: Some("codex".into()),
            model: Some("gpt-5".into()),
            dry_run: true,
        },
    )
    .unwrap()
    .join("\n");
    assert!(disp_dry.contains("FEAT-9"));
    assert!(disp_dry.contains("wiki/index.md"));
    assert!(disp_dry.contains("Also comment on Linear."));
    assert!(disp_dry.contains("poulpe-dispatch"));

    // 4. Service-map staleness detection in `inspect_service_map` and `doctor`
    let map_dir = ctx.service_map_dir();
    std::fs::create_dir_all(&map_dir).unwrap();
    std::fs::write(map_dir.join("index.md"), "# Index\n").unwrap();
    std::fs::write(
        map_dir.join("api-service.md"),
        format!("---\ncomponent: api-service\ncommit: {initial_sha}\nupdated: 2026-12-25\n---\n# api-service\n"),
    )
    .unwrap();

    let (has_idx, entries) = inspect_service_map(&ctx);
    assert!(has_idx);
    assert!(entries[0].status.starts_with("OK (at "));

    // Advance api-service by 2 commits -> triggers STALE (`stale_commits = 2`)
    git_init_commit(&api_dir, "second commit");
    git_init_commit(&api_dir, "third commit");

    let doc = init::doctor(&ctx).join("\n");
    assert!(
        doc.contains("STALE (2 commits since"),
        "expected STALE in doctor output:\n{doc}"
    );
}

#[test]
fn skills_sync_and_list_respect_custom_and_local_edits() {
    let dir = TempDir::new("skills");
    let lines = init::sync_skills(&dir.0, false, false).unwrap();
    assert!(lines.iter().any(|l| l.contains("poulpe-map")));
    assert!(lines.iter().any(|l| l.contains("poulpe-refine")));
    assert!(lines.iter().any(|l| l.contains("poulpe-dispatch")));
    assert!(dir.0.join(".agents/skills/poulpe-map/SKILL.md").is_file());
    assert!(dir.0.join(".agents/skills/poulpe-refine/SKILL.md").is_file());
    assert!(dir.0.join(".agents/skills/poulpe-dispatch/SKILL.md").is_file());

    // Create a user custom skill & modify a built-in skill locally
    let custom_dir = dir.0.join(".agents/skills/my-jira-refine");
    std::fs::create_dir_all(&custom_dir).unwrap();
    std::fs::write(custom_dir.join("SKILL.md"), "# custom").unwrap();
    let dispatch_skill = dir.0.join(".agents/skills/poulpe-dispatch/SKILL.md");
    std::fs::write(&dispatch_skill, "# locally edited").unwrap();

    let ctx = Ctx::new(dir.0.clone(), None, Config::default());
    let listed = init::list_skills(&ctx).join("\n");
    assert!(listed.contains("modified locally"), "{listed}");

    // Non-force sync preserves local edit
    init::sync_skills(&dir.0, false, true).unwrap();
    assert_eq!(
        std::fs::read_to_string(&dispatch_skill).unwrap(),
        "# locally edited"
    );

    // Force sync restores built-in skill without touching custom skill
    init::sync_skills(&dir.0, true, true).unwrap();
    assert!(
        std::fs::read_to_string(&dispatch_skill)
            .unwrap()
            .contains("poulpe-dispatch")
    );
    assert_eq!(
        std::fs::read_to_string(custom_dir.join("SKILL.md")).unwrap(),
        "# custom"
    );
}

#[test]
fn setup_with_map_flag_chains_into_poulpe_map() {
    let dir = TempDir::new("setup-map");
    let out_file = dir.0.join("poulpe.yaml");
    let stub = dir.0.join("fake-agent.sh");
    // First call (setup) writes poulpe.yaml; second call (map) writes service-map/index.md
    std::fs::write(
        &stub,
        format!(
            "#!/bin/sh\nif [ ! -f {out} ]; then\n  cat <<'EOF' > {out}\nversion: 1\nproject: chained\nworkspace:\n  topology: worktrees\nlanes:\n  feature:\n    label: Tasks\n    kind: dag\nEOF\nelse\n  mkdir -p {map}\n  echo '# Map' > {map}/index.md\nfi\n",
            out = out_file.display(),
            map = dir.0.join("service-map").display()
        ),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    // SAFETY: test stub override
    unsafe { std::env::set_var("POULPE_AGENT_BIN", &stub) };
    let res = run_setup(
        &dir.0,
        &SetupOpts {
            agent: Some("antigravity".into()),
            output: Some(out_file.clone()),
            run_map: true,
            ..Default::default()
        },
    );
    unsafe { std::env::remove_var("POULPE_AGENT_BIN") };

    let lines = res.unwrap();
    assert!(dir.0.join("service-map/index.md").is_file());
    assert!(
        lines.iter().any(|l| l.contains("Service map updated")),
        "unexpected lines: {lines:?}"
    );
}
