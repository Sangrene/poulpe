//! Poulpe — standalone, YAML/JSON-configurable multi-agent AI workflow orchestrator.

use poulpe::{authoring, config, engine, init, integrations, setup, tui, upgrade, workspace};

use anyhow::Result;
use clap::{Parser, Subcommand, ValueEnum};
use std::io::Read;
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "poulpe",
    version,
    about = "Configurable multi-agent AI workflow orchestrator in tmux with a Ratatui dashboard"
)]
struct Cli {
    /// Path to poulpe.yaml / poulpe.json (overrides automatic discovery).
    #[arg(long, global = true)]
    config: Option<PathBuf>,

    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Clone, Copy, ValueEnum)]
enum ReportStatus {
    Done,
    Blocked,
}

#[derive(Clone, Copy, ValueEnum)]
enum PresetArg {
    SingleRepo,
    MultiRepo,
    FullSdlc,
}

#[derive(Clone, Copy, ValueEnum)]
enum FormatArg {
    Yaml,
    Json,
}

#[derive(Subcommand)]
enum Cmd {
    /// Open the Ratatui TUI dashboard (default when no subcommand is given).
    Tui,
    /// Initialize a workspace with poulpe.yaml/json, portable .agents/skills/, and cross-agent shims.
    Init {
        #[arg(long, value_enum, default_value = "multi-repo")]
        preset: PresetArg,
        #[arg(long, value_enum, default_value = "yaml")]
        format: FormatArg,
        #[arg(long)]
        project: Option<String>,
        #[arg(long)]
        force: bool,
        /// Skip creating .claude/ and .github/ shims.
        #[arg(long)]
        no_shims: bool,
    },
    /// Interactive AI-guided setup: launches an agent to interview you and build poulpe.yaml/json.
    Setup {
        /// Coding agent to run (`auto`, `claude`, `antigravity`/`agy`, `codex`, `copilot`, or custom).
        #[arg(long)]
        agent: Option<String>,
        /// Optional LLM model override for the setup agent.
        #[arg(long)]
        model: Option<String>,
        /// Output format (`yaml` or `json`; inferred from `--output` extension when omitted).
        #[arg(long, value_enum)]
        format: Option<FormatArg>,
        /// Target config file path (default: `./poulpe.yaml` or `./poulpe.json`).
        #[arg(long, short = 'o')]
        output: Option<PathBuf>,
        /// Inspect workspace and print the setup plan & prompt without launching the agent.
        #[arg(long)]
        dry_run: bool,
        /// Automatically run `poulpe map` after writing a valid config.
        #[arg(long, conflicts_with = "no_map")]
        map: bool,
        /// Skip offering to run `poulpe map` after setup finishes.
        #[arg(long)]
        no_map: bool,
    },
    /// Map/refresh workspace repositories or modules into `<service_map_dir>/` (read-only agent session).
    Map {
        /// Optional specific component/repo names to map or refresh (defaults to all discovered repos).
        repos: Vec<String>,
        /// Override coding agent (`auto`, `claude`, `antigravity`/`agy`, `codex`, `copilot`, or custom).
        #[arg(long)]
        agent: Option<String>,
        /// Override LLM model for the mapping session.
        #[arg(long)]
        model: Option<String>,
        /// Print resolved command and prompt without launching the agent.
        #[arg(long)]
        dry_run: bool,
    },
    /// Optional feature discussion & refinement session (idea -> stories/specs under `<stories_dir>/`).
    Refine {
        /// Optional initial feature idea, topic, or ticket reference.
        topic: Vec<String>,
        /// Override coding agent.
        #[arg(long)]
        agent: Option<String>,
        /// Override LLM model for the refine session.
        #[arg(long)]
        model: Option<String>,
        /// Run even when `refine.enabled: false` in config.
        #[arg(long)]
        force: bool,
        /// Print resolved command and prompt without launching the agent.
        #[arg(long)]
        dry_run: bool,
    },
    /// Draft a human-approved `contract.md` and per-component briefs under `<artifacts_dir>/<ANCHOR>/`.
    Dispatch {
        /// Optional feature description, story path, or tracker key(s).
        input: Vec<String>,
        /// Explicit anchor ID (e.g. `FEAT-42`); if omitted, agreed during the session.
        #[arg(long)]
        anchor: Option<String>,
        /// Target lane ID (defaults to `dispatch.default_lane` or config default lane).
        #[arg(long)]
        lane: Option<String>,
        /// Override coding agent.
        #[arg(long)]
        agent: Option<String>,
        /// Override LLM model for the dispatch session.
        #[arg(long)]
        model: Option<String>,
        /// Print resolved command and prompt without launching the agent.
        #[arg(long)]
        dry_run: bool,
    },
    /// Mechanically verify an anchor's contract, briefs, repos, DAG acyclicity, and invariants.
    Check {
        anchor: String,
        /// Treat warnings as errors (exit non-zero on any warning).
        #[arg(long)]
        strict: bool,
    },
    /// List or sync Poulpe's built-in `.agents/skills/poulpe-*` skills without touching custom skills.
    Skills {
        #[command(subcommand)]
        sub: SkillsCmd,
    },
    /// Diagnose config, tmux, detected coding agents, model configuration, and integrations.
    Doctor,
    /// Upgrade the currently installed poulpe binary to the latest GitHub Release.
    Upgrade {
        /// Specific release version or tag to install (e.g. `0.1.0` or `v0.1.0`; defaults to `latest`).
        #[arg(long, value_name = "TAG")]
        version: Option<String>,
        /// GitHub repository (`owner/repo`; defaults to `POULPE_REPO` or `Sangrene/poulpe`).
        #[arg(long, value_name = "OWNER/REPO")]
        repo: Option<String>,
        /// Check if a newer release is available without replacing the binary.
        #[arg(long)]
        check: bool,
        /// Reinstall even if the installed binary already matches the target release.
        #[arg(long)]
        force: bool,
    },
    /// Inspect or validate configuration and export JSON Schema.
    Config {
        #[command(subcommand)]
        sub: ConfigCmd,
    },
    /// Start an anchor's orchestrating master session in a configured lane.
    Start {
        anchor: String,
        /// Lane ID from poulpe.yaml (defaults to first DAG lane or detected lane).
        #[arg(long)]
        lane: Option<String>,
        /// Agent driver (`auto`, `claude`, `antigravity`, `codex`, `copilot`, or custom driver).
        #[arg(long)]
        agent: Option<String>,
        /// Override model for the orchestrating master session.
        #[arg(long)]
        model: Option<String>,
        /// Override default model for implementation worker sessions.
        #[arg(long)]
        worker_model: Option<String>,
        /// Host service mapping for shared libraries (`LIB=SERVICE`).
        #[arg(long = "host", value_name = "LIB=SERVICE")]
        hosts: Vec<String>,
    },
    /// Manage batch pool lanes (e.g. `poulpe pool triage start|next|wait|status|retry`).
    Pool {
        /// Pool lane ID defined in poulpe.yaml (kind: pool).
        lane: String,
        #[command(subcommand)]
        sub: PoolCmd,
    },
    /// Show DAG plan: each brief's state, unmet dependencies, and readiness.
    Plan { anchor: String },
    /// Show per-worker progress, agent/model, and live state.
    Status { anchor: String },
    /// Compact one-line status for agent statusLine widgets.
    Line { anchor: String },
    /// Deliver briefs to their repo's worker (spawning workers as needed).
    Send {
        anchor: String,
        stems: Vec<String>,
        #[arg(long)]
        ready: bool,
        #[arg(long)]
        force: bool,
        #[arg(long)]
        resend: bool,
    },
    /// Type TEXT + Enter into a session (`master`, worker repo, or post-stage session).
    Say {
        anchor: String,
        who: String,
        text: String,
    },
    /// Print the last lines of a session's tmux screen (read-only).
    Peek {
        anchor: String,
        who: String,
        #[arg(long, default_value_t = 40)]
        lines: usize,
    },
    /// Reopen closed sessions, resuming each conversation with its recorded agent & model.
    Reopen { anchor: String },
    /// Show or set the ONE branch of a repo for this anchor.
    Branch {
        anchor: String,
        repo: String,
        name: Option<String>,
    },
    /// Record a brief, pool item, or post-stage receipt as done or blocked.
    Report {
        anchor: String,
        stem: String,
        #[arg(value_enum)]
        status: ReportStatus,
        #[arg(long)]
        pr: Option<String>,
        #[arg(long)]
        note: Option<String>,
    },
    /// Sync this repo's sent briefs into its PR/MR description.
    PrSync {
        anchor: String,
        stem: String,
        #[arg(long)]
        pr: String,
    },
    /// Run a configured post-stage (`merge_wait`, `worker_session`, `retro`, `command`).
    Stage {
        stage_id: String,
        anchor: String,
        /// For `merge_wait`: poll until all PRs merge or one closes.
        #[arg(long)]
        wait: bool,
        /// Override prerequisites or skip_if rules (only on explicit human say-so).
        #[arg(long)]
        force: bool,
        #[arg(long)]
        timeout: Option<u64>,
    },
    /// Generate/update the retrospective figures & cost report for an anchor.
    Retro { anchor: String },
    /// Block until a receipt or worker attention state changes.
    Wait {
        anchor: String,
        #[arg(long, default_value_t = 1800)]
        timeout: u64,
    },
    /// Internal agent hook entry point written into per-session settings.
    #[command(hide = true)]
    Hook {
        anchor: String,
        who: String,
        event: String,
        #[arg(long)]
        driver: Option<String>,
    },
}

