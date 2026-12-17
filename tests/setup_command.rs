use poulpe::config::schema::{AgentDriverConfig, Config};
use poulpe::init::InitFormat;
use poulpe::setup::{
    SetupOpts, build_foreground_command, build_setup_prompt, inspect_workspace,
    resolve_output_and_format, run_setup,
};
use poulpe::workspace::Ctx;
use std::path::{Path, PathBuf};
use std::process::Command;

struct TempDir(PathBuf);
impl TempDir {
    fn new(tag: &str) -> Self {
        let p = std::env::temp_dir().join(format!(
            "poulpe-setup-test-{tag}-{}-{}",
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
fn output_and_format_resolution() {
    let cwd = Path::new("/tmp/ws");
    assert_eq!(
        resolve_output_and_format(
            cwd,
            &SetupOpts {
                agent: None,
                model: None,
                format: None,
                output: None,
                dry_run: true,
            }
        ),
        (PathBuf::from("/tmp/ws/poulpe.yaml"), "yaml")
    );
    assert_eq!(
        resolve_output_and_format(
            cwd,
            &SetupOpts {
                agent: None,
                model: None,
                format: Some(InitFormat::Json),
                output: None,
                dry_run: true,
            }
        ),
        (PathBuf::from("/tmp/ws/poulpe.json"), "json")
    );
    assert_eq!(
        resolve_output_and_format(
            cwd,
            &SetupOpts {
                agent: None,
                model: None,
                format: None,
                output: Some(PathBuf::from("custom.json")),
                dry_run: true,
            }
        ),
        (PathBuf::from("/tmp/ws/custom.json"), "json")
    );
}

#[test]
fn foreground_command_builds_correctly_for_each_agent() {
    let mut cfg = Config::default();
    cfg.agents.drivers.insert(
        "mycli".into(),
        AgentDriverConfig {
            binary: Some("my-cli".into()),
            model_flag: Some("-m {model}".into()),
            extra_args: vec!["--chat".into()],
            ..Default::default()
        },
    );
    let ctx = Ctx::new(PathBuf::from("/tmp"), None, cfg);

    let (bin, args) = build_foreground_command(&ctx, "claude", Some("claude-opus-4"), "hi").unwrap();
    assert_eq!(bin, "claude");
    assert_eq!(args, vec!["--model", "claude-opus-4", "hi"]);

    let (bin, args) = build_foreground_command(&ctx, "agy", Some("gemini-2.5-pro"), "hi").unwrap();
    assert_eq!(bin, "agy");
    assert_eq!(args, vec!["--model", "gemini-2.5-pro", "-i", "hi"]);

    let (bin, args) = build_foreground_command(&ctx, "codex", Some("gpt-5"), "hi").unwrap();
    assert_eq!(bin, "codex");
    assert_eq!(args, vec!["--model", "gpt-5", "hi"]);

    let (bin, args) = build_foreground_command(&ctx, "copilot", None, "hi").unwrap();
    assert_eq!(bin, "copilot");
    assert_eq!(args, vec!["-i", "hi"]);

    let (bin, args) = build_foreground_command(&ctx, "mycli", Some("m1"), "hi").unwrap();
    assert_eq!(bin, "my-cli");
    assert_eq!(args, vec!["-m", "m1", "--chat", "hi"]);
}

#[test]
fn inspect_workspace_and_dry_run_prompt_embed_facts_and_reference() {
    let parent = TempDir::new("probe");
    let main_repo = parent.0.join("orchestrator");
    let sibling = parent.0.join("payments-service");
    std::fs::create_dir_all(&main_repo).unwrap();
    std::fs::create_dir_all(sibling.join(".git")).unwrap();
    std::fs::create_dir_all(main_repo.join(".agents")).unwrap();

    Command::new("git")
        .args(["init", "-b", "main"])
        .current_dir(&main_repo)
        .output()
        .unwrap();

    let ctx = Ctx::new(main_repo.clone(), None, Config::default());
    let probe = inspect_workspace(&main_repo, &ctx);
    assert_eq!(probe.project_guess, "orchestrator");
    assert!(probe.is_git_repo);
    assert_eq!(probe.sibling_git_repos, vec!["payments-service"]);
    assert!(probe.existing_dirs.contains(&".agents".to_string()));

    let out = main_repo.join("poulpe.yaml");
    let prompt = build_setup_prompt(&probe, &out, "yaml", "poulpe");
    assert!(prompt.contains("payments-service"));
    assert!(prompt.contains("config validate"));
    assert!(prompt.contains("Poulpe Configuration Reference"));
    assert!(prompt.contains("models_by_repo"));

    let dry = run_setup(
        &main_repo,
        &SetupOpts {
            agent: Some("antigravity".into()),
            model: Some("gemini-2.5-pro".into()),
            format: Some(InitFormat::Yaml),
            output: None,
            dry_run: true,
        },
    )
    .unwrap();
    assert!(dry.iter().any(|l| l.contains("Setup agent : antigravity")));
    assert!(dry.iter().any(|l| l.contains("Model       : gemini-2.5-pro")));
}

#[test]
fn setup_with_stub_agent_validates_written_config() {
    let dir = TempDir::new("stub");
    let out_file = dir.0.join("poulpe.yaml");
    let stub = dir.0.join("fake-agent.sh");
    // Stub simulates an agent writing a valid poulpe.yaml
    std::fs::write(
        &stub,
        format!(
            "#!/bin/sh\ncat <<'EOF' > {}\nversion: 1\nproject: ai-created\nworkspace:\n  topology: worktrees\nlanes:\n  feature:\n    label: Tasks\n    kind: dag\nEOF\n",
            out_file.display()
        ),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    // SAFETY: single test process setting POULPE_AGENT_BIN for stub execution
    unsafe { std::env::set_var("POULPE_AGENT_BIN", &stub) };
    let res = run_setup(
        &dir.0,
        &SetupOpts {
            agent: Some("antigravity".into()),
            model: None,
            format: Some(InitFormat::Yaml),
            output: Some(out_file.clone()),
            dry_run: false,
        },
    );
    unsafe { std::env::remove_var("POULPE_AGENT_BIN") };

    let lines = res.unwrap();
    assert!(
        lines.iter().any(|l| l.contains("is valid!")),
        "unexpected setup result: {lines:?}"
    );
    let cfg = poulpe::config::load_file(&out_file).unwrap();
    assert_eq!(cfg.project, "ai-created");
}
