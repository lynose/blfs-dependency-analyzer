//! The **runner**: a Rust implementation of the parallel build orchestrator.
//!
//! It reads the build plan (`plan.json`) from a `gen` folder and builds the
//! packages concurrently:
//!
//! * a package is started as soon as all of its in-closure build-time
//!   dependencies are done (the *build queue*),
//! * the build-job budget is `nproc * (1 + overcommit/100)`, minimum 2,
//!   split across the ready packages (a **lone** ready package gets the whole
//!   budget), and recomputed every round so a package that is the only one
//!   that can build gets all the cores,
//! * each job is launched with `MAKEFLAGS=-j<n>` and `NINJAJOBS=<n>` so the
//!   package's own `make`/`ninja` pick up the job count,
//! * manual packages (no steps in the book) are skipped, and a failed package
//!   stops the build of its dependents (reported as "stuck").
//!
//! The scheduling decisions are pure functions (`plan_batch`, `is_stuck`) so
//! they can be tested without spawning anything. The actual `bash <script>`
//! launching happens only in [`Runner::run`], which is intended to be executed
//! **inside the target chroot/sandbox** — never by this tool on the host.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use crate::build::BuildPlan;

/// Configuration the runner passes to each package script, read from the plan.
#[derive(Debug, Clone)]
struct RunnerConfig {
    sources_dir: String,
    build_dir: String,
    checksums: bool,
    history: bool,
    /// Path of the build-history file (from the plan).
    history_file: String,
    /// Build-job budget (cores * overcommit), minimum 2.
    budget: u32,
}

impl RunnerConfig {
    fn from_plan(plan: &BuildPlan) -> Self {
        Self {
            sources_dir: plan.sources_dir.clone(),
            build_dir: plan.build_dir.clone(),
            checksums: plan.checksums_enabled,
            history: plan.history_check_enabled,
            history_file: plan.history_file.clone(),
            budget: budget_for(plan.overcommit_pct),
        }
    }
}

/// Ensure the build-history file exists and is writable by the current user.
///
/// The default location (`/var/lib/blfs-build-history`) is not user-writable
/// on a normal system, so every package script would fail when it records its
/// success. The runner checks this **once** at startup: it creates the file
/// as the current user where possible, and falls back to `$SUDO` (creating it
/// owned by the current user) when that hits a permission error. If the file
/// still cannot be made writable, the runner stops before building anything.
pub fn ensure_history_file(path: &str) -> Result<(), String> {
    if let Err(e) = try_create_history(path) {
        if e.kind() != std::io::ErrorKind::PermissionDenied {
            return Err(format!("history file {path}: {e}"));
        }
        // Not user-writable (e.g. /var/lib): retry below via $SUDO.
    } else {
        return Ok(());
    }
    let sudo = std::env::var("SUDO").unwrap_or_default();
    if sudo.trim().is_empty() {
        return Err(format!(
            "history file {path} is not writable by the current user and SUDO is \
             not set — set SUDO (e.g. SUDO=sudo) or use --history-file with a \
             writable path"
        ));
    }
    let uid = id_of("-u")?;
    let gid = id_of("-g")?;
    let owner = format!("{uid}:{gid}");
    if let Some(parent) = Path::new(path).parent()
        && !parent.as_os_str().is_empty()
    {
        run_sudo(&sudo, &["mkdir", "-p", &parent.to_string_lossy()])?;
    }
    run_sudo(&sudo, &["touch", path])?;
    run_sudo(&sudo, &["chown", &owner, path])?;
    try_create_history(path).map_err(|e| {
        format!(
            "history file {path} still not writable after {sudo} creation: {e} \
             (owner should be {owner})"
        )
    })
}

/// Create the history file (and its parent directory) as the current user.
fn try_create_history(path: &str) -> std::io::Result<()> {
    if let Some(parent) = Path::new(path).parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(path)?;
    Ok(())
}

