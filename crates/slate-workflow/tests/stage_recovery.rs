//! SLA-71: recover failed stages without repeating completed work.
//!
//! Real `LocalRunStore` (SQLite) + `LocalArtifactStore` (on disk).
//! Restarts are simulated by dropping the runner and stores and
//! opening fresh handles on the same directory. A mock paid provider
//! keeps a durable-style ledger keyed by request key: a "lost
//! response" still records exactly one charge and the real output
//! there, which reconciliation must recover without a second call.

use slate_domain::*;
use slate_ports::*;
use slate_storage::{LocalArtifactStore, LocalRunStore};
use slate_workflow::*;
use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

fn subject(value: &str) -> SubjectKey {
    SubjectKey::new(value.to_string()).unwrap()
}

fn stage(value: &str) -> StageId {
    StageId::new(value.to_string()).unwrap()
}

fn temp_root(label: &str) -> PathBuf {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::SeqCst);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let root = std::env::temp_dir().join(format!(
        "slate-sla71-{label}-{}-{nanos}-{seq}",
        std::process::id()
    ));
    std::fs::create_dir_all(&root).unwrap();
    root
}

fn open_stores(root: &Path) -> (LocalRunStore, LocalArtifactStore) {
    let store = LocalRunStore::open(root.join("slate.sqlite")).unwrap();
    let artifacts = LocalArtifactStore::new(root.join("artifacts")).unwrap();
    (store, artifacts)
}

fn cleanup(root: &Path) {
    let _ = std::fs::remove_dir_all(root);
}

fn ids(label: &str) -> (RunId, ProjectId, ShortId) {
    (
        RunId::new(format!("run-sla71-{label}")).unwrap(),
        ProjectId::new(format!("project-sla71-{label}")).unwrap(),
        ShortId::new(format!("short-sla71-{label}")).unwrap(),
    )
}

fn work(
    run_id: &RunId,
    project_id: &ProjectId,
    short_id: &ShortId,
    stage_name: &str,
    subject_name: &str,
    estimated_cost: u64,
) -> StageWork {
    StageWork::new(
        run_id.clone(),
        project_id.clone(),
        short_id.clone(),
        stage(stage_name),
        subject(subject_name),
        Revision::new(1),
    )
    .with_estimated_cost(MinorUnits::new(estimated_cost))
}

async fn read_text(
    artifacts: &LocalArtifactStore,
    artifact: &ArtifactRef,
    project_id: &ProjectId,
    run_id: &RunId,
) -> String {
    let bytes = artifacts
        .read(
            artifact,
            &ReadAuthorization {
                project_id: project_id.clone(),
                run_id: Some(run_id.clone()),
            },
        )
        .await
        .unwrap();
    String::from_utf8(bytes).unwrap()
}

/// Mock paid provider: every real execution charges once and stores
/// the produced output in a ledger keyed by the durable request key.
#[derive(Default)]
struct ProviderState {
    charges: u64,
    ledger: HashMap<String, (Vec<u8>, u64, String)>,
}

struct MockProvider {
    state: Arc<Mutex<ProviderState>>,
    job_seq: Arc<AtomicUsize>,
}

impl MockProvider {
    fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(ProviderState::default())),
            job_seq: Arc::new(AtomicUsize::new(0)),
        }
    }
    fn charges(&self) -> u64 {
        self.state.lock().unwrap().charges
    }
    /// Execute once against the "provider": charge and record.
    fn execute_once(&self, request_key: &RequestKey, payload: &[u8], cost: u64) -> String {
        let job_id = format!("job-{}", self.job_seq.fetch_add(1, Ordering::SeqCst) + 1);
        let mut state = self.state.lock().unwrap();
        state.charges += 1;
        state.ledger.insert(
            request_key.as_str().to_string(),
            (payload.to_vec(), cost, job_id.clone()),
        );
        job_id
    }
    fn lookup(&self, request_key: &RequestKey) -> Option<(Vec<u8>, u64, String)> {
        self.state
            .lock()
            .unwrap()
            .ledger
            .get(request_key.as_str())
            .cloned()
    }
}

#[derive(Clone)]
enum Step {
    Temporary,
    Invalid {
        cost: u64,
    },
    Terminal,
    /// Provider executed (optionally charging) but the response was
    /// lost before the runner could checkpoint: OutcomeUnknown.
    LoseResponse {
        charge: bool,
        cost: u64,
        payload: String,
    },
    Succeed {
        charge: bool,
        cost: u64,
        payload: String,
    },
}

struct ScriptedExecutor {
    provider: Arc<MockProvider>,
    steps: Arc<Mutex<VecDeque<Step>>>,
    calls: Arc<AtomicUsize>,
}

impl ScriptedExecutor {
    fn new(provider: Arc<MockProvider>, steps: Vec<Step>) -> Self {
        Self {
            provider,
            steps: Arc::new(Mutex::new(steps.into())),
            calls: Arc::new(AtomicUsize::new(0)),
        }
    }
    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl RecoverableStageExecutor for ScriptedExecutor {
    fn execute<'a>(
        &'a self,
        ctx: StageExecutionContext,
    ) -> Pin<Box<dyn Future<Output = Result<StageWorkOutput, StageFailure>> + Send + 'a>> {
        let provider = self.provider.clone();
        let steps = self.steps.clone();
        let calls = self.calls.clone();
        Box::pin(async move {
            calls.fetch_add(1, Ordering::SeqCst);
            let step = steps
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| Step::Succeed {
                    charge: true,
                    cost: 0,
                    payload: format!("{}-output", ctx.subject.as_str()),
                });
            match step {
                Step::Temporary => Err(StageFailure::temporary(
                    "provider unavailable (pre-acceptance)",
                )),
                Step::Invalid { cost } => {
                    Err(StageFailure::invalid_output("schema validation failed")
                        .with_actual_cost(MinorUnits::new(cost)))
                }
                Step::Terminal => Err(StageFailure::terminal("policy denied this dispatch")),
                Step::LoseResponse {
                    charge,
                    cost,
                    payload,
                } => {
                    let mut failure =
                        StageFailure::outcome_unknown("connection dropped after provider dispatch");
                    if charge {
                        let job_id =
                            provider.execute_once(&ctx.request_key, payload.as_bytes(), cost);
                        failure = failure.with_provider_job_id(job_id);
                    }
                    Err(failure)
                }
                Step::Succeed {
                    charge,
                    cost,
                    payload,
                } => {
                    let job_id = if charge {
                        Some(provider.execute_once(&ctx.request_key, payload.as_bytes(), cost))
                    } else {
                        None
                    };
                    let mut output = StageWorkOutput::paid(
                        payload.into_bytes(),
                        "text/plain",
                        MinorUnits::new(cost),
                    );
                    if let Some(job_id) = job_id {
                        output = output.with_provider_job_id(job_id);
                    }
                    Ok(output)
                }
            }
        })
    }
}

/// Reconciler backed by the mock provider's ledger, mirroring a real
/// "look the job up by request key" provider API.
struct LedgerReconciler {
    provider: Arc<MockProvider>,
    calls: Arc<AtomicUsize>,
}

