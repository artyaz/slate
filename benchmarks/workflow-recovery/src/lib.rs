//! SLA-41 prototype: Laravel Rust 0.3.0 durable-workflow recovery on SQLite.
//!
//! This library defines the workflows under test and the observation harness.
//! The execution counters only observe step-body runs and mock-provider
//! executions; they are not storage. The crash-window claim and the mock
//! provider's side-effect ledger are real durable SQLite tables
//! (`app_dispatch_claims` and `app_provider_outcomes`) in the same database
//! file as the workflow store, written through short-lived connections and
//! read back through fresh ones, so they genuinely survive dropping the
//! worker `Application` and reopening the file. What restarts in these
//! tests is the worker itself: the whole `Application` is dropped and a
//! fresh one is built against the same SQLite file.
//!
//! The tests in `tests/recovery.rs` drive real workflow advances against the
//! framework's database workflow store (five `workflow_*` tables in a local
//! SQLite file). No Redis, RabbitMQ, Temporal, or network service is used.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use rusqlite::OptionalExtension;

use laravel::queue::Queueable;
use laravel::workflow::{workflow, Run};
use serde::{Deserialize, Serialize};

/// Execution counts observed for one test scenario.
///
/// Keyed by a per-scenario `tag` in a process-wide registry so parallel tests
/// never share observations. These counters are observation only: the
/// durable dispatch claim and the mock provider ledger live in SQLite
/// (`app_dispatch_claims` / `app_provider_outcomes`), never here.
#[derive(Debug, Default)]
pub struct ShotCounters {
    shot_01_executions: AtomicUsize,
    shot_02_executions: AtomicUsize,
    join_executions: AtomicUsize,
    external_effects: AtomicUsize,
    single_render_executions: AtomicUsize,
    outcome_unknown_seen: AtomicUsize,
    reconciliations: AtomicUsize,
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

    /// How many times a retry observed a `dispatched` claim with no local
    /// output, i.e. how many times it surfaced `OutcomeUnknown`.
    pub fn outcome_unknown_seen(&self) -> usize {
        self.outcome_unknown_seen.load(Ordering::SeqCst)
    }

    /// How many times a retry reconciled an unknown outcome against the
    /// provider ledger by `request_key`.
    pub fn reconciliations(&self) -> usize {
        self.reconciliations.load(Ordering::SeqCst)
    }

    fn bump_outcome_unknown(&self) {
        self.outcome_unknown_seen.fetch_add(1, Ordering::SeqCst);
    }

