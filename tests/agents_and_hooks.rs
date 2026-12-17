use indexmap::IndexMap;
use poulpe::agents::{
    LaunchSpec, driver_for, heuristic_pane_state, normalize_agent_id,
};
use poulpe::config::schema::{AgentDriverConfig, Config, McpServerConfig};
use poulpe::workspace::Ctx;
use std::path::PathBuf;

fn temp_ctx(cfg: Config) -> (Ctx, PathBuf) {
    let dir = std::env::temp_dir().join(format!(
        "poulpe-agent-test-{}-{}",
        std::process::id(),
        poulpe::workspace::now_ts()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let ctx = Ctx::new(dir.clone(), None, cfg);
    (ctx, dir)
}

fn sample_spec(dir: &std::path::Path, is_master: bool) -> LaunchSpec {
    let seed = dir.join("seed.md");
    std::fs::write(&seed, "hello world").unwrap();
    let mut mcp = IndexMap::new();
    mcp.insert(
        "pw".into(),
        McpServerConfig {
            command: "python3".into(),
            args: vec!["server.py".into()],
            env: IndexMap::new(),
        },
    );
    LaunchSpec {
        anchor: "T-1".into(),
        who: if is_master { "master".into() } else { "api".into() },
        is_master,
        cwd: dir.to_path_buf(),
        model: Some("my-model-v1".into()),
        add_dirs: if is_master {
            vec![]
        } else {
            vec![dir.join("briefs")]
        },
        allow_permissions: vec!["Edit(briefs/T-1/**)".into()],
        deny_permissions: vec![],
        mcp_servers: if is_master { mcp } else { IndexMap::new() },
        seed_file: seed,
        seed_prompt: "Invoke skill".into(),
        status_line_cmd: is_master.then(|| "poulpe line T-1".into()),
    }
}

#[test]
fn agent_id_normalization_handles_aliases() {
    assert_eq!(normalize_agent_id("agy"), "antigravity");
    assert_eq!(normalize_agent_id("Antigravity"), "antigravity");
    assert_eq!(normalize_agent_id("claude-code"), "claude");
    assert_eq!(normalize_agent_id("openai-codex"), "codex");
    assert_eq!(normalize_agent_id("gh-copilot"), "copilot");
}

#[test]
fn all_four_builtin_drivers_and_custom_driver_build_model_and_resume_commands() {
    let mut cfg = Config::default();
    cfg.agents.drivers.insert(
        "aider".into(),
        AgentDriverConfig {
            binary: Some("aider-cli".into()),
            model_flag: Some("--llm {model}".into()),
            launch_template: Some("{bin} {model_flag} --msg-file {seed_file}".into()),
            resume_template: Some("{bin} {model_flag} --restore {session_id}".into()),
            ..Default::default()
        },
    );
    let (ctx, dir) = temp_ctx(cfg);
    let master_spec = sample_spec(&dir, true);
    let worker_spec = sample_spec(&dir, false);

    // Claude
    let claude = driver_for(&ctx, "claude").unwrap();
    let launch = claude.build_launch_cmd(&ctx, &master_spec).unwrap();
    assert!(launch.contains("--model my-model-v1"), "{launch}");
    assert!(launch.contains("--mcp-config"), "{launch}");
    assert!(launch.contains("--settings"), "{launch}");
    let resume = claude
        .build_resume_cmd(&ctx, &master_spec, Some("sess-42"))
        .unwrap();
    assert!(resume.contains("--resume sess-42"), "{resume}");

    // Antigravity (agy)
    let agy = driver_for(&ctx, "agy").unwrap();
    let launch = agy.build_launch_cmd(&ctx, &worker_spec).unwrap();
    assert!(launch.starts_with("agy "), "{launch}");
    assert!(launch.contains("--model my-model-v1"), "{launch}");
    assert!(launch.contains("--settings"), "{launch}");
    assert!(launch.contains("--add-dir"), "{launch}");
    assert!(launch.contains("-i "), "{launch}");
    let resume = agy
        .build_resume_cmd(&ctx, &worker_spec, Some("conv-99"))
        .unwrap();
    assert!(resume.contains("--resume conv-99"), "{resume}");

    // Codex
    let codex = driver_for(&ctx, "codex").unwrap();
    let launch = codex.build_launch_cmd(&ctx, &worker_spec).unwrap();
    assert!(launch.starts_with("codex "), "{launch}");
    assert!(launch.contains("--model my-model-v1"), "{launch}");
    assert!(launch.contains("notify="), "{launch}");
    let resume = codex
        .build_resume_cmd(&ctx, &worker_spec, Some("thr-7"))
        .unwrap();
    assert!(resume.contains("codex resume thr-7"), "{resume}");

    // Copilot
    let copilot = driver_for(&ctx, "copilot").unwrap();
    let launch = copilot.build_launch_cmd(&ctx, &worker_spec).unwrap();
    assert!(launch.starts_with("copilot "), "{launch}");
    assert!(launch.contains("--model my-model-v1"), "{launch}");
    assert!(launch.contains("--add-dir"), "{launch}");
    let resume = copilot.build_resume_cmd(&ctx, &worker_spec, None).unwrap();
    assert!(resume.contains("--continue"), "{resume}");

    // Custom driver
    let custom = driver_for(&ctx, "aider").unwrap();
    let launch = custom.build_launch_cmd(&ctx, &worker_spec).unwrap();
    assert!(launch.contains("aider-cli --llm my-model-v1 --msg-file"), "{launch}");
    let resume = custom
        .build_resume_cmd(&ctx, &worker_spec, Some("r1"))
        .unwrap();
    assert!(resume.contains("--restore r1"), "{resume}");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn hooks_normalize_claude_and_antigravity_payloads() {
    let (ctx, dir) = temp_ctx(Config::default());
    let claude = driver_for(&ctx, "claude").unwrap();
    let agy = driver_for(&ctx, "antigravity").unwrap();

    let l1 = claude.parse_hook(
        "Notification",
        r#"{"session_id":"c-1","notification_type":"permission_prompt","message":"Allow bash?"}"#,
    );
    assert_eq!(l1.state, "needs_input");
    assert_eq!(l1.session.as_deref(), Some("c-1"));
    assert_eq!(l1.detail, "Allow bash?");

    let l2 = agy.parse_hook("PreInvocation", r#"{"conversationId":"agy-uuid-123"}"#);
    assert_eq!(l2.state, "working");
    assert_eq!(l2.session.as_deref(), Some("agy-uuid-123"));

    let l3 = agy.parse_hook("Stop", r#"{"conversationId":"agy-uuid-123"}"#);
    assert_eq!(l3.state, "idle");

    let h = heuristic_pane_state("Running tests...\nDo you want to proceed? [y/n]", &[]);
    assert_eq!(h.map(|(s, _)| s), Some("needs_input"));

    let _ = std::fs::remove_dir_all(&dir);
}