impl LedgerReconciler {
    fn new(provider: Arc<MockProvider>) -> Self {
        Self {
            provider,
            calls: Arc::new(AtomicUsize::new(0)),
        }
    }
    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl ProviderReconciler for LedgerReconciler {
    fn reconcile<'a>(
        &'a self,
        request_key: &'a RequestKey,
        _attempt_id: &'a AttemptId,
        _provider_job_id: Option<&'a str>,
    ) -> Pin<Box<dyn Future<Output = Result<ReconciliationOutcome, StageFailure>> + Send + 'a>>
    {
        let provider = self.provider.clone();
        let calls = self.calls.clone();
        let key = request_key.clone();
        Box::pin(async move {
            calls.fetch_add(1, Ordering::SeqCst);
            Ok(match provider.lookup(&key) {
                Some((payload, cost, job_id)) => ReconciliationOutcome::Completed {
                    payload,
                    media_type: "text/plain".to_string(),
                    actual_cost: MinorUnits::new(cost),
                    provider_job_id: Some(job_id),
                },
                None => ReconciliationOutcome::Unknown {
                    reason: "provider has no record of this request key".to_string(),
                },
            })
        })
    }
}

/// Reconciler returning one fixed outcome (Unknown, NotExecuted,
/// StillPending, Failed) regardless of the ledger.
struct FixedReconciler {
    outcome: ReconciliationOutcome,
    calls: Arc<AtomicUsize>,
}

impl FixedReconciler {
    fn new(outcome: ReconciliationOutcome) -> Self {
        Self {
            outcome,
            calls: Arc::new(AtomicUsize::new(0)),
        }
    }
    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl ProviderReconciler for FixedReconciler {
    fn reconcile<'a>(
        &'a self,
        _request_key: &'a RequestKey,
        _attempt_id: &'a AttemptId,
        _provider_job_id: Option<&'a str>,
    ) -> Pin<Box<dyn Future<Output = Result<ReconciliationOutcome, StageFailure>> + Send + 'a>>
    {
        let outcome = self.outcome.clone();
        let calls = self.calls.clone();
        Box::pin(async move {
            calls.fetch_add(1, Ordering::SeqCst);
            Ok(outcome)
        })
    }
}

fn policy() -> RecoveryPolicy {
    RecoveryPolicy::new(2, 2)
}

/// Run phase 1 of the lost-response scenarios: sibling A completes
/// and checkpoints; stage B is dispatched to the provider (which
/// charges and stores its output) but the response is lost.
async fn phase1_lost_response(
    root: &Path,
    run_id: &RunId,
    project_id: &ProjectId,
    short_id: &ShortId,
    provider: &Arc<MockProvider>,
) -> (StageWork, StageWork) {
    let work_a = work(run_id, project_id, short_id, "outline", "shot-a", 100);
    let work_b = work(run_id, project_id, short_id, "render", "shot-b", 250);
    let (store, artifacts) = open_stores(root);
    let runner = RecoverableStageRunner::with_policy(store, artifacts, policy());

    let executor_a = ScriptedExecutor::new(
        provider.clone(),
        vec![Step::Succeed {
            charge: true,
            cost: 40,
            payload: "shot-a-output".to_string(),
        }],
    );
    let report_a = runner.execute(&work_a, &executor_a).await.unwrap();
    assert!(
        matches!(report_a, StageExecutionReport::Completed { .. }),
        "A: {report_a:?}"
    );
    assert_eq!(executor_a.calls(), 1);

    let executor_b = ScriptedExecutor::new(
        provider.clone(),
        vec![Step::LoseResponse {
            charge: true,
            cost: 120,
            payload: "shot-b-provider-output".to_string(),
        }],
    );
    let report_b = runner.execute(&work_b, &executor_b).await.unwrap();
    assert!(
        matches!(
            report_b,
            StageExecutionReport::StoppedForReconciliation { .. }
        ),
        "B must stop for reconciliation, got: {report_b:?}"
    );
    assert_eq!(executor_b.calls(), 1);
    assert_eq!(provider.charges(), 2, "provider charged A and B once each");
    // runner/stores drop here: the "process" died after dispatch.
    (work_a, work_b)
}

#[tokio::test]
async fn lost_response_after_paid_request_reconciles_without_double_charge() {
    let root = temp_root("lost-reconciled");
    let (run_id, project_id, short_id) = ids("lost-reconciled");
    let provider = Arc::new(MockProvider::new());
    let (work_a, work_b) =
        phase1_lost_response(&root, &run_id, &project_id, &short_id, &provider).await;

    // Phase 2: fresh stores on the same directory (real restart).
    {
        let (store, artifacts) = open_stores(&root);
        let runner =
            RecoverableStageRunner::with_policy(store.clone(), artifacts.clone(), policy());

        // Sibling A stays complete with zero new provider calls.
        let executor_a2 = ScriptedExecutor::new(provider.clone(), vec![]);
        let report_a = runner.execute(&work_a, &executor_a2).await.unwrap();
        assert!(
            matches!(report_a, StageExecutionReport::ReusedCompleted { .. }),
            "A must be reused, got: {report_a:?}"
        );
        assert_eq!(
            executor_a2.calls(),
            0,
            "sibling A re-executed after restart"
        );

        // B reconciles from the provider ledger: recovered output,
        // checkpoint committed, settled once, 0 new paid calls.
        let executor_b2 = ScriptedExecutor::new(provider.clone(), vec![]);
        let reconciler = LedgerReconciler::new(provider.clone());
        let report_b = runner
            .resume(&work_b, &executor_b2, &reconciler)
            .await
            .unwrap();
        let (refs_b, cost_b) = match &report_b {
            StageExecutionReport::Completed {
                output_refs,
                actual_cost,
                ..
            } => (output_refs.clone(), *actual_cost),
            other => panic!("B must complete via reconciliation, got: {other:?}"),
        };
        assert_eq!(reconciler.calls(), 1);
        assert_eq!(
            executor_b2.calls(),
            0,
            "B dispatched again instead of reconciling"
        );
        assert_eq!(provider.charges(), 2, "B was charged twice");
        assert_eq!(cost_b, MinorUnits::new(120));
        assert_eq!(
            read_text(&artifacts, &refs_b[0], &project_id, &run_id).await,
            "shot-b-provider-output"
        );

        // The reconciled attempt is Succeeded with spend settled once
        // at the exact actual cost.
        let attempts = store
            .list_attempts(&run_id, &work_b.request_key().unwrap())
            .await
            .unwrap();
        assert_eq!(
            attempts.len(),
            1,
            "recovery must not add attempts: {attempts:?}"
        );
        assert_eq!(attempts[0].state, AttemptState::Succeeded);
        let reservation = store
            .load_reservation(&attempts[0].attempt_id)
            .await
            .unwrap()
            .expect("reservation exists");
        assert_eq!(
            reservation.state,
            ReservationState::Settled {
                actual_minor: MinorUnits::new(120)
            }
        );
        let cp = store
            .load_checkpoint(&run_id, &work_b.stage, &work_b.subject)
            .await
            .unwrap()
            .expect("B checkpoint committed");
        assert_eq!(cp.status, StageStatus::Succeeded);
    }
    cleanup(&root);
}

