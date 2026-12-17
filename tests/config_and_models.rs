use poulpe::config::{self, schema::*};
use std::path::Path;

#[test]
fn all_example_configs_parse_and_validate() {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    for rel in [
        "examples/minimal-single-repo.yaml",
        "examples/minimal-single-repo.json",
        "examples/aplines-sdlc.yaml",
        "examples/full-reference.yaml",
    ] {
        let path = manifest.join(rel);
        let cfg = config::load_file(&path).unwrap_or_else(|e| panic!("failed {rel}: {e}"));
        assert_eq!(cfg.version, 1);
        assert!(!cfg.lanes.is_empty());
    }
}

#[test]
fn aplines_sdlc_parity_config_preserves_all_features() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/aplines-sdlc.yaml");
    let cfg = config::load_file(&path).unwrap();

    assert_eq!(cfg.tmux_session(), "orch");
    assert_eq!(cfg.workspace.state_dir, ".orchestrator");
    assert!(cfg.is_hosted_library("aplines_datamodel"));
    assert!(cfg.is_hosted_library("aplines-datamodel"));
    assert!(!cfg.is_hosted_library("aplines-front"));
    assert_eq!(cfg.git.base_branch, "master");
    assert_eq!(cfg.forge.kind, ForgeType::Github);
    assert_eq!(cfg.forge.pr_sync.start_marker, "<!-- orch-briefs:start -->");
    assert_eq!(cfg.tracker.kind, TrackerType::Jira);
    assert_eq!(cfg.tracker.status_flow.len(), 9);
    assert_eq!(cfg.docs_sync.kind, DocsSyncType::GitLog);
    assert_eq!(cfg.lanes.len(), 3);
    assert_eq!(cfg.lanes["feature"].kind, LaneKind::Dag);
    assert_eq!(cfg.lanes["bug"].kind, LaneKind::Staged);
    assert_eq!(cfg.lanes["triage"].kind, LaneKind::Pool);

    // Permission profile inheritance & variable interpolation
    let (allow, _) = config::resolve_permissions(
        &cfg,
        "bug_browser",
        &[("anchor", "EAPM-999"), ("root", "/sdlc")],
    )
    .unwrap();
    assert!(allow.iter().any(|r| r == "Edit(briefs/EAPM-999/**)"));
    assert!(allow.iter().any(|r| r == "mcp__playwright__browser_navigate"));
    assert!(!allow.iter().any(|r| r.contains("report EAPM-999")));

    let (triage_allow, _) = config::resolve_permissions(
        &cfg,
        "triage_worker",
        &[("anchor", "EAPM-999")],
    )
    .unwrap();
    assert!(
        triage_allow
            .iter()
            .any(|r| r == "Bash(poulpe report EAPM-999 investigation *)")
    );
    assert!(
        !triage_allow
            .iter()
            .any(|r| r.starts_with("mcp__playwright__"))
    );

    // MCP interpolation
    let mcp = config::resolve_mcp(&cfg, "dev_ui", &[("root", "/tmp/sdlc")]).unwrap();
    assert_eq!(
        mcp["playwright"].args[0],
        "/tmp/sdlc/.claude/skills/dev-ui/scripts/dev_ui.py"
    );
}

#[test]
fn model_selection_precedence_master_worker_per_repo_and_stage() {
    let yaml = r#"
version: 1
project: model-test
workspace:
  repos:
    core-api:
      model: claude-opus-4
agents:
  master_model: gemini-2.5-pro
  worker_model: gemini-2.5-flash
  models_by_repo:
    web_front: claude-sonnet-4-6
lanes:
  feature:
    label: Features
    kind: dag
    master_model: claude-opus-4
    worker_model: claude-sonnet-4
    post_stages:
      - id: security
        type: worker_session
        repo: security
        model: o3
  quick:
    label: Quick
    kind: dag
"#;
    let cfg: Config = serde_yaml::from_str(yaml).unwrap();
    config::validate(&cfg).unwrap();

    // Master precedence: CLI > lane.master_model > agents.master_model
    assert_eq!(
        cfg.resolve_master_model("feature", Some("gpt-5")).as_deref(),
        Some("gpt-5")
    );
    assert_eq!(
        cfg.resolve_master_model("feature", None).as_deref(),
        Some("claude-opus-4")
    );
    assert_eq!(
        cfg.resolve_master_model("quick", None).as_deref(),
        Some("gemini-2.5-pro")
    );

    // Worker precedence: workspace.repos.<r>.model > agents.models_by_repo.<r> > CLI > lane > global
    assert_eq!(
        cfg.resolve_worker_model("feature", "core-api", Some("gpt-5"))
            .as_deref(),
        Some("claude-opus-4"),
        "workspace.repos.<repo>.model wins"
    );
    assert_eq!(
        cfg.resolve_worker_model("feature", "web-front", Some("gpt-5"))
            .as_deref(),
        Some("claude-sonnet-4-6"),
        "models_by_repo normalizes - and _"
    );
    assert_eq!(
        cfg.resolve_worker_model("feature", "other-svc", Some("gpt-5"))
            .as_deref(),
        Some("gpt-5"),
        "CLI --worker-model beats lane default"
    );
    assert_eq!(
        cfg.resolve_worker_model("feature", "other-svc", None)
            .as_deref(),
        Some("claude-sonnet-4"),
        "lane.worker_model beats global worker_model"
    );
    assert_eq!(
        cfg.resolve_worker_model("quick", "other-svc", None)
            .as_deref(),
        Some("gemini-2.5-flash"),
        "falls back to agents.worker_model"
    );

    // Stage precedence: stage.model > repo model > worker_model
    let stage = &cfg.lanes["feature"].post_stages[0];
    assert_eq!(
        cfg.resolve_stage_model("feature", stage.model.as_deref(), "security", None)
            .as_deref(),
        Some("o3")
    );
}

#[test]
fn json_schema_export_is_valid_json() {
    let s = config::json_schema().unwrap();
    let v: serde_json::Value = serde_json::from_str(&s).unwrap();
    let props = v["properties"].as_object().unwrap();
    for key in ["version", "project", "workspace", "agents", "lanes", "forge", "tracker", "retro"] {
        assert!(props.contains_key(key), "schema missing {key}");
    }
}

#[test]
fn detects_permission_profile_cycle() {
    let yaml = r#"
version: 1
project: cycle
permissions:
  profiles:
    a:
      extends: [b]
    b:
      extends: [a]
lanes:
  main:
    label: Main
    kind: dag
"#;
    let cfg: Config = serde_yaml::from_str(yaml).unwrap();
    let err = config::validate(&cfg).unwrap_err().to_string();
    assert!(err.contains("cycle"), "unexpected error: {err}");
}