/// Output of `id <flag>` (e.g. `-u`), trimmed.
fn id_of(flag: &str) -> Result<String, String> {
    let out = Command::new("id")
        .arg(flag)
        .output()
        .map_err(|e| format!("running id {flag}: {e}"))?;
    if !out.status.success() {
        return Err(format!("id {flag} failed"));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Run `<sudo> <args...>`, forwarding stdio so password prompts are visible.
fn run_sudo(sudo: &str, args: &[&str]) -> Result<(), String> {
    let mut cmd = Command::new(sudo);
    cmd.args(args);
    let status = cmd
        .status()
        .map_err(|e| format!("running {sudo} {args:?}: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{sudo} {args:?} failed with {status}"))
    }
}

/// The build-job budget: logical cores scaled by the overcommit percent,
/// floored at 2 (a package always builds with at least 2 jobs).
fn budget_for(overcommit_pct: u32) -> u32 {
    let cores = std::thread::available_parallelism()
        .map(|n| n.get() as u32)
        .unwrap_or(4);
    let budget = cores.saturating_mul(100 + overcommit_pct) / 100;
    budget.max(2)
}

/// A single launch decision: which package to start and with how many jobs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launch {
    pub name: String,
    pub jobs: u32,
}

/// The runner: reads a `gen` folder's plan and builds its packages in
/// parallel. The scheduling logic is pure and testable; only [`Runner::run`]
/// spawns processes.
#[derive(Debug)]
pub struct Runner {
    plan: BuildPlan,
    config: RunnerConfig,
    /// package name -> 1-based build-order position (for script filenames).
    index: HashMap<String, usize>,
}

impl Runner {
    /// Build a runner from a loaded plan.
    pub fn from_plan(plan: BuildPlan) -> Self {
        let index = plan
            .packages
            .iter()
            .enumerate()
            .map(|(i, p)| (p.name.clone(), i))
            .collect();
        let config = RunnerConfig::from_plan(&plan);
        Runner {
            plan,
            config,
            index,
        }
    }

    /// Load the runner from a `gen` folder (reads `plan.json`).
    pub fn from_folder(folder: &Path) -> Result<Self, String> {
        let path = folder.join("plan.json");
        let text = std::fs::read_to_string(&path)
            .map_err(|e| format!("reading {}: {e}", path.display()))?;
        let plan: BuildPlan =
            serde_json::from_str(&text).map_err(|e| format!("parsing {}: {e}", path.display()))?;
        Ok(Self::from_plan(plan))
    }

    /// The main script filename for a package, matching the generator.
    pub fn script_name(&self, name: &str) -> String {
        let i = self.index.get(name).copied().unwrap_or(0);
        format!("{:02}-{}.sh", i + 1, name)
    }

    /// Whether a package with this name is a manual (skipped) package.
    /// Manual packages are never built, so a dependency on one is treated
    /// as satisfied (it does not block its dependents).
    fn is_manual(&self, name: &str) -> bool {
        self.plan
            .packages
            .iter()
            .any(|p| p.name == name && p.manual)
    }

    /// Decide which not-yet-started packages are ready to build, and how many
    /// jobs each gets in this round.
    ///
    /// * `done` / `running` are the package names already finished / in flight
    ///   (running maps a package to its current job count).
    ///
    /// Pure and deterministic — safe to call from tests.
    pub fn plan_batch(
        &self,
        done: &BTreeSet<String>,
        running: &HashMap<String, u32>,
    ) -> Vec<Launch> {
        let used: u32 = running.values().sum();
        let free = self.config.budget.saturating_sub(used);
        if free < 2 {
            return Vec::new();
        }
        let ready: Vec<&crate::build::PackageBuild> = self
            .plan
            .packages
            .iter()
            .filter(|p| {
                !p.manual
                    && !done.contains(&p.name)
                    && !running.contains_key(&p.name)
                    && p.deps.iter().all(|d| done.contains(d) || self.is_manual(d))
            })
            .collect();
        if ready.is_empty() {
            return Vec::new();
        }

        let n = ready.len() as u32;
        // A lone ready package (nothing else in flight) takes the whole budget;
        // otherwise the free budget is split evenly, minimum 2 jobs each.
        let per = if running.is_empty() && n == 1 {
            self.config.budget
        } else {
            (free / n).max(2)
        };

        let mut out = Vec::new();
        let mut remaining = free;
        for p in &ready {
            if remaining < 2 {
                break;
            }
            let jobs = per.min(remaining);
            out.push(Launch {
                name: p.name.clone(),
                jobs,
            });
            remaining -= jobs;
        }
        out
    }