#[tokio::test]
async fn lost_response_with_unknown_reconciliation_stops_safely() {
    let root = temp_root("lost-unknown");
    let (run_id, project_id, short_id) = ids("lost-unknown");
    let provider = Arc::new(MockProvider::new());
    let (work_a, work_b) =
        phase1_lost_response(&root, &run_id, &project_id, &short_id, &provider).await;

    {
        let (store, artifacts) = open_stores(&root);
        let runner =
            RecoverableStageRunner::with_policy(store.clone(), artifacts.clone(), policy());

        let executor_a2 = ScriptedExecutor::new(provider.clone(), vec![]);
        let report_a = runner.execute(&work_a, &executor_a2).await.unwrap();
        assert!(matches!(
            report_a,
            StageExecutionReport::ReusedCompleted { .. }
        ));
        assert_eq!(executor_a2.calls(), 0);

        // Reconciler cannot confirm the outcome: halt, 0 paid calls,
        // reservation retained, sibling intact.
        let executor_b2 = ScriptedExecutor::new(provider.clone(), vec![]);
        let reconciler = FixedReconciler::new(ReconciliationOutcome::Unknown {
            reason: "provider cannot confirm outcome".to_string(),
        });
        let report_b = runner
            .resume(&work_b, &executor_b2, &reconciler)
            .await
            .unwrap();
        assert!(
            matches!(
                report_b,
                StageExecutionReport::StoppedForReconciliation { .. }
            ),
            "B must stop for reconciliation, got: {report_b:?}"
        );
        assert_eq!(report_b.class(), Some(StageFailureClass::OutcomeUnknown));
        assert_eq!(reconciler.calls(), 1);
        assert_eq!(executor_b2.calls(), 0, "blind retry after unknown outcome");
        assert_eq!(provider.charges(), 2, "double charge after unknown outcome");

        // Resuming without any reconciler also stops safely.
        let executor_b3 = ScriptedExecutor::new(provider.clone(), vec![]);
        let report_b3 = runner.execute(&work_b, &executor_b3).await.unwrap();
        assert!(matches!(
            report_b3,
            StageExecutionReport::StoppedForReconciliation { .. }
        ));
        assert_eq!(executor_b3.calls(), 0);

        // Spend stays retained-unknown (counts against the run), no
        // B checkpoint exists, and A's checkpoint is intact.
        let attempts = store
            .list_attempts(&run_id, &work_b.request_key().unwrap())
            .await
            .unwrap();
        assert_eq!(attempts.len(), 1);
        let reservation = store
            .load_reservation(&attempts[0].attempt_id)
            .await
            .unwrap()
            .expect("reservation exists");
        assert_eq!(reservation.state, ReservationState::UnknownOutcomeRetained);
        assert!(
            store
                .load_checkpoint(&run_id, &work_b.stage, &work_b.subject)
                .await
                .unwrap()
                .is_none(),
            "B must not checkpoint without a known outcome"
        );
        let cp_a = store
            .load_checkpoint(&run_id, &work_a.stage, &work_a.subject)
            .await
            .unwrap()
            .expect("A checkpoint intact");
        assert_eq!(cp_a.status, StageStatus::Succeeded);
        artifacts.verify(&cp_a.output_refs[0]).await.unwrap();
    }
    cleanup(&root);
}

#[tokio::test]
async fn temporary_failures_retry_to_ceiling_then_succeed_or_exhaust() {
    // Recovers on attempt 3 (initial + 2 retries).
    let root = temp_root("temp-recover");
    let (run_id, project_id, short_id) = ids("temp-recover");
    let provider = Arc::new(MockProvider::new());
    let w = work(&run_id, &project_id, &short_id, "render", "shot-t", 100);
    let (store, artifacts) = open_stores(&root);
    let runner = RecoverableStageRunner::with_policy(store, artifacts, RecoveryPolicy::new(2, 1));
    let executor = ScriptedExecutor::new(
        provider.clone(),
        vec![
            Step::Temporary,
            Step::Temporary,
            Step::Succeed {
                charge: true,
                cost: 55,
                payload: "recovered-output".to_string(),
            },
        ],
    );
    let report = runner.execute(&w, &executor).await.unwrap();
    assert!(
        matches!(report, StageExecutionReport::Completed { attempts: 3, .. }),
        "got: {report:?}"
    );
    assert_eq!(executor.calls(), 3);
    assert_eq!(
        provider.charges(),
        1,
        "temporary failures are pre-acceptance"
    );
    cleanup(&root);

    // Persistent Temporary halts at max+1 attempts.
    let root = temp_root("temp-exhaust");
    let (run_id, project_id, short_id) = ids("temp-exhaust");
    let provider = Arc::new(MockProvider::new());
    let w = work(&run_id, &project_id, &short_id, "render", "shot-t", 100);
    let (store, artifacts) = open_stores(&root);
    let runner = RecoverableStageRunner::with_policy(store, artifacts, RecoveryPolicy::new(2, 1));
    let executor = ScriptedExecutor::new(provider.clone(), vec![Step::Temporary; 10]);
    let report = runner.execute(&w, &executor).await.unwrap();
    match &report {
        StageExecutionReport::RetriesExhausted {
            attempts, failure, ..
        } => {
            assert_eq!(*attempts, 3, "must halt at max_temporary_retries + 1");
            assert_eq!(failure.class, StageFailureClass::Temporary);
        }
        other => panic!("expected RetriesExhausted, got: {other:?}"),
    }
    assert_eq!(executor.calls(), 3);
    assert_eq!(provider.charges(), 0);
    cleanup(&root);
}

#[tokio::test]
async fn invalid_output_retries_under_its_own_ceiling() {
    // Persistent invalid output halts at its own ceiling (1 retry =
    // 2 attempts) even though the Temporary ceiling is higher.
    let root = temp_root("invalid-exhaust");
    let (run_id, project_id, short_id) = ids("invalid-exhaust");
    let provider = Arc::new(MockProvider::new());
    let w = work(&run_id, &project_id, &short_id, "render", "shot-i", 100);
    let (store, artifacts) = open_stores(&root);
    let runner =
        RecoverableStageRunner::with_policy(store.clone(), artifacts, RecoveryPolicy::new(3, 1));
    let executor = ScriptedExecutor::new(provider.clone(), vec![Step::Invalid { cost: 10 }; 10]);
    let report = runner.execute(&w, &executor).await.unwrap();
    match &report {
        StageExecutionReport::RetriesExhausted {
            attempts, failure, ..
        } => {
            assert_eq!(*attempts, 2, "must halt at max_invalid_output_retries + 1");
            assert_eq!(failure.class, StageFailureClass::InvalidOutput);
        }
        other => panic!("expected RetriesExhausted, got: {other:?}"),
    }
    assert_eq!(executor.calls(), 2);
    // Invalid output was billed by the provider; settle faithfully.
    let attempts = store
        .list_attempts(&run_id, &w.request_key().unwrap())
        .await
        .unwrap();
    assert_eq!(attempts.len(), 2);
    let reservation = store
        .load_reservation(&attempts[1].attempt_id)
        .await
        .unwrap()
        .expect("reservation exists");
    assert_eq!(
        reservation.state,
        ReservationState::Settled {
            actual_minor: MinorUnits::new(10)
        }
    );
    cleanup(&root);

    // Invalid twice then valid output succeeds within its ceiling.
    let root = temp_root("invalid-recover");
    let (run_id, project_id, short_id) = ids("invalid-recover");
    let provider = Arc::new(MockProvider::new());
    let w = work(&run_id, &project_id, &short_id, "render", "shot-i", 100);
    let (store, artifacts) = open_stores(&root);
    let runner = RecoverableStageRunner::with_policy(store, artifacts, RecoveryPolicy::new(0, 2));
    let executor = ScriptedExecutor::new(
        provider.clone(),
        vec![
            Step::Invalid { cost: 10 },
            Step::Invalid { cost: 10 },
            Step::Succeed {
                charge: true,
                cost: 10,
                payload: "repaired-output".to_string(),
            },
        ],
    );
    let report = runner.execute(&w, &executor).await.unwrap();
    assert!(
        matches!(report, StageExecutionReport::Completed { attempts: 3, .. }),
        "got: {report:?}"
    );
    assert_eq!(executor.calls(), 3);
    cleanup(&root);
}