#[derive(Subcommand)]
enum ConfigCmd {
    /// Emit the JSON Schema for poulpe.yaml / poulpe.json.
    Schema,
    /// Validate the active config file and print normalized YAML.
    Validate,
}

#[derive(Subcommand)]
enum SkillsCmd {
    /// Show status of built-in skills and configured authoring overrides/extensions.
    List,
    /// Install missing built-in skills into `.agents/skills/` (use `--force` to refresh them).
    Sync {
        /// Overwrite existing built-in `poulpe-*` skill files with the current binary's version.
        #[arg(long)]
        force: bool,
        /// Skip creating `.claude/skills` symlink shim.
        #[arg(long)]
        no_shims: bool,
    },
}

#[derive(Subcommand)]
enum PoolCmd {
    /// Start a new pool run and launch its master session.
    Start {
        #[arg(long)]
        query: Option<String>,
        #[arg(long, value_delimiter = ',')]
        keys: Vec<String>,
        #[arg(long)]
        limit: Option<u32>,
        #[arg(long)]
        parallel: Option<u32>,
        #[arg(long)]
        agent: Option<String>,
        #[arg(long)]
        model: Option<String>,
        #[arg(long)]
        worker_model: Option<String>,
    },
    /// Close finished idle child sessions and start next queued items up to `parallel`.
    Next { run: String },
    /// Block until a child session reports, needs input, or all items finish.
    Wait {
        run: String,
        #[arg(long, default_value_t = 1800)]
        timeout: u64,
    },
    /// Show status table for every item in a pool run.
    Status { run: String },
    /// Re-queue a blocked or failed item so `next` runs it again.
    Retry { run: String, key: String },
}

