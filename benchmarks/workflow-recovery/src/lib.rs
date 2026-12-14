//! SLA-41 prototype: Laravel Rust 0.3.0 durable-workflow recovery on SQLite.
//!
//! This library defines the workflows under test and the observation harness.
//! The execution counters model the *external world* a real deployment would
//! have (the media provider and Slate's durable claim store): they live
//! outside the worker `Application`, so they survive the simulated worker
//! restart exactly like a provider-side effect or a persisted claim would.
//! What restarts in these tests is the worker itself: the whole `Application`
//! is dropped and a fresh one is built against the same SQLite file.
//!
//! The tests in `tests/recovery.rs` drive real workflow advances against the
//! framework's database workflow store (five `workflow_*` tables in a local
//! SQLite file). No Redis, RabbitMQ, Temporal, or network service is used.

use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use laravel::queue::Queueable;
use laravel::workflow::{workflow, Run};
use serde::{Deserialize, Serialize};

/// Execution counts and simulated durable claims for one test scenario.
///
/// Keyed by a per-scenario `tag` in a process-wide registry so parallel tests
/// never share observations.
#[derive(Debug, Default)]
pub struct ShotCounters {
    shot_01_executions: AtomicUsize,
    shot_02_executions: AtomicUsize,
    join_executions: AtomicUsize,
    external_effects: AtomicUsize,
    single_render_executions: AtomicUsize,
    claims: Mutex<HashSet<String>>,
}

impl ShotCounters {
    /// How many times the `shot-01` step body actually ran.
    pub fn shot_01(&self) -> usize {
        self.shot_01_executions.load(Ordering::SeqCst)
    }

    /// How many times the `shot-02` step body actually ran.
    pub fn shot_02(&self) -> usize {
        self.shot_02_executions.load(Ordering::SeqCst)
    }

    /// How many times the `join` step body actually ran.
    pub fn join(&self) -> usize {
        self.join_executions.load(Ordering::SeqCst)
    }

    /// How many times the simulated external side effect fired.
    pub fn external_effects(&self) -> usize {
        self.external_effects.load(Ordering::SeqCst)
    }

    /// How many times a single-shot render step body actually ran.
    pub fn single_render(&self) -> usize {
        self.single_render_executions.load(Ordering::SeqCst)
    }

    fn bump_shot_01(&self) {
        self.shot_01_executions.fetch_add(1, Ordering::SeqCst);
    }

    fn bump_shot_02(&self) {
        self.shot_02_executions.fetch_add(1, Ordering::SeqCst);
    }

    fn bump_join(&self) {
        self.join_executions.fetch_add(1, Ordering::SeqCst);
    }

    fn bump_external(&self) -> usize {
        self.external_effects.fetch_add(1, Ordering::SeqCst) + 1
    }

    fn bump_single_render(&self) {
        self.single_render_executions.fetch_add(1, Ordering::SeqCst);
    }

    /// Atomically claim `key`; returns `true` when this caller took the claim.
    /// This stands in for Slate's durable SQLite `RequestKey` claim: the
    /// first caller to insert the key owns the external effect.
    fn claim(&self, key: &str) -> bool {
        self.claims.lock().unwrap().insert(key.to_owned())
    }
}

static REGISTRY: OnceLock<Mutex<BTreeMap<String, Arc<ShotCounters>>>> = OnceLock::new();

/// The counters for one scenario tag, created on first use.
pub fn counters(tag: &str) -> Arc<ShotCounters> {
    let registry = REGISTRY.get_or_init(|| Mutex::new(BTreeMap::new()));
    let mut registry = registry.lock().unwrap();
    Arc::clone(
        registry
            .entry(tag.to_owned())
            .or_insert_with(|| Arc::new(ShotCounters::default())),
    )
}

/// Fan-out workflow: render `shot-01`, render `shot-02`, then `join` both
/// outputs into the timeline-ordered result `shot-01-output|shot-02-output`.
///
/// `fail_shot_02_times` makes the first N executions of the `shot-02` step
/// body fail transiently, simulating a provider outage mid-run. The count
/// comes from the external-world counters, so it behaves identically before
/// and after a worker restart.
#[derive(Debug, Clone, Serialize, Deserialize, Queueable)]
pub struct TwoShotRender {
    pub tag: String,
    pub fail_shot_02_times: usize,
}

#[workflow(name = "slate41.two_shot_render")]
impl TwoShotRender {
    async fn handle(self, run: &Run) -> laravel::Result<String> {
        let tag = self.tag.clone();
        let out_01 = run
            .step("shot-01", async move {
                counters(&tag).bump_shot_01();
                Ok::<String, laravel::Error>("shot-01-output".to_string())
            })
            .await?;

        let tag = self.tag.clone();
        let fail_times = self.fail_shot_02_times;
        let out_02 = run
            .step("shot-02", async move {
                let counters = counters(&tag);
                counters.bump_shot_02();
                if counters.shot_02() <= fail_times {
                    Err(laravel::Error::msg("transient shot-02 failure"))
                } else {
                    Ok("shot-02-output".to_string())
                }
            })
            .tries(3)
            .await?;

        let tag = self.tag.clone();
        run.step("join", async move {
            counters(&tag).bump_join();
            Ok::<String, laravel::Error>(format!("{out_01}|{out_02}"))
        })
        .await
    }
}