#[tokio::test]
async fn terminal_failure_stops_on_first_attempt() {
    let root = temp_root("terminal");
    let (run_id, project_id, short_id) = ids("terminal");
    let provider = Arc::new(MockProvider::new());
    let w = work(&run_id, &project_id, &short_id, "render", "shot-x", 100);
    let (store, artifacts) = open_stores(&root);
    let runner = RecoverableStageRunner::with_policy(store, artifacts, policy());
    let executor = ScriptedExecutor::new(provider.clone(), vec![Step::Terminal]);
    let report = runner.execute(&w, &executor).await.unwrap();
    match &report {
        StageExecutionReport::Failed {
            attempts, failure, ..
        } => {
            assert_eq!(*attempts, 1);
            assert_eq!(failure.class, StageFailureClass::Terminal);
        }
        other => panic!("expected terminal Failed, got: {other:?}"),
    }
    assert_eq!(executor.calls(), 1, "terminal failure must not retry");
    assert_eq!(report.class(), Some(StageFailureClass::Terminal));
    cleanup(&root);
}

#[tokio::test]
async fn cancellation_preserves_completed_sibling_stages() {
    let root = temp_root("cancel");
    let (run_id, project_id, short_id) = ids("cancel");
    let provider = Arc::new(MockProvider::new());
    let work_a = work(&run_id, &project_id, &short_id, "outline", "shot-a", 100);
    let work_b = work(&run_id, &project_id, &short_id, "render", "shot-b", 100);

    let (store, artifacts) = open_stores(&root);
    let runner = RecoverableStageRunner::with_policy(store.clone(), artifacts.clone(), policy());
    let executor_a = ScriptedExecutor::new(
        provider.clone(),
        vec![Step::Succeed {
            charge: true,
            cost: 40,
            payload: "shot-a-output".to_string(),
        }],
    );
    let report_a = runner.execute(&work_a, &executor_a).await.unwrap();
    assert!(report_a.is_completed(), "A: {report_a:?}");
    let artifact_a = report_a.output_refs().unwrap()[0].clone();

    let cancelled = runner.cancel_run(&run_id).await.unwrap();
    assert_eq!(cancelled.lifecycle(), RunLifecycle::Cancelled);
    // Cancelling again is an idempotent no-op.
    let cancelled2 = runner.cancel_run(&run_id).await.unwrap();
    assert_eq!(cancelled2.lifecycle(), RunLifecycle::Cancelled);

    // B is rejected immediately as Cancelled with zero calls, both
    // via execute and via resume.
    let executor_b = ScriptedExecutor::new(provider.clone(), vec![]);
    let report_b = runner.execute(&work_b, &executor_b).await.unwrap();
    assert!(
        matches!(report_b, StageExecutionReport::Cancelled { .. }),
        "B: {report_b:?}"
    );
    assert_eq!(report_b.class(), Some(StageFailureClass::Terminal));
    assert_eq!(executor_b.calls(), 0);
    let report_b2 = runner
        .resume(&work_b, &executor_b, &NoopProviderReconciler)
        .await
        .unwrap();
    assert!(matches!(report_b2, StageExecutionReport::Cancelled { .. }));
    assert_eq!(executor_b.calls(), 0);

    // A's checkpoint and verified artifact remain intact/readable.
    let cp_a = store
        .load_checkpoint(&run_id, &work_a.stage, &work_a.subject)
        .await
        .unwrap()
        .expect("A checkpoint survives cancellation");
    assert_eq!(cp_a.status, StageStatus::Succeeded);
    assert_eq!(
        read_text(&artifacts, &artifact_a, &project_id, &run_id).await,
        "shot-a-output"
    );
    let executor_a2 = ScriptedExecutor::new(provider.clone(), vec![]);
    let report_a2 = runner.execute(&work_a, &executor_a2).await.unwrap();
    assert!(matches!(
        report_a2,
        StageExecutionReport::ReusedCompleted { .. }
    ));
    assert_eq!(executor_a2.calls(), 0);
    cleanup(&root);
}

#[tokio::test]
async fn confirmed_not_executed_releases_spend_and_retries_once() {
    let root = temp_root("not-executed");
    let (run_id, project_id, short_id) = ids("not-executed");
    let provider = Arc::new(MockProvider::new());
    let w = work(&run_id, &project_id, &short_id, "render", "shot-b", 200);

    // Phase 1: response lost with NO provider execution/charge.
    {
        let (store, artifacts) = open_stores(&root);
        let runner = RecoverableStageRunner::with_policy(store.clone(), artifacts, policy());
        let executor = ScriptedExecutor::new(
            provider.clone(),
            vec![Step::LoseResponse {
                charge: false,
                cost: 0,
                payload: String::new(),
            }],
        );
        let report = runner.execute(&w, &executor).await.unwrap();
        assert!(matches!(
            report,
            StageExecutionReport::StoppedForReconciliation { .. }
        ));
        assert_eq!(provider.charges(), 0);
        let attempts = store
            .list_attempts(&run_id, &w.request_key().unwrap())
            .await
            .unwrap();
        assert_eq!(attempts.len(), 1);
        let reservation = store
            .load_reservation(&attempts[0].attempt_id)
            .await
            .unwrap()
            .expect("reservation exists");
        assert_eq!(reservation.state, ReservationState::UnknownOutcomeRetained);
        // stores drop here (restart).
    }

    // Phase 2: provider confirms not executed -> reservation released,
    // exactly one safe retry dispatch, settled once.
    {
        let (store, artifacts) = open_stores(&root);
        let runner = RecoverableStageRunner::with_policy(store.clone(), artifacts, policy());
        let executor = ScriptedExecutor::new(
            provider.clone(),
            vec![Step::Succeed {
                charge: true,
                cost: 90,
                payload: "shot-b-output".to_string(),
            }],
        );
        let reconciler = FixedReconciler::new(ReconciliationOutcome::ConfirmedNotExecuted);
        let report = runner.resume(&w, &executor, &reconciler).await.unwrap();
        assert!(
            matches!(report, StageExecutionReport::Completed { attempts: 2, .. }),
            "got: {report:?}"
        );
        assert_eq!(reconciler.calls(), 1);
        assert_eq!(executor.calls(), 1, "retry must dispatch exactly once");
        assert_eq!(provider.charges(), 1, "only the retry may charge");

        let attempts = store
            .list_attempts(&run_id, &w.request_key().unwrap())
            .await
            .unwrap();
        assert_eq!(attempts.len(), 2);
        let first = store
            .load_reservation(&attempts[0].attempt_id)
            .await
            .unwrap()
            .expect("first reservation");
        assert_eq!(
            first.state,
            ReservationState::Released,
            "not-executed reservation must be released, not leaked"
        );
        let second = store
            .load_reservation(&attempts[1].attempt_id)
            .await
            .unwrap()
            .expect("second reservation");
        assert_eq!(
            second.state,
            ReservationState::Settled {
                actual_minor: MinorUnits::new(90)
            }
        );
    }
    cleanup(&root);
}