    /// The packages that can never proceed (their deps are not all done) while
    /// nothing is running and nothing is ready — i.e. a dependency failed or is
    /// missing. Pure and deterministic.
    pub fn stuck_packages(
        &self,
        done: &BTreeSet<String>,
        failed: &BTreeSet<String>,
    ) -> Vec<String> {
        self.plan
            .packages
            .iter()
            .filter(|p| {
                !p.manual
                    && !done.contains(&p.name)
                    && !failed.contains(&p.name)
                    && !p.deps.iter().all(|d| done.contains(d) || self.is_manual(d))
            })
            .map(|p| p.name.clone())
            .collect()
    }

    /// Build every package in the plan, in parallel, inside the target
    /// chroot/sandbox. **Do not run this on the host** — it executes the
    /// generated package scripts. Any failing package stops the whole run:
    /// running jobs are killed and no new ones are started.
    pub fn run(&self, folder: &Path) -> Result<(), String> {
        // The history file must exist and be writable before anything builds
        // (every script appends to it on success); check it once, here. The
        // HISTORY_FILE env var overrides the plan value, as in the scripts.
        let history_file =
            std::env::var("HISTORY_FILE").unwrap_or_else(|_| self.config.history_file.clone());
        ensure_history_file(&history_file)?;

        let total = self.plan.packages.len();
        // Manual packages are skipped up front (their dependents can proceed).
        let mut done: BTreeSet<String> = self
            .plan
            .packages
            .iter()
            .filter(|p| p.manual)
            .map(|p| p.name.clone())
            .collect();
        let mut failed: BTreeSet<String> = BTreeSet::new();
        let mut new_failures: Vec<String> = Vec::new();
        let mut running: HashMap<String, (Child, u32)> = HashMap::new();

        println!(
            "blfs-dep runner: {} package(s), budget {} build job(s)",
            total, self.config.budget
        );
        println!(
            "  sources={} build={} checksums={} history={}",
            self.config.sources_dir,
            self.config.build_dir,
            self.config.checksums,
            self.config.history
        );

        loop {
            // Reap finished jobs (try_wait on each in-flight child).
            let mut finished: Vec<(String, std::process::ExitStatus, u32)> = Vec::new();
            for name in running.keys().cloned().collect::<Vec<_>>() {
                if let Some((child, jobs)) = running.get_mut(&name)
                    && let Ok(Some(status)) = child.try_wait()
                {
                    finished.push((name, status, *jobs));
                }
            }
            for (name, status, jobs) in finished {
                running.remove(&name);
                if status.success() {
                    println!("OK    {name} (jobs={jobs})");
                    done.insert(name);
                } else {
                    println!("FAIL  {name} (jobs={jobs}, exit {:?})", status.code());
                    failed.insert(name.clone());
                    new_failures.push(name);
                }
            }

            if !new_failures.is_empty() {
                // Fail fast: a failed package blocks its dependents anyway, so
                // stop every running job instead of wasting build time.
                let killed = running.len();
                for (_, (mut child, _)) in running.drain() {
                    let _ = child.kill();
                    let _ = child.wait();
                }
                let stuck = self.stuck_packages(&done, &failed);
                return Err(format!(
                    "{} package(s) failed: {} — killed {killed} running job(s); \
                     blocked dependents: {}",
                    new_failures.len(),
                    new_failures.join(", "),
                    if stuck.is_empty() {
                        "(none)".to_string()
                    } else {
                        stuck.join(", ")
                    }
                ));
            }

            if done.len() + failed.len() >= total {
                break;
            }

            let running_jobs: HashMap<String, u32> =
                running.iter().map(|(k, (_, j))| (k.clone(), *j)).collect();
            let batch = self.plan_batch(&done, &running_jobs);

            if batch.is_empty() && running.is_empty() {
                let stuck = self.stuck_packages(&done, &failed);
                let cause = if failed.is_empty() {
                    "a dependency is missing or unavailable".to_string()
                } else {
                    format!(
                        "a dependency failed: {}",
                        failed.iter().cloned().collect::<Vec<_>>().join(", ")
                    )
                };
                return Err(format!(
                    "cannot proceed — {cause}; blocked: {}",
                    if stuck.is_empty() {
                        "(none listed)".to_string()
                    } else {
                        stuck.join(", ")
                    }
                ));
            }

            for launch in batch {
                let script: PathBuf = folder.join(self.script_name(&launch.name));
                if !script.is_file() {
                    return Err(format!("script not found: {}", script.display()));
                }
                let child = self.spawn(&script, launch.jobs)?;
                println!("START {} (jobs={})", launch.name, launch.jobs);
                running.insert(launch.name, (child, launch.jobs));
            }

            std::thread::sleep(std::time::Duration::from_millis(200));
        }

        if !failed.is_empty() {
            return Err(format!(
                "{} package(s) failed: {}",
                failed.len(),
                failed.iter().cloned().collect::<Vec<_>>().join(", ")
            ));
        }
        println!("all {total} package(s) built");
        Ok(())
    }

