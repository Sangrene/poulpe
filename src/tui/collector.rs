//! Background collector for the Ratatui TUI: local git, forge PRs, and issue tracker.

use crate::config::schema::ForgeType;
use crate::integrations::forge::{self, PrInfo, RepoInfo};
use crate::integrations::tracker::{self, IssueInfo};
use crate::workspace::Ctx;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const GIT_EVERY: Duration = Duration::from_secs(15);

#[derive(Clone, Debug, PartialEq)]
pub struct Target {
    pub anchor: String,
    pub repo: String,
    pub path: Option<PathBuf>,
    pub branch: String,
    pub pr: Option<String>,
    pub alt: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct Targets {
    pub repos: Vec<Target>,
    pub tracker_keys: Vec<String>,
}

#[derive(Default)]
pub struct Cache {
    pub repos: HashMap<(String, String), RepoInfo>,
    pub prs: HashMap<(String, String), PrInfo>,
    pub issues: HashMap<String, IssueInfo>,
    pub tracker_error: Option<String>,
    pub git_at: Option<Instant>,
    pub forge_at: Option<Instant>,
    pub tracker_at: Option<Instant>,
    pub me_forge: Option<String>,
    pub me_tracker: Option<String>,
}

pub struct Collector {
    pub targets: Arc<Mutex<Targets>>,
    pub cache: Arc<Mutex<Cache>>,
    pub force: Arc<AtomicBool>,
}

impl Collector {
    pub fn spawn(ctx: Ctx) -> Collector {
        let c = Collector {
            targets: Default::default(),
            cache: Default::default(),
            force: Default::default(),
        };
        let (targets, cache, force) = (c.targets.clone(), c.cache.clone(), c.force.clone());
        std::thread::spawn(move || {
            let forge_every = Duration::from_secs(ctx.cfg.forge.refresh_seconds.max(15));
            let tracker_every = Duration::from_secs(ctx.cfg.tracker.refresh_seconds.max(15));
            let (mut git_due, mut forge_due, mut tracker_due) =
                (Instant::now(), Instant::now(), Instant::now());
            let mut last = Targets::default();

            let me_forge = forge::me(&ctx);
            let me_tracker = tracker::me(&ctx);
            {
                let mut g = cache.lock().unwrap();
                g.me_forge = me_forge;
                g.me_tracker = me_tracker;
            }

            loop {
                let t = targets.lock().unwrap().clone();
                let repos_changed = t.repos != last.repos;
                let keys_changed = t.tracker_keys != last.tracker_keys;
                let forced = force.swap(false, Ordering::Relaxed);

                if forced || repos_changed || Instant::now() >= git_due {
                    let remote = ctx.cfg.git.remote.clone();
                    let repos: HashMap<_, _> = t
                        .repos
                        .iter()
                        .map(|x| {
                            let base = ctx.cfg.base_branch_for(&x.repo);
                            let info = forge::git_info(
                                x.path.as_deref(),
                                &x.branch,
                                &remote,
                                &base,
                            );
                            ((x.anchor.clone(), x.repo.clone()), info)
                        })
                        .collect();
                    let mut g = cache.lock().unwrap();
                    g.repos = repos;
                    g.git_at = Some(Instant::now());
                    git_due = Instant::now() + GIT_EVERY;
                }

                if ctx.cfg.forge.kind != ForgeType::None
                    && (forced || repos_changed || Instant::now() >= forge_due)
                {
                    let mut prs = HashMap::new();
                    for chunk in t.repos.chunks(8) {
                        std::thread::scope(|sc| {
                            let hs: Vec<_> = chunk
                                .iter()
                                .map(|x| {
                                    let ctx_ref = &ctx;
                                    sc.spawn(move || {
                                        (
                                            x,
                                            forge::pr_info(
                                                ctx_ref,
                                                x.path.as_deref(),
                                                x.pr.as_deref(),
                                                &x.branch,
                                                &x.alt,
                                            ),
                                        )
                                    })
                                })
                                .collect();
                            for h in hs {
                                if let Ok((x, Some(p))) = h.join() {
                                    prs.insert((x.anchor.clone(), x.repo.clone()), p);
                                }
                            }
                        });
                    }
                    let mut g = cache.lock().unwrap();
                    g.prs = prs;
                    g.forge_at = Some(Instant::now());
                    forge_due = Instant::now() + forge_every;
                }

                if tracker::enabled(&ctx)
                    && (forced || keys_changed || Instant::now() >= tracker_due)
                {
                    let res = tracker::fetch_issues(&ctx, &t.tracker_keys);
                    let mut g = cache.lock().unwrap();
                    match res {
                        Ok(j) => {
                            g.issues = j;
                            g.tracker_error = None;
                        }
                        Err(e) => g.tracker_error = Some(e),
                    }
                    g.tracker_at = Some(Instant::now());
                    tracker_due = Instant::now() + tracker_every;
                }

                last = t;
                std::thread::sleep(Duration::from_millis(500));
            }
        });
        c
    }
}