#[tokio::test]
async fn reconciled_temporary_failure_retries_within_ceiling() {
    let root = temp_root("recon-failed");
    let (run_id, project_id, short_id) = ids("recon-failed");
    let provider = Arc::new(MockProvider::new());
    let w = work(&run_id, &project_id, &short_id, "render", "shot-b", 200);

    // Phase 1: dispatched, billed, response lost.
    {
        let (store, artifacts) = open_stores(&root);
        let runner = RecoverableStageRunner::with_policy(store, artifacts, policy());
        let executor = ScriptedExecutor::new(
            provider.clone(),
            vec![Step::LoseResponse {
                charge: true,
                cost: 30,
                payload: String::new(),
            }],
        );
        let report = runner.execute(&w, &executor).await.unwrap();
        assert!(matches!(
            report,
            StageExecutionReport::StoppedForReconciliation { .. }
        ));
        assert_eq!(provider.charges(), 1);
    }

    // Phase 2: provider confirms a (billed) Temporary failure; the
    // runner settles it faithfully and retries once within ceiling.
    {
        let (store, artifacts) = open_stores(&root);
        let runner = RecoverableStageRunner::with_policy(store.clone(), artifacts, policy());
        let executor = ScriptedExecutor::new(
            provider.clone(),
            vec![Step::Succeed {
                charge: true,
                cost: 200,
                payload: "shot-b-output".to_string(),
            }],
        );
        let reconciler = FixedReconciler::new(ReconciliationOutcome::Failed {
            class: StageFailureClass::Temporary,
            reason: "provider failed after accepting job".to_string(),
            actual_cost: MinorUnits::new(30),
        });
        let report = runner.resume(&w, &executor, &reconciler).await.unwrap();
        assert!(
            matches!(report, StageExecutionReport::Completed { attempts: 2, .. }),
            "got: {report:?}"
        );
        assert_eq!(executor.calls(), 1);
        let attempts = store
            .list_attempts(&run_id, &w.request_key().unwrap())
            .await
            .unwrap();
        let first = store
            .load_reservation(&attempts[0].attempt_id)
            .await
            .unwrap()
            .expect("first reservation");
        assert_eq!(
            first.state,
            ReservationState::Settled {
                actual_minor: MinorUnits::new(30)
            },
            "billed failed attempt settles at exact actual, never clamped"
        );
    }
    cleanup(&root);
}

/// Delegating `RunStore` wrapper that injects one transient
/// `settle_spend` or `reserve_spend` failure, then recovers.
#[derive(Clone)]
struct FaultInjectingStore {
    inner: LocalRunStore,
    fail_settle_once: Arc<AtomicBool>,
    fail_reserve_once: Arc<AtomicBool>,
}

impl FaultInjectingStore {
    fn new(inner: LocalRunStore, fail_settle_once: bool, fail_reserve_once: bool) -> Self {
        Self {
            inner,
            fail_settle_once: Arc::new(AtomicBool::new(fail_settle_once)),
            fail_reserve_once: Arc::new(AtomicBool::new(fail_reserve_once)),
        }
    }
}

impl RunStore for FaultInjectingStore {
    async fn create_run(&self, run: NewRun) -> Result<RunRecord, RunStoreError> {
        self.inner.create_run(run).await
    }
    async fn load_run(&self, run_id: &RunId) -> Result<RunRecord, RunStoreError> {
        self.inner.load_run(run_id).await
    }
    async fn transition_run_lifecycle(
        &self,
        run_id: &RunId,
        expected_rev: Revision,
        new_lifecycle: RunLifecycle,
    ) -> Result<RunRecord, RunStoreError> {
        self.inner
            .transition_run_lifecycle(run_id, expected_rev, new_lifecycle)
            .await
    }
    async fn commit_checkpoint(
        &self,
        commit: CheckpointCommit,
    ) -> Result<CommittedCheckpoint, RunStoreError> {
        self.inner.commit_checkpoint(commit).await
    }
    async fn load_checkpoint(
        &self,
        run_id: &RunId,
        stage: &StageId,
        subject: &SubjectKey,
    ) -> Result<Option<Checkpoint>, RunStoreError> {
        self.inner.load_checkpoint(run_id, stage, subject).await
    }
    async fn try_claim_dispatch(
        &self,
        ownership: &RequestOwnership,
        key: &RequestKey,
        attempt_id: AttemptId,
        owner: WorkerId,
        lease_ttl_secs: u64,
    ) -> Result<DispatchClaim, RunStoreError> {
        self.inner
            .try_claim_dispatch(ownership, key, attempt_id, owner, lease_ttl_secs)
            .await
    }
    async fn record_attempt(
        &self,
        lease: &DispatchLease,
        attempt: AttemptRecord,
    ) -> Result<AttemptRecord, RunStoreError> {
        self.inner.record_attempt(lease, attempt).await
    }
    async fn mark_dispatched(&self, lease: &DispatchLease) -> Result<(), RunStoreError> {
        self.inner.mark_dispatched(lease).await
    }
    async fn release_undispatched_claim(&self, lease: &DispatchLease) -> Result<(), RunStoreError> {
        self.inner.release_undispatched_claim(lease).await
    }
    async fn update_attempt(
        &self,
        lease: &DispatchLease,
        outcome: AttemptOutcome,
    ) -> Result<AttemptRecord, RunStoreError> {
        self.inner.update_attempt(lease, outcome).await
    }
    async fn reconcile_unknown_attempt(
        &self,
        key: &RequestKey,
        attempt_id: &AttemptId,
        resolution: ReconciliationResolution,
    ) -> Result<ReconciliationRecord, RunStoreError> {
        self.inner
            .reconcile_unknown_attempt(key, attempt_id, resolution)
            .await
    }
    async fn list_attempts(
        &self,
        run_id: &RunId,
        request_key: &RequestKey,
    ) -> Result<Vec<AttemptRecord>, RunStoreError> {
        self.inner.list_attempts(run_id, request_key).await
    }
    async fn reserve_spend(
        &self,
        lease: &DispatchLease,
        reservation: NewSpendReservation,
    ) -> Result<SpendReservation, RunStoreError> {
        if self.fail_reserve_once.swap(false, Ordering::SeqCst) {
            return Err(RunStoreError::StorageFailed {
                reason: "transient reserve_spend failure (injected)".to_string(),
            });
        }
        self.inner.reserve_spend(lease, reservation).await
    }
    async fn settle_spend(
        &self,
        reservation_id: &str,
        settlement: SpendSettlement,
    ) -> Result<SpendReservation, RunStoreError> {
        if self.fail_settle_once.swap(false, Ordering::SeqCst) {
            return Err(RunStoreError::StorageFailed {
                reason: "transient settle_spend failure (injected)".to_string(),
            });
        }
        self.inner.settle_spend(reservation_id, settlement).await
    }
    async fn load_reservation(
        &self,
        attempt_id: &AttemptId,
    ) -> Result<Option<SpendReservation>, RunStoreError> {
        self.inner.load_reservation(attempt_id).await
    }
}