/// One independent shot job, used to show two separate runs finishing out of
/// timeline order and a join that still emits timeline order.
#[derive(Debug, Clone, Serialize, Deserialize, Queueable)]
pub struct SingleShotRender {
    pub tag: String,
    pub shot_id: String,
}

#[workflow(name = "slate41.single_shot_render")]
impl SingleShotRender {
    async fn handle(self, run: &Run) -> laravel::Result<String> {
        let tag = self.tag.clone();
        let shot_id = self.shot_id.clone();
        run.step("render", async move {
            counters(&tag).bump_single_render();
            Ok::<String, laravel::Error>(format!("{shot_id}-output"))
        })
        .await
    }
}

/// Workflow whose only step simulates an external side effect (a paid
/// provider call) that commits *before* the step result is journaled.
///
/// The first execution performs the effect and then fails, which is the
/// observable equivalent of crashing after dispatch but before the workflow
/// store records the step output. With `guarded = false` the retry performs
/// the effect a second time. With `guarded = true` the step first takes a
/// durable claim (the harness stand-in for Slate's `RequestKey` claim with
/// `Preparing`/`Dispatched` fencing); the retry sees the claim and returns
/// the cached output without repeating the effect.
#[derive(Debug, Clone, Serialize, Deserialize, Queueable)]
pub struct CrashWindowRender {
    pub tag: String,
    pub guarded: bool,
}

#[workflow(name = "slate41.crash_window_render")]
impl CrashWindowRender {
    async fn handle(self, run: &Run) -> laravel::Result<String> {
        let tag = self.tag.clone();
        let guarded = self.guarded;
        run.step("external-effect", async move {
            let counters = counters(&tag);
            if guarded {
                let key = format!("{tag}:external-effect");
                if !counters.claim(&key) {
                    return Ok("cached-output".to_string());
                }
                counters.bump_external();
                Err(laravel::Error::msg(
                    "simulated crash after external effect, before journal commit",
                ))
            } else if counters.bump_external() == 1 {
                Err(laravel::Error::msg(
                    "simulated crash after external effect, before journal commit",
                ))
            } else {
                Ok("external-output".to_string())
            }
        })
        .tries(3)
        .await
    }
}

/// Workflow whose only step always fails, used to observe the retry ceiling.
#[derive(Debug, Clone, Serialize, Deserialize, Queueable)]
pub struct AlwaysFailRender {
    pub tag: String,
}

#[workflow(name = "slate41.always_fail_render")]
impl AlwaysFailRender {
    async fn handle(self, run: &Run) -> laravel::Result<String> {
        let tag = self.tag.clone();
        run.step("doomed", async move {
            counters(&tag).bump_single_render();
            Err::<String, laravel::Error>(laravel::Error::msg("permanent failure"))
        })
        .tries(2)
        .await
    }
}

/// Workflow that announces itself, waits for a decision token, then finishes.
/// Used with the `sync` queue connection so a run started with
/// `PendingStart::unique` stays unfinished (waiting) while a duplicate start
/// is attempted.
#[derive(Debug, Clone, Serialize, Deserialize, Queueable)]
pub struct WaitForDecision {
    pub tag: String,
}

#[workflow(name = "slate41.wait_for_decision")]
impl WaitForDecision {
    async fn handle(self, run: &Run) -> laravel::Result<String> {
        let tag = self.tag.clone();
        run.step("announce", async move {
            counters(&tag).bump_single_render();
            Ok::<String, laravel::Error>("announced".to_string())
        })
        .await?;

        let token = format!("{}-decision", self.tag);
        let _decision: String = run.wait_for(token).await?;

        let tag = self.tag.clone();
        run.step("finish", async move {
            counters(&tag).bump_join();
            Ok::<String, laravel::Error>("decision-output".to_string())
        })
        .await
    }
}

mod schema {
    laravel::workflow::tables!();
}

/// Build a fresh `Application` (one simulated worker process) whose workflow
/// store and database live in the SQLite file at `db_path`.
///
/// `queue_connection` overrides `QUEUE_CONNECTION`; `None` keeps the
/// framework default (`database`). The harness passes `sync` only for the
/// unique-start scenario, where an inline advance is the point.
pub fn build_app(db_path: &Path, queue_connection: Option<&str>) -> laravel::Application {
    let mut env_pairs: Vec<(&str, &str)> = vec![("WORKFLOW_STORE", "database")];
    if let Some(connection) = queue_connection {
        env_pairs.push(("QUEUE_CONNECTION", connection));
    }
    let url = format!("sqlite://{}?mode=rwc", db_path.display());
    laravel::Application::configure()
        .replace_env(laravel::config::Env::from_iter(env_pairs))
        .with_config(move |config, _| {
            config.database.default = "primary".into();
            config.database.connections.insert(
                "primary".into(),
                laravel::config::database::ConnectionConfig::new(url),
            );
        })
        .create()
}

/// Create the five `workflow_*` tables in the application's database.
/// Call this once per database file, before the first run starts.
pub async fn migrate_workflow_tables(app: &laravel::Application) {
    app.scope(async || {
        laravel::db::default_connection()
            .unwrap()
            .transaction(schema::migrate)
            .await
            .unwrap();
    })
    .await;
}