fn print_lines(lines: Vec<String>) {
    for l in lines {
        println!("{l}");
    }
}

fn main() {
    if let Err(e) = real_main() {
        eprintln!("{e}");
        std::process::exit(1);
    }
}

fn real_main() -> Result<()> {
    let cli = Cli::parse();

    // Commands that don't require an existing poulpe.yaml
    if let Some(Cmd::Init {
        preset,
        format,
        project,
        force,
        no_shims,
    }) = cli.cmd
    {
        let cwd = std::env::current_dir()?;
        let p = match preset {
            PresetArg::SingleRepo => init::InitPreset::SingleRepo,
            PresetArg::MultiRepo => init::InitPreset::MultiRepo,
            PresetArg::FullSdlc => init::InitPreset::FullSdlc,
        };
        let f = match format {
            FormatArg::Yaml => init::InitFormat::Yaml,
            FormatArg::Json => init::InitFormat::Json,
        };
        print_lines(init::init(
            &cwd,
            &init::InitOpts {
                preset: p,
                format: f,
                project,
                force,
                no_shims,
            },
        )?);
        return Ok(());
    }
    if let Some(Cmd::Setup {
        agent,
        model,
        format,
        output,
        dry_run,
        map,
        no_map,
    }) = cli.cmd
    {
        let cwd = std::env::current_dir()?;
        let fmt = format.map(|f| match f {
            FormatArg::Yaml => init::InitFormat::Yaml,
            FormatArg::Json => init::InitFormat::Json,
        });
        print_lines(setup::run_setup(
            &cwd,
            &setup::SetupOpts {
                agent,
                model,
                format: fmt,
                output,
                dry_run,
                run_map: map,
                no_map,
            },
        )?);
        return Ok(());
    }
    if let Some(Cmd::Config {
        sub: ConfigCmd::Schema,
    }) = cli.cmd
    {
        println!("{}", config::json_schema()?);
        return Ok(());
    }
    if let Some(Cmd::Upgrade {
        version,
        repo,
        check,
        force,
    }) = cli.cmd
    {
        print_lines(upgrade::run_upgrade(&upgrade::UpgradeOpts {
            version,
            repo,
            check,
            force,
            ..Default::default()
        })?);
        return Ok(());
    }

    let ctx = workspace::Ctx::from_env(cli.config.as_deref())?;

    match cli.cmd.unwrap_or(Cmd::Tui) {
        Cmd::Tui => {
            let t = engine::tmux::Tmux::new(&ctx);
            if t.current_session().as_deref() == Some(t.session_name()) {
                tui::run(ctx)?;
            } else {
                t.ensure_dash()?;
                t.attach()?;
            }
        }
        Cmd::Init { .. } | Cmd::Setup { .. } | Cmd::Upgrade { .. } => unreachable!(),
        Cmd::Map {
            repos,
            agent,
            model,
            dry_run,
        } => {
            print_lines(authoring::run_map(
                &ctx,
                &authoring::MapOpts {
                    repos,
                    agent,
                    model,
                    dry_run,
                },
            )?);
        }
        Cmd::Refine {
            topic,
            agent,
            model,
            force,
            dry_run,
        } => {
            let joined = topic.join(" ");
            print_lines(authoring::run_refine(
                &ctx,
                &authoring::RefineOpts {
                    topic: (!joined.is_empty()).then_some(joined),
                    agent,
                    model,
                    force,
                    dry_run,
                },
            )?);
        }
        Cmd::Dispatch {
            input,
            anchor,
            lane,
            agent,
            model,
            dry_run,
        } => {
            let joined = input.join(" ");
            print_lines(authoring::run_dispatch(
                &ctx,
                &authoring::DispatchOpts {
                    anchor,
                    lane,
                    input: (!joined.is_empty()).then_some(joined),
                    agent,
                    model,
                    dry_run,
                },
            )?);
        }
        Cmd::Check { anchor, strict } => {
            let rep = engine::check::check_anchor(&ctx, &anchor)?;
            print_lines(rep.format_lines());
            if !rep.is_ok(strict) {
                std::process::exit(1);
            }
        }
        Cmd::Skills { sub } => match sub {
            SkillsCmd::List => print_lines(init::list_skills(&ctx)),
            SkillsCmd::Sync { force, no_shims } => {
                print_lines(init::sync_skills(&ctx.root, force, no_shims)?);
            }
        },
        Cmd::Doctor => print_lines(init::doctor(&ctx)),
        Cmd::Config { sub } => match sub {
            ConfigCmd::Schema => unreachable!(),
            ConfigCmd::Validate => {
                println!(
                    "Config OK ({})",
                    ctx.config_path
                        .as_ref()
                        .map(|p| p.display().to_string())
                        .unwrap_or_else(|| "defaults".into())
                );
                println!("{}", serde_yaml::to_string(&ctx.cfg)?);
            }
        },
        Cmd::Start {
            anchor,
            lane,
            agent,
            model,
            worker_model,
            hosts,
        } => {
            print_lines(engine::actions::start(
                &ctx,
                &anchor,
                &engine::actions::StartOpts {
                    lane,
                    agent,
                    master_model: model,
                    worker_model,
                    hosts,
                    pool_run: None,
                },
            )?);
            println!("open the dashboard with `poulpe`");
        }
        Cmd::Pool { lane, sub } => match sub {
            PoolCmd::Start {
                query,
                keys,
                limit,
                parallel,
                agent,
                model,
                worker_model,
            } => {
                print_lines(engine::pool::start(
                    &ctx,
                    &lane,
                    &engine::pool::PoolStartOpts {
                        query,
                        keys,
                        limit,
                        parallel,
                        agent,
                        master_model: model,
                        worker_model,
                    },
                )?);
                println!("open the dashboard with `poulpe`");
            }
            PoolCmd::Next { run } => print_lines(engine::pool::next(&ctx, &lane, &run)?),
            PoolCmd::Wait { run, timeout } => {
                print_lines(engine::pool::wait(&ctx, &lane, &run, timeout)?)
            }
            PoolCmd::Status { run } => print_lines(engine::pool::status(&ctx, &lane, &run)?),
            PoolCmd::Retry { run, key } => {
                print_lines(engine::pool::retry(&ctx, &lane, &run, &key)?)
            }
        },
        Cmd::Plan { anchor } => {
            let s = engine::plan::Snapshot::load(&ctx, &anchor)?;
            print_lines(engine::plan::plan_lines(&engine::plan::analyse(&ctx, &s)?));
        }
        Cmd::Status { anchor } => {
            let s = engine::plan::Snapshot::load(&ctx, &anchor)?;
            let rows = engine::plan::analyse(&ctx, &s)?;
            print_lines(engine::plan::status_lines(&engine::plan::worker_rows(
                &ctx,
                &s,
                &rows,
                workspace::now_ts(),
            )));
        }
        Cmd::Line { anchor } => {
            let _ = std::io::stdin().read_to_string(&mut String::new());
            let lane_id = ctx.lane_of_anchor(&anchor);
            if ctx
                .cfg
                .lanes
                .get(&lane_id)
                .is_some_and(|l| l.kind == config::schema::LaneKind::Pool)
            {
                println!("{}", engine::pool::line(&ctx, &lane_id, &anchor));
                return Ok(());
            }
            let line = engine::plan::Snapshot::load(&ctx, &anchor).and_then(|s| {
                let rows = engine::plan::analyse(&ctx, &s)?;
                Ok(engine::plan::status_line(
                    &anchor,
                    &engine::plan::worker_rows(&ctx, &s, &rows, workspace::now_ts()),
                ))
            });
            println!(
                "{}",
                line.unwrap_or_else(|_| format!("{anchor} | status unavailable"))
            );
        }
        Cmd::Send {
            anchor,
            stems,
            ready,
            force,
            resend,
        } => {
            print_lines(engine::actions::send(
                &ctx,
                &anchor,
                &engine::actions::SendOpts {
                    stems,
                    ready,
                    force,
                    resend,
                },
            )?);
        }
        Cmd::Say { anchor, who, text } => {
            print_lines(engine::actions::say(&ctx, &anchor, &who, &text)?)
        }
        Cmd::Peek { anchor, who, lines } => {
            println!("{}", engine::actions::peek(&ctx, &anchor, &who, lines)?)
        }
        Cmd::Reopen { anchor } => print_lines(engine::actions::reopen(&ctx, &anchor)?),
        Cmd::Branch { anchor, repo, name } => {
            print_lines(engine::actions::branch(&ctx, &anchor, &repo, name.as_deref())?)
        }
        Cmd::Report {
            anchor,
            stem,
            status,
            pr,
            note,
        } => {
            let st = match status {
                ReportStatus::Done => "done",
                ReportStatus::Blocked => "blocked",
            };
            print_lines(engine::actions::report(
                &ctx,
                &anchor,
                &stem,
                st,
                pr.as_deref(),
                note.as_deref(),
            )?);
        }
        Cmd::PrSync { anchor, stem, pr } => {
            if !workspace::brief::load_briefs(&ctx, &anchor)?.contains_key(&stem) {
                anyhow::bail!("unknown brief {stem}");
            }
            let mut out = Vec::new();
            let ok = engine::actions::pr_sync(&ctx, &anchor, &stem, Some(&pr), &mut out)?;
            print_lines(out);
            if ok == Some(false) {
                std::process::exit(1);
            }
        }
        Cmd::Stage {
            stage_id,
            anchor,
            wait,
            force,
            timeout,
        } => {
            print_lines(engine::stages::run_stage(
                &ctx, &stage_id, &anchor, wait, force, timeout,
            )?);
        }
        Cmd::Retro { anchor } => print_lines(integrations::retro::run(&ctx, &anchor)?),
        Cmd::Wait { anchor, timeout } => print_lines(engine::actions::wait(&ctx, &anchor, timeout)?),
        Cmd::Hook {
            anchor,
            who,
            event,
            driver,
        } => {
            let mut input = String::new();
            let _ = std::io::stdin().read_to_string(&mut input);
            engine::actions::hook(&ctx, &anchor, &who, &event, driver.as_deref(), &input);
        }
    }
    Ok(())
}