    fn bump_reconciliation(&self) {
        self.reconciliations.fetch_add(1, Ordering::SeqCst);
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

/// Open a short-lived connection to the scenario database file and ensure
/// the prototype's own tables exist in it, alongside the five framework
/// `workflow_*` tables: `app_dispatch_claims` (the local durable claim,
/// one row per `request_key`, `phase` plus the locally journaled output)
/// and `app_provider_outcomes` (the mock provider's side-effect ledger,
/// one row per `request_key`, recording the real provider output and how
/// many times the provider actually executed for that key).
fn open_app_db(db_path: &Path) -> rusqlite::Result<rusqlite::Connection> {
    let conn = rusqlite::Connection::open(db_path)?;
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS app_dispatch_claims (\
             request_key TEXT PRIMARY KEY, \
             phase TEXT NOT NULL CHECK (phase IN ('preparing', 'dispatched', 'completed')), \
             local_output TEXT\
         );\
         CREATE TABLE IF NOT EXISTS app_provider_outcomes (\
             request_key TEXT PRIMARY KEY, \
             output TEXT NOT NULL, \
             executions INTEGER NOT NULL\
         );",
    )?;
    Ok(conn)
}

/// Create the prototype's app tables in the database file at `db_path`.
/// The guarded crash-window step also ensures them on each run; this lets
/// a scenario create them up front, before the first workflow starts.
pub fn migrate_app_tables(db_path: &Path) {
    open_app_db(db_path).expect("create app tables");
}

/// Read one dispatch claim through a fresh connection: `(phase, local_output)`.
/// `("dispatched", None)` is the crash-window state: the provider may have
/// executed, but nothing was journaled locally, so the outcome is unknown.
pub fn dispatch_claim_state(db_path: &Path, request_key: &str) -> Option<(String, Option<String>)> {
    let conn = open_app_db(db_path).expect("open app db");
    conn.query_row(
        "SELECT phase, local_output FROM app_dispatch_claims WHERE request_key = ?1",
        [request_key],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )
    .ok()
}

/// Read the mock provider's recorded real output for `request_key` through
/// a fresh connection, or `None` if the provider never executed for it.
pub fn provider_outcome(db_path: &Path, request_key: &str) -> Option<String> {
    let conn = open_app_db(db_path).expect("open app db");
    conn.query_row(
        "SELECT output FROM app_provider_outcomes WHERE request_key = ?1",
        [request_key],
        |row| row.get(0),
    )
    .ok()
}

/// How many times the mock provider actually executed for `request_key`,
/// per its durable ledger (0 when it never executed).
pub fn provider_executions(db_path: &Path, request_key: &str) -> i64 {
    let conn = open_app_db(db_path).expect("open app db");
    conn.query_row(
        "SELECT executions FROM app_provider_outcomes WHERE request_key = ?1",
        [request_key],
        |row| row.get(0),
    )
    .unwrap_or(0)
}

/// The mock provider's execute operation: the paid external call. Each
/// execution generates a fresh, distinct output, records it in the
/// provider ledger keyed by `request_key`, and returns the real output.
/// Reconciliation never comes through here; it only reads the ledger.
fn provider_execute(
    conn: &rusqlite::Connection,
    counters: &ShotCounters,
    request_key: &str,
) -> rusqlite::Result<String> {
    let executions: i64 = conn
        .query_row(
            "SELECT executions FROM app_provider_outcomes WHERE request_key = ?1",
            [request_key],
            |row| row.get(0),
        )
        .unwrap_or(0);
    let executions = executions + 1;
    let output = format!("provider-output-{executions}-for-{request_key}");
    conn.execute(
        "INSERT INTO app_provider_outcomes (request_key, output, executions) VALUES (?1, ?2, ?3) \
         ON CONFLICT(request_key) DO UPDATE SET output = excluded.output, \
             executions = excluded.executions",
        (request_key, &output, executions),
    )?;
    counters.bump_external();
    Ok(output)
}

/// The mock provider's lookup operation: a read of its ledger by
/// `request_key`. This is the reconciliation query; it performs no
/// execution and changes no provider state.
fn provider_lookup(
    conn: &rusqlite::Connection,
    request_key: &str,
) -> rusqlite::Result<Option<String>> {
    conn.query_row(
        "SELECT output FROM app_provider_outcomes WHERE request_key = ?1",
        [request_key],
        |row| row.get(0),
    )
    .optional()
}

fn sqlite_err(error: rusqlite::Error) -> laravel::Error {
    laravel::Error::msg(format!("app sqlite: {error}"))
}

/// Workflow whose only step simulates an external side effect (a paid
/// provider call) that commits *before* the step result is journaled.
///
/// The first execution performs the effect and then fails, which is the
/// observable equivalent of crashing after dispatch but before the workflow
/// store records the step output. With `guarded = false` the retry performs
/// the effect a second time.
///
/// With `guarded = true` the step follows the wait-before-dispatch protocol
/// in `docs/architecture/ports-and-contracts.md` section 1, simplified to
/// the crash window itself: attempt 1 durably inserts the claim
/// (`phase = 'dispatched'`) in `app_dispatch_claims` *before* calling the
/// provider, the provider records its real output in
/// `app_provider_outcomes` keyed by `request_key`, and attempt 1 then
/// crashes before journaling any local output. The retry finds the
/// `dispatched` claim with no local output, surfaces `OutcomeUnknown`,
/// does not re-invoke the provider and does not fabricate an output: it
/// reconciles by querying the provider ledger for `request_key`, journals
/// the recovered real output into the claim, and returns it. If the ledger
/// has no outcome for the key, the step halts with an `OutcomeUnknown`
/// error instead, exactly as a `Dispatched` claim must.
#[derive(Debug, Clone, Serialize, Deserialize, Queueable)]
pub struct CrashWindowRender {
    pub tag: String,
    pub guarded: bool,
    /// Path of the scenario SQLite file holding both the workflow store
    /// and the app tables. Serialized with the run so a restarted worker
    /// reopens the same file.
    pub db_path: String,
}

#[workflow(name = "slate41.crash_window_render")]
impl CrashWindowRender {
    async fn handle(self, run: &Run) -> laravel::Result<String> {
        let tag = self.tag.clone();
        let guarded = self.guarded;
        let db_path = self.db_path.clone();
        run.step("external-effect", async move {
            let counters = counters(&tag);
            if !guarded {
                return if counters.bump_external() == 1 {
                    Err(laravel::Error::msg(
                        "simulated crash after external effect, before journal commit",
                    ))
                } else {
                    Ok("external-output".to_string())
                };
            }

            let request_key = format!("{tag}:external-effect");
            let conn = open_app_db(Path::new(&db_path)).map_err(sqlite_err)?;
            let claim: Option<(String, Option<String>)> = conn
                .query_row(
                    "SELECT phase, local_output FROM app_dispatch_claims \
                     WHERE request_key = ?1",
                    [&request_key],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()
                .map_err(sqlite_err)?;

            match claim {
                // Already reconciled and journaled locally: replay only.
                Some((_, Some(local_output))) => Ok(local_output),
                // Dispatched, but nothing journaled locally: the provider
                // may have executed. This is `OutcomeUnknown`: never
                // re-dispatch blindly and never invent an output. Query
                // the provider ledger by `request_key` to reconcile.
                Some((_phase, None)) => {
                    counters.bump_outcome_unknown();
                    match provider_lookup(&conn, &request_key).map_err(sqlite_err)? {
                        Some(real_output) => {
                            conn.execute(
                                "UPDATE app_dispatch_claims SET phase = 'completed', \
                                 local_output = ?2 WHERE request_key = ?1",
                                (&request_key, &real_output),
                            )
                            .map_err(sqlite_err)?;
                            counters.bump_reconciliation();
                            Ok(real_output)
                        }
                        None => Err(laravel::Error::msg(format!(
                            "OutcomeUnknown: claim {request_key} is dispatched with no \
                             local output and no provider outcome to reconcile yet"
                        ))),
                    }
                }
                // First attempt: durably claim `dispatched` before the
                // provider call, execute once, then crash before any
                // local journaling of the provider's output.
                None => {
                    conn.execute(
                        "INSERT INTO app_dispatch_claims (request_key, phase, local_output) \
                         VALUES (?1, 'dispatched', NULL)",
                        [&request_key],
                    )
                    .map_err(sqlite_err)?;
                    provider_execute(&conn, &counters, &request_key).map_err(sqlite_err)?;
                    Err(laravel::Error::msg(
                        "simulated crash after dispatch, before local journal commit",
                    ))
                }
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