    /// Spawn one package script with the job count and plan config in its
    /// environment. Stdio is inherited so progress streams to the user.
    fn spawn(&self, script: &Path, jobs: u32) -> Result<Child, String> {
        let mut cmd = Command::new("bash");
        cmd.arg(script);
        cmd.current_dir(script.parent().unwrap_or_else(|| Path::new(".")));
        cmd.env("MAKEFLAGS", format!("-j{jobs}"));
        cmd.env("NINJAJOBS", jobs.to_string());
        cmd.env("SOURCES_DIR", &self.config.sources_dir);
        cmd.env("BUILD_DIR", &self.config.build_dir);
        cmd.env("CHECKSUMS", if self.config.checksums { "1" } else { "0" });
        cmd.env("SKIP_HISTORY", if self.config.history { "0" } else { "1" });
        let history_file =
            std::env::var("HISTORY_FILE").unwrap_or_else(|_| self.config.history_file.clone());
        cmd.env("HISTORY_FILE", history_file);
        cmd.stdout(Stdio::inherit());
        cmd.stderr(Stdio::inherit());
        cmd.spawn()
            .map_err(|e| format!("spawning {}: {e}", script.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::build::PackageBuild;
    use crate::models::{Level, StepKind};

    fn pkg(name: &str, deps: &[&str], manual: bool) -> PackageBuild {
        PackageBuild {
            name: name.into(),
            version: Some(format!("1.0-{name}")),
            steps: vec![crate::models::BuildStep {
                revision: None,
                role: crate::models::Role::User,
                kind: StepKind::Build,
                command: "make && make install".into(),
                manual: false,
            }],
            manual,
            download: None,
            extra_downloads: Vec::new(),
            deps: deps.iter().map(|d| (*d).to_string()).collect(),
        }
    }

    fn runner(pkgs: Vec<PackageBuild>, budget_overcommit: u32) -> Runner {
        let _ = budget_overcommit; // budget is derived from the host core count
        Runner::from_plan(BuildPlan {
            target: "top".into(),
            revision: "systemd".into(),
            levels: vec![Level::Required],
            packages: pkgs,
            assumed_present: Vec::new(),
            sources_dir: "/sources".into(),
            build_dir: "/build".into(),
            checksums_enabled: true,
            history_check_enabled: true,
            overcommit_pct: 20,
            history_file: "/var/lib/blfs-build-history".into(),
        })
    }

    #[test]
    fn ensure_history_file_creates_it_and_detects_unwritable_dirs() {
        let dir = std::env::temp_dir().join(format!("blfs-hist-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // Writable location: the file (and its parent) is created.
        let path = dir.join("sub").join("history");
        ensure_history_file(&path.to_string_lossy()).unwrap();
        assert!(path.is_file());

        // Unwritable parent and no SUDO: a clear error, nothing created.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let ro = dir.join("ro");
            std::fs::create_dir_all(&ro).unwrap();
            std::fs::set_permissions(&ro, std::fs::Permissions::from_mode(0o555)).unwrap();
            // safety: no other test in this crate reads SUDO concurrently.
            unsafe {
                std::env::remove_var("SUDO");
            }
            let err = ensure_history_file(&ro.join("history").to_string_lossy()).unwrap_err();
            assert!(err.contains("not writable"), "{err}");
            assert!(!ro.join("history").exists());
            std::fs::set_permissions(&ro, std::fs::Permissions::from_mode(0o755)).unwrap();
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn independent_packages_all_start() {
        let r = runner(
            vec![
                pkg("a", &[], false),
                pkg("b", &[], false),
                pkg("c", &[], false),
            ],
            20,
        );
        let batch = r.plan_batch(&BTreeSet::new(), &HashMap::new());
        assert_eq!(batch.len(), 3);
        assert!(batch.iter().all(|l| l.jobs >= 2));
    }

    #[test]
    fn dependent_waits_for_its_dep() {
        let r = runner(
            vec![pkg("base", &[], false), pkg("top", &["base"], false)],
            20,
        );
        // Initially only `base` is ready.
        let first = r.plan_batch(&BTreeSet::new(), &HashMap::new());
        assert_eq!(
            first,
            vec![Launch {
                name: "base".into(),
                jobs: r.config.budget
            }]
        );
        // `top` is not ready until `base` is done.
        assert!(
            r.plan_batch(&BTreeSet::from(["base".to_string()]), &HashMap::new())
                .iter()
                .any(|l| l.name == "top")
        );
        // A failed `base` leaves `top` stuck.
        let stuck = r.stuck_packages(&BTreeSet::new(), &BTreeSet::from(["base".to_string()]));
        assert_eq!(stuck, vec!["top".to_string()]);
    }

    #[test]
    fn manual_packages_are_not_launched() {
        let r = runner(vec![pkg("m", &[], true), pkg("d", &["m"], false)], 20);
        let first = r.plan_batch(&BTreeSet::new(), &HashMap::new());
        // `m` is manual -> skipped; `d` depends on `m`, which the runner marks
        // done up front, so `d` is ready.
        assert!(first.iter().all(|l| l.name != "m"));
        assert!(first.iter().any(|l| l.name == "d"));
    }

    #[test]
    fn lone_package_gets_full_budget() {
        let r = runner(vec![pkg("only", &[], false)], 20);
        let batch = r.plan_batch(&BTreeSet::new(), &HashMap::new());
        assert_eq!(
            batch,
            vec![Launch {
                name: "only".into(),
                jobs: r.config.budget
            }]
        );
    }

    #[test]
    fn budget_is_at_least_two() {
        let r = runner(vec![pkg("a", &[], false)], 0);
        assert!(r.config.budget >= 2);
    }

    #[test]
    fn scripts_are_named_in_build_order() {
        let r = runner(
            vec![pkg("base", &[], false), pkg("top", &["base"], false)],
            20,
        );
        assert_eq!(r.script_name("base"), "01-base.sh");
        assert_eq!(r.script_name("top"), "02-top.sh");
    }

    #[test]
    fn many_ready_packages_respect_min_jobs_and_free_budget() {
        // 12 independent packages: none may get more than the free budget, and
        // each launched one gets at least 2 jobs (until the budget runs out).
        let mut pkgs = Vec::new();
        for i in 0..12 {
            pkgs.push(pkg(&format!("p{i:02}"), &[], false));
        }
        let r = runner(pkgs, 20);
        let batch = r.plan_batch(&BTreeSet::new(), &HashMap::new());
        assert!(batch.iter().all(|l| l.jobs >= 2));
        let used: u32 = batch.iter().map(|l| l.jobs).sum();
        assert!(used <= r.config.budget);
    }
}