/// Finding 1: a transient `settle_spend` failure during failure
/// handling must propagate and must NOT terminalize the attempt as
/// `Failed` over its still-live reservation.
#[tokio::test]
async fn settle_spend_failure_does_not_terminalize_attempt() {
    let root = temp_root("settle-fails");
    let (run_id, project_id, short_id) = ids("settle-fails");
    let provider = Arc::new(MockProvider::new());
    let w = work(&run_id, &project_id, &short_id, "render", "shot-s", 100);
    let (store, artifacts) = open_stores(&root);
    let faulty = FaultInjectingStore::new(store.clone(), true, false);
    let runner = RecoverableStageRunner::with_policy(faulty.clone(), artifacts, policy());
    let executor = ScriptedExecutor::new(provider.clone(), vec![Step::Temporary]);
    let err = runner.execute(&w, &executor).await.unwrap_err();
    assert!(
        matches!(&err, WorkflowError::RunStore(RunStoreError::StorageFailed { reason }) if reason.contains("transient settle_spend")),
        "settle error must propagate cleanly, got: {err:?}"
    );
    assert_eq!(executor.calls(), 1);

    // The attempt stays recoverable (Dispatched, not Failed) and
    // its reservation is not stranded by a premature terminalize.
    let attempts = store
        .list_attempts(&run_id, &w.request_key().unwrap())
        .await
        .unwrap();
    assert_eq!(attempts.len(), 1, "{attempts:?}");
    assert_eq!(
        attempts[0].state,
        AttemptState::Dispatched,
        "attempt must not be terminalized as Failed when settle fails"
    );
    let reservation = store
        .load_reservation(&attempts[0].attempt_id)
        .await
        .unwrap()
        .expect("reservation exists");
    assert_eq!(reservation.state, ReservationState::Reserved);

    // Recoverable: a later resume sees the pending attempt and
    // stops for reconciliation instead of treating it as Failed.
    let executor2 = ScriptedExecutor::new(provider.clone(), vec![]);
    let report = runner
        .resume(&w, &executor2, &NoopProviderReconciler)
        .await
        .unwrap();
    assert!(
        matches!(
            report,
            StageExecutionReport::StoppedForReconciliation { .. }
        ),
        "got: {report:?}"
    );
    assert_eq!(executor2.calls(), 0);
    cleanup(&root);
}

/// Finding 2: the durable total-attempt ceiling binds even when a
/// retryable failure is seeded by reconciliation. With
/// `RecoveryPolicy::new(2, 2)` (max total = 3) and 3 dispatched
/// attempts already on record, a reconciled retryable `Failed`
/// must not issue a 4th paid dispatch.
#[tokio::test]
async fn reconciled_retryable_failure_at_durable_ceiling_does_not_dispatch_again() {
    let root = temp_root("recon-ceiling");
    let (run_id, project_id, short_id) = ids("recon-ceiling");
    let provider = Arc::new(MockProvider::new());
    let w = work(&run_id, &project_id, &short_id, "render", "shot-c", 200);

    // Phase 1: two Temporary failures, then a lost response on the
    // 3rd (final allowed) dispatch.
    {
        let (store, artifacts) = open_stores(&root);
        let runner = RecoverableStageRunner::with_policy(
            store.clone(),
            artifacts,
            RecoveryPolicy::new(2, 2),
        );
        let executor = ScriptedExecutor::new(
            provider.clone(),
            vec![
                Step::Temporary,
                Step::Temporary,
                Step::LoseResponse {
                    charge: true,
                    cost: 30,
                    payload: String::new(),
                },
            ],
        );
        let report = runner.execute(&w, &executor).await.unwrap();
        assert!(
            matches!(
                report,
                StageExecutionReport::StoppedForReconciliation { .. }
            ),
            "got: {report:?}"
        );
        assert_eq!(executor.calls(), 3);
        assert_eq!(provider.charges(), 1);
        let attempts = store
            .list_attempts(&run_id, &w.request_key().unwrap())
            .await
            .unwrap();
        assert_eq!(attempts.len(), 3, "{attempts:?}");
    }

    // Phase 2: reconciliation confirms a retryable Temporary
    // failure for the 3rd attempt. The durable ceiling (3) is
    // already reached, so no 4th dispatch may happen.
    {
        let (store, artifacts) = open_stores(&root);
        let runner = RecoverableStageRunner::with_policy(
            store.clone(),
            artifacts,
            RecoveryPolicy::new(2, 2),
        );
        let executor = ScriptedExecutor::new(
            provider.clone(),
            vec![Step::Succeed {
                charge: true,
                cost: 200,
                payload: "must-not-dispatch".to_string(),
            }],
        );
        let reconciler = FixedReconciler::new(ReconciliationOutcome::Failed {
            class: StageFailureClass::Temporary,
            reason: "provider failed after accepting job".to_string(),
            actual_cost: MinorUnits::new(30),
        });
        let report = runner.resume(&w, &executor, &reconciler).await.unwrap();
        match &report {
            StageExecutionReport::RetriesExhausted {
                attempts, failure, ..
            } => {
                assert_eq!(*attempts, 3, "durable ceiling is 3 dispatched attempts");
                assert_eq!(failure.class, StageFailureClass::Temporary);
            }
            other => panic!("expected RetriesExhausted, got: {other:?}"),
        }
        assert_eq!(executor.calls(), 0, "4th paid dispatch must not happen");
        assert_eq!(provider.charges(), 1, "provider must not be charged again");
        assert_eq!(reconciler.calls(), 1);
        let attempts = store
            .list_attempts(&run_id, &w.request_key().unwrap())
            .await
            .unwrap();
        assert_eq!(attempts.len(), 3, "no new attempt may be recorded");
    }
    cleanup(&root);
}

/// Finding 3: a pre-dispatch refusal (reserve_spend fails before
/// dispatch, claim released undispatched) leaves an
/// `IntentRecorded` attempt that must not consume the ceiling.
/// With `RecoveryPolicy::new(0, 0)` (max total = 1), the next call
/// after recovery must succeed on its 1 real dispatch.
#[tokio::test]
async fn pre_dispatch_refusal_does_not_consume_attempt_ceiling() {
    let root = temp_root("pre-dispatch-refusal");
    let (run_id, project_id, short_id) = ids("pre-dispatch-refusal");
    let provider = Arc::new(MockProvider::new());
    let w = work(&run_id, &project_id, &short_id, "render", "shot-p", 100);
    let (store, artifacts) = open_stores(&root);
    let faulty = FaultInjectingStore::new(store.clone(), false, true);
    let runner =
        RecoverableStageRunner::with_policy(faulty.clone(), artifacts, RecoveryPolicy::new(0, 0));

    // First call: reserve_spend fails transiently before dispatch.
    let executor1 = ScriptedExecutor::new(
        provider.clone(),
        vec![Step::Succeed {
            charge: true,
            cost: 10,
            payload: "must-not-run-yet".to_string(),
        }],
    );
    let err = runner.execute(&w, &executor1).await.unwrap_err();
    assert!(
        matches!(&err, WorkflowError::RunStore(RunStoreError::StorageFailed { reason }) if reason.contains("transient reserve_spend")),
        "got: {err:?}"
    );
    assert_eq!(executor1.calls(), 0, "nothing may dispatch pre-refusal");
    assert_eq!(provider.charges(), 0);
    let attempts = store
        .list_attempts(&run_id, &w.request_key().unwrap())
        .await
        .unwrap();
    assert_eq!(attempts.len(), 1, "{attempts:?}");
    assert_eq!(attempts[0].state, AttemptState::IntentRecorded);

    // Second call (store recovered): the single allowed dispatch
    // must still be available; the IntentRecorded refusal must
    // not have consumed it as RetriesExhausted.
    let executor2 = ScriptedExecutor::new(
        provider.clone(),
        vec![Step::Succeed {
            charge: true,
            cost: 10,
            payload: "real-output".to_string(),
        }],
    );
    let report = runner.execute(&w, &executor2).await.unwrap();
    assert!(
        matches!(report, StageExecutionReport::Completed { attempts: 1, .. }),
        "expected completion on the 1 real dispatch, got: {report:?}"
    );
    assert_eq!(executor2.calls(), 1);
    assert_eq!(provider.charges(), 1);
    let attempts = store
        .list_attempts(&run_id, &w.request_key().unwrap())
        .await
        .unwrap();
    assert_eq!(attempts.len(), 2, "{attempts:?}");
    assert_eq!(attempts[0].state, AttemptState::IntentRecorded);
    assert_eq!(attempts[1].state, AttemptState::Succeeded);
    cleanup(&root);
}

#[test]
fn failure_classification_helpers() {
    assert_eq!(
        StageFailureClass::Temporary.retry_class(),
        Some(RetryClass::Temporary)
    );
    assert_eq!(
        StageFailureClass::InvalidOutput.retry_class(),
        Some(RetryClass::InvalidOutput)
    );
    assert_eq!(StageFailureClass::OutcomeUnknown.retry_class(), None);
    assert_eq!(StageFailureClass::Terminal.retry_class(), None);
    assert!(StageFailureClass::OutcomeUnknown.is_outcome_unknown());

    let policy = RecoveryPolicy::new(2, 1);
    assert_eq!(RetryClass::Temporary.max_attempts(&policy), 3);
    assert_eq!(RetryClass::InvalidOutput.max_attempts(&policy), 2);
    assert_eq!(policy.max_total_attempts(), 3);

    let cancelled = StageFailure::cancelled();
    assert_eq!(cancelled.class, StageFailureClass::Terminal);
    assert!(!cancelled.is_retryable());
    assert!(StageFailure::temporary("x").is_retryable());
    assert!(!StageFailure::outcome_unknown("x").is_retryable());
}

#[tokio::test]
async fn cancelled_run_reconciles_dispatched_attempt_before_returning_cancelled() {
    // Provider completed the dispatched attempt before the crash:
    // cancellation must not strand its reservation. Reconciliation
    // settles it and recovers the completed work with 0 new
    // dispatches, while the completed sibling stays reusable.
    let root = temp_root("cancel-reconciled-completed");
    let (run_id, project_id, short_id) = ids("cancel-reconciled-completed");
    let provider = Arc::new(MockProvider::new());
    let (work_a, work_b) =
        phase1_lost_response(&root, &run_id, &project_id, &short_id, &provider).await;

    {
        let (store, artifacts) = open_stores(&root);
        let runner =
            RecoverableStageRunner::with_policy(store.clone(), artifacts.clone(), policy());
        let cancelled = runner.cancel_run(&run_id).await.unwrap();
        assert_eq!(cancelled.lifecycle(), RunLifecycle::Cancelled);

        // Without a reconciler the unknown outcome still halts as
        // OutcomeUnknown (reservation retained), not as Cancelled.
        let executor_mid = ScriptedExecutor::new(provider.clone(), vec![]);
        let report_mid = runner.execute(&work_b, &executor_mid).await.unwrap();
        assert!(
            matches!(
                report_mid,
                StageExecutionReport::StoppedForReconciliation { .. }
            ),
            "got: {report_mid:?}"
        );
        assert_eq!(report_mid.class(), Some(StageFailureClass::OutcomeUnknown));
        assert_eq!(executor_mid.calls(), 0);

        let executor_b2 = ScriptedExecutor::new(provider.clone(), vec![]);
        let reconciler = LedgerReconciler::new(provider.clone());
        let report_b = runner
            .resume(&work_b, &executor_b2, &reconciler)
            .await
            .unwrap();
        let (refs_b, cost_b) = match &report_b {
            StageExecutionReport::Completed {
                output_refs,
                actual_cost,
                attempts,
                ..
            } => {
                assert_eq!(*attempts, 1);
                (output_refs.clone(), *actual_cost)
            }
            other => panic!("cancelled B must complete via reconciliation, got: {other:?}"),
        };
        assert_eq!(reconciler.calls(), 1);
        assert_eq!(executor_b2.calls(), 0, "cancelled run must not dispatch");
        assert_eq!(provider.charges(), 2, "B was charged twice");
        assert_eq!(cost_b, MinorUnits::new(120));
        assert_eq!(
            read_text(&artifacts, &refs_b[0], &project_id, &run_id).await,
            "shot-b-provider-output"
        );

        let attempts = store
            .list_attempts(&run_id, &work_b.request_key().unwrap())
            .await
            .unwrap();
        assert_eq!(attempts.len(), 1, "recovery must not add attempts");
        assert_eq!(attempts[0].state, AttemptState::Succeeded);
        let reservation = store
            .load_reservation(&attempts[0].attempt_id)
            .await
            .unwrap()
            .expect("reservation exists");
        assert_eq!(
            reservation.state,
            ReservationState::Settled {
                actual_minor: MinorUnits::new(120)
            },
            "dispatched spend must be settled, not stranded, on cancel"
        );

        // Completed sibling A is still reusable on the cancelled run.
        let executor_a2 = ScriptedExecutor::new(provider.clone(), vec![]);
        let report_a = runner.execute(&work_a, &executor_a2).await.unwrap();
        assert!(
            matches!(report_a, StageExecutionReport::ReusedCompleted { .. }),
            "A must be reused, got: {report_a:?}"
        );
        assert_eq!(executor_a2.calls(), 0);
    }
    cleanup(&root);

    // Provider confirmed it never executed: reconciliation releases
    // the reservation and marks the attempt failed, then the
    // cancelled run reports Cancelled with 0 new dispatches.
    let root = temp_root("cancel-reconciled-not-executed");
    let (run_id, project_id, short_id) = ids("cancel-reconciled-not-executed");
    let provider = Arc::new(MockProvider::new());
    let w = work(&run_id, &project_id, &short_id, "render", "shot-c", 250);

    {
        let (store, artifacts) = open_stores(&root);
        let runner = RecoverableStageRunner::with_policy(store.clone(), artifacts, policy());
        let executor = ScriptedExecutor::new(
            provider.clone(),
            vec![Step::LoseResponse {
                charge: false,
                cost: 0,
                payload: String::new(),
            }],
        );
        let report = runner.execute(&w, &executor).await.unwrap();
        assert!(matches!(
            report,
            StageExecutionReport::StoppedForReconciliation { .. }
        ));
        assert_eq!(provider.charges(), 0);
        let cancelled = runner.cancel_run(&run_id).await.unwrap();
        assert_eq!(cancelled.lifecycle(), RunLifecycle::Cancelled);
        // Stores drop here (restart after cancellation).
    }

    {
        let (store, artifacts) = open_stores(&root);
        let runner = RecoverableStageRunner::with_policy(store.clone(), artifacts, policy());
        let executor2 = ScriptedExecutor::new(provider.clone(), vec![]);
        let reconciler = FixedReconciler::new(ReconciliationOutcome::ConfirmedNotExecuted);
        let report = runner.resume(&w, &executor2, &reconciler).await.unwrap();
        assert!(
            matches!(report, StageExecutionReport::Cancelled { .. }),
            "settled not-executed attempt on cancelled run must report Cancelled, got: {report:?}"
        );
        assert_eq!(report.class(), Some(StageFailureClass::Terminal));
        assert_eq!(reconciler.calls(), 1);
        assert_eq!(
            executor2.calls(),
            0,
            "cancelled run must not retry-dispatch"
        );
        assert_eq!(provider.charges(), 0);

        let attempts = store
            .list_attempts(&run_id, &w.request_key().unwrap())
            .await
            .unwrap();
        assert_eq!(attempts.len(), 1, "no retry attempt may be recorded");
        assert_eq!(attempts[0].state, AttemptState::Failed);
        let reservation = store
            .load_reservation(&attempts[0].attempt_id)
            .await
            .unwrap()
            .expect("reservation exists");
        assert_eq!(
            reservation.state,
            ReservationState::Released,
            "not-executed reservation must be released, not stranded"
        );
        assert!(
            store
                .load_checkpoint(&run_id, &w.stage, &w.subject)
                .await
                .unwrap()
                .is_none(),
            "not-executed work must not checkpoint"
        );

        // A later resume stays Cancelled with no dispatch and no
        // further reconciliation (nothing pending any more).
        let report2 = runner.resume(&w, &executor2, &reconciler).await.unwrap();
        assert!(matches!(report2, StageExecutionReport::Cancelled { .. }));
        assert_eq!(executor2.calls(), 0);
        assert_eq!(reconciler.calls(), 1);
    }
    cleanup(&root);
}

#[tokio::test]
async fn already_completed_never_reports_completed_with_zero_cost() {
    // Crash window: a paid attempt settled and succeeded (so the
    // store's completed-request record exists) but no checkpoint was
    // committed yet. The next caller hits
    // `DispatchClaim::AlreadyCompleted` in the dispatch loop; it
    // must report reuse, never `Completed { actual_cost: 0 }` for
    // work that was already paid for.
    let root = temp_root("already-completed");
    let (run_id, project_id, short_id) = ids("already-completed");
    let w = work(&run_id, &project_id, &short_id, "render", "shot-paid", 100);
    let key = w.request_key().unwrap();
    let actual = MinorUnits::new(70);

    let artifact_ref;
    {
        let (store, artifacts) = open_stores(&root);
        store
            .create_run(NewRun {
                run_id: run_id.clone(),
                project_id: project_id.clone(),
                short_id: short_id.clone(),
                short_revision: Revision::new(1),
                pinned_directory_revision: Revision::new(1),
                pinned_skill_refs: Vec::new(),
                policy_ref: "slate.workflow/recovery-v1".to_string(),
            })
            .await
            .unwrap();
        artifact_ref = artifacts
            .put(PutArtifact {
                content: b"paid-output".to_vec(),
                media_type: "text/plain".to_string(),
                grant: NewArtifactGrant {
                    project_id: project_id.clone(),
                    run_id: Some(run_id.clone()),
                    producing_stage: w.stage.clone(),
                },
            })
            .await
            .unwrap();
        artifacts.verify(&artifact_ref).await.unwrap();

        let claim = store
            .try_claim_dispatch(
                &w.ownership(),
                &key,
                AttemptId::new("attempt-paid-1".to_string()).unwrap(),
                WorkerId::new("worker-1".to_string()).unwrap(),
                300,
            )
            .await
            .unwrap();
        let lease = match claim {
            DispatchClaim::Acquired(lease) => lease,
            other => panic!("expected Acquired, got {other:?}"),
        };
        store
            .record_attempt(
                &lease,
                AttemptRecord {
                    attempt_id: lease.attempt_id.clone(),
                    request_key: key.clone(),
                    run_id: run_id.clone(),
                    stage: w.stage.clone(),
                    subject: w.subject.clone(),
                    input_revision: Revision::new(1),
                    provider_job_id: Some("job-paid-1".to_string()),
                    output_artifacts: Vec::new(),
                    state: AttemptState::IntentRecorded,
                },
            )
            .await
            .unwrap();
        store
            .reserve_spend(
                &lease,
                NewSpendReservation {
                    reservation_id: "reservation-paid-1".to_string(),
                    currency: "USD".to_string(),
                    amount_minor: MinorUnits::new(100),
                },
            )
            .await
            .unwrap();
        store.mark_dispatched(&lease).await.unwrap();
        store
            .settle_spend(
                "reservation-paid-1",
                SpendSettlement::Settled {
                    actual_minor: actual,
                },
            )
            .await
            .unwrap();
        store
            .update_attempt(
                &lease,
                AttemptOutcome::Succeeded {
                    provider_job_id: Some("job-paid-1".to_string()),
                    output_artifacts: vec![artifact_ref.clone()],
                },
            )
            .await
            .unwrap();
        // No checkpoint committed: stores drop here (restart).
    }

    {
        let (store, artifacts) = open_stores(&root);
        let runner =
            RecoverableStageRunner::with_policy(store.clone(), artifacts.clone(), policy());
        let provider = Arc::new(MockProvider::new());
        let executor = ScriptedExecutor::new(provider.clone(), vec![]);
        let report = runner.execute(&w, &executor).await.unwrap();
        match &report {
            StageExecutionReport::ReusedCompleted {
                output_refs,
                attempts,
                ..
            } => {
                assert_eq!(*attempts, 1);
                assert_eq!(output_refs, &vec![artifact_ref.clone()]);
            }
            StageExecutionReport::Completed { actual_cost, .. } => panic!(
                "AlreadyCompleted must not report Completed (actual_cost {actual_cost:?}); \
                 a paid attempt must never surface as Completed with actual_cost 0"
            ),
            other => panic!("expected ReusedCompleted, got: {other:?}"),
        }
        assert!(!matches!(report, StageExecutionReport::Completed { .. }));
        assert_eq!(executor.calls(), 0, "completed work must not re-dispatch");
        assert_eq!(provider.charges(), 0);

        // The settled cost stays durable on the completed attempt,
        // and the verified checkpoint is now committed.
        let attempts = store.list_attempts(&run_id, &key).await.unwrap();
        assert_eq!(attempts.len(), 1);
        let reservation = store
            .load_reservation(&attempts[0].attempt_id)
            .await
            .unwrap()
            .expect("reservation exists");
        assert_eq!(
            reservation.state,
            ReservationState::Settled {
                actual_minor: actual
            }
        );
        let cp = store
            .load_checkpoint(&run_id, &w.stage, &w.subject)
            .await
            .unwrap()
            .expect("checkpoint committed on AlreadyCompleted replay");
        assert_eq!(cp.status, StageStatus::Succeeded);
        assert_eq!(cp.output_refs, vec![artifact_ref.clone()]);
        assert_eq!(
            read_text(&artifacts, &artifact_ref, &project_id, &run_id).await,
            "paid-output"
        );
    }
    cleanup(&root);
}
