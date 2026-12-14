//! SLA-66: durable parallel branch execution and gated join, proven
//! end-to-end against real SQLite `LocalRunStore` + `LocalArtifactStore`.
//! A two-branch fixture survives a full drop-and-reopen restart with one
//! branch complete, and the join cannot run until both branches have
//! persisted, verified checkpoints for the plan's input revision.

use slate_domain::*;
use slate_ports::*;
use slate_storage::{LocalArtifactStore, LocalRunStore};
use slate_workflow::*;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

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
        "slate-sla66-{label}-{}-{nanos}-{seq}",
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

/// Shot body double. `executions` counts bodies that actually ran to
/// producing output; a `stop_before_work` swap simulates a worker stop
/// after the attempt was claimed/recorded but before the shot body ran,
/// so no execution is counted for the interrupted attempt.
struct ShotExecutor {
    executions: Arc<AtomicUsize>,
    stop_before_work: Arc<AtomicBool>,
    delay_ms: u64,
    completion_order: Arc<Mutex<Vec<String>>>,
}

impl BranchExecutor for ShotExecutor {
    fn execute<'a>(
        &'a self,
        ctx: BranchContext,
    ) -> Pin<Box<dyn Future<Output = Result<BranchOutput, BranchError>> + Send + 'a>> {
        let executions = self.executions.clone();
        let stop_before_work = self.stop_before_work.clone();
        let completion_order = self.completion_order.clone();
        let delay_ms = self.delay_ms;
        Box::pin(async move {
            if stop_before_work.swap(false, Ordering::SeqCst) {
                return Err(BranchError::failed("WORKER_STOPPED before shot body"));
            }
            executions.fetch_add(1, Ordering::SeqCst);
            if delay_ms > 0 {
                tokio::time::sleep(Duration::from_millis(delay_ms)).await;
            }
            let label = ctx.subject.as_str().to_string();
            completion_order.lock().unwrap().push(label.clone());
            Ok(BranchOutput::new(
                format!("{label}-output").into_bytes(),
                "text/plain",
            ))
        })
    }
}

/// Join body double: records the input hashes it received and emits
/// their 8-char prefixes joined by `|`, so tests can verify both the
/// received order and the persisted join artifact content.
struct RecordingJoin {
    executions: Arc<AtomicUsize>,
    received: Arc<Mutex<Vec<ContentHash>>>,
}

impl JoinExecutor for RecordingJoin {
    fn execute<'a>(
        &'a self,
        ctx: JoinContext,
    ) -> Pin<Box<dyn Future<Output = Result<BranchOutput, BranchError>> + Send + 'a>> {
        let executions = self.executions.clone();
        let received = self.received.clone();
        Box::pin(async move {
            executions.fetch_add(1, Ordering::SeqCst);
            let hashes: Vec<ContentHash> = ctx
                .inputs
                .iter()
                .map(|artifact| artifact.hash.clone())
                .collect();
            *received.lock().unwrap() = hashes.clone();
            let content = hashes
                .iter()
                .map(|hash| hash.as_str()[..8].to_string())
                .collect::<Vec<_>>()
                .join("|");
            Ok(BranchOutput::new(content.into_bytes(), "text/plain"))
        })
    }
}

struct FixtureCounters {
    shot_01: Arc<AtomicUsize>,
    shot_02: Arc<AtomicUsize>,
    join: Arc<AtomicUsize>,
    received: Arc<Mutex<Vec<ContentHash>>>,
    completion_order: Arc<Mutex<Vec<String>>>,
    stop_shot_02: Arc<AtomicBool>,
}

impl FixtureCounters {
    fn new() -> Self {
        Self {
            shot_01: Arc::new(AtomicUsize::new(0)),
            shot_02: Arc::new(AtomicUsize::new(0)),
            join: Arc::new(AtomicUsize::new(0)),
            received: Arc::new(Mutex::new(Vec::new())),
            completion_order: Arc::new(Mutex::new(Vec::new())),
            stop_shot_02: Arc::new(AtomicBool::new(false)),
        }
    }
    fn shot_executor(
        &self,
        counter: &Arc<AtomicUsize>,
        stop: Arc<AtomicBool>,
        delay_ms: u64,
    ) -> Arc<dyn BranchExecutor> {
        Arc::new(ShotExecutor {
            executions: counter.clone(),
            stop_before_work: stop,
            delay_ms,
            completion_order: self.completion_order.clone(),
        })
    }
    fn join_executor(&self) -> Arc<dyn JoinExecutor> {
        Arc::new(RecordingJoin {
            executions: self.join.clone(),
            received: self.received.clone(),
        })
    }
}

fn two_shot_plan(
    run_id: &RunId,
    project_id: &ProjectId,
    short_id: &ShortId,
    input_revision: Revision,
    shot_01: Arc<dyn BranchExecutor>,
    shot_02: Arc<dyn BranchExecutor>,
) -> BranchPlan {
    BranchPlan::new(
        run_id.clone(),
        project_id.clone(),
        short_id.clone(),
        input_revision,
        vec![
            BranchSpec::new(stage("shot-render"), subject("shot-01"), shot_01),
            BranchSpec::new(stage("shot-render"), subject("shot-02"), shot_02),
        ],
        stage("join-assemble"),
    )
}

fn ids(label: &str) -> (RunId, ProjectId, ShortId) {
    (
        RunId::new(format!("run-sla66-{label}")).unwrap(),
        ProjectId::new(format!("project-sla66-{label}")).unwrap(),
        ShortId::new(format!("short-sla66-{label}")).unwrap(),
    )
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

fn count(counter: &AtomicUsize) -> usize {
    counter.load(Ordering::SeqCst)
}

#[tokio::test]
async fn two_branch_fixture_survives_restart_and_join_is_gated() {
    let root = temp_root("restart");
    let (run_id, project_id, short_id) = ids("restart");
    let counters = FixtureCounters::new();
    counters.stop_shot_02.store(true, Ordering::SeqCst);
    let revision = Revision::new(1);

    // Phase 1: shot-01 completes and checkpoints durably; shot-02 is
    // interrupted (worker stop) before its body produces output.
    {
        let (store, artifacts) = open_stores(&root);
        let coordinator = StageExecutionCoordinator::new(store, artifacts);
        let plan = two_shot_plan(
            &run_id,
            &project_id,
            &short_id,
            revision,
            counters.shot_executor(&counters.shot_01, Arc::new(AtomicBool::new(false)), 0),
            counters.shot_executor(&counters.shot_02, counters.stop_shot_02.clone(), 0),
        );
        let join = counters.join_executor();
        let progress = coordinator.run_workflow(&plan, &join).await.unwrap();
        assert_eq!(
            progress,
            WorkflowProgress::BlockedOnBranches {
                completed_branches: vec![subject("shot-01")],
                pending_or_failed_branches: vec![subject("shot-02")],
                join_executed: false,
            }
        );
        assert_eq!(count(&counters.shot_01), 1);
        assert_eq!(count(&counters.shot_02), 0);
        assert_eq!(count(&counters.join), 0, "join ran with one branch missing");

        // Explicit gate invocation is also refused while blocked.
        let err = coordinator.try_run_join(&plan, &join).await.unwrap_err();
        assert!(
            matches!(
                err,
                WorkflowError::StageExecution(StageExecutionError::JoinBlocked { .. })
            ),
            "expected JoinBlocked, got: {err:?}"
        );
        assert_eq!(count(&counters.join), 0);
        // store, artifacts, coordinator drop here (full restart).
    }

    // Phase 2: reopen fresh instances from the same SQLite file and
    // artifact directory. shot-01 must not re-execute; shot-02 now
    // completes and the join unlocks exactly once, in declared order.
    let (branch_hashes, join_hash_prefixes) = {
        let (store, artifacts) = open_stores(&root);
        let coordinator = StageExecutionCoordinator::new(store, artifacts);
        let plan = two_shot_plan(
            &run_id,
            &project_id,
            &short_id,
            revision,
            counters.shot_executor(&counters.shot_01, Arc::new(AtomicBool::new(false)), 0),
            counters.shot_executor(&counters.shot_02, counters.stop_shot_02.clone(), 0),
        );
        let join = counters.join_executor();
        let progress = coordinator.run_workflow(&plan, &join).await.unwrap();
        let (branch_outputs, join_output_refs) = match &progress {
            WorkflowProgress::Completed {
                branch_outputs,
                join_output_refs,
            } => (branch_outputs.clone(), join_output_refs.clone()),
            other => panic!("expected Completed after resume, got: {other:?}"),
        };
        assert_eq!(
            count(&counters.shot_01),
            1,
            "shot-01 re-executed after restart"
        );
        assert_eq!(count(&counters.shot_02), 1);
        assert_eq!(count(&counters.join), 1);
        assert_eq!(branch_outputs.len(), 2);
        assert_eq!(join_output_refs.len(), 1);

        let artifacts = coordinator.artifacts();
        assert_eq!(
            read_text(artifacts, &branch_outputs[0][0], &project_id, &run_id).await,
            "shot-01-output"
        );
        assert_eq!(
            read_text(artifacts, &branch_outputs[1][0], &project_id, &run_id).await,
            "shot-02-output"
        );
        let expected_hashes: Vec<ContentHash> = branch_outputs
            .iter()
            .flatten()
            .map(|artifact| artifact.hash.clone())
            .collect();
        assert_eq!(
            *counters.received.lock().unwrap(),
            expected_hashes,
            "join did not receive outputs in declared [shot-01, shot-02] order"
        );
        let join_text = read_text(artifacts, &join_output_refs[0], &project_id, &run_id).await;
        let prefixes: Vec<String> = expected_hashes
            .iter()
            .map(|hash| hash.as_str()[..8].to_string())
            .collect();
        assert_eq!(join_text, prefixes.join("|"));
        (expected_hashes, prefixes)
        // store, artifacts, coordinator drop here (second restart).
    };
    assert_eq!(branch_hashes.len(), 2);
    assert_eq!(join_hash_prefixes.len(), 2);

    // Phase 3: a third run after another restart is an idempotent
    // replay — no branch or join body runs again.
    {
        let (store, artifacts) = open_stores(&root);
        let coordinator = StageExecutionCoordinator::new(store, artifacts);
        let plan = two_shot_plan(
            &run_id,
            &project_id,
            &short_id,
            revision,
            counters.shot_executor(&counters.shot_01, Arc::new(AtomicBool::new(false)), 0),
            counters.shot_executor(&counters.shot_02, counters.stop_shot_02.clone(), 0),
        );
        let join = counters.join_executor();
        let progress = coordinator.run_workflow(&plan, &join).await.unwrap();
        assert!(
            matches!(progress, WorkflowProgress::Completed { .. }),
            "expected Completed replay, got: {progress:?}"
        );
        assert_eq!(count(&counters.shot_01), 1, "shot-01 re-executed on replay");
        assert_eq!(count(&counters.shot_02), 1, "shot-02 re-executed on replay");
        assert_eq!(count(&counters.join), 1, "join re-executed on replay");
    }
    cleanup(&root);
}

#[tokio::test]
async fn parallel_branches_finish_out_of_order_but_join_keeps_declared_order() {
    let root = temp_root("parallel");
    let (run_id, project_id, short_id) = ids("parallel");
    let counters = FixtureCounters::new();
    let (store, artifacts) = open_stores(&root);
    let coordinator = StageExecutionCoordinator::new(store, artifacts);
    // shot-01 yields far longer than shot-02, so under concurrent
    // execution shot-02 completes first despite being declared second.
    let plan = two_shot_plan(
        &run_id,
        &project_id,
        &short_id,
        Revision::new(1),
        counters.shot_executor(&counters.shot_01, Arc::new(AtomicBool::new(false)), 180),
        counters.shot_executor(&counters.shot_02, Arc::new(AtomicBool::new(false)), 10),
    );
    let join = counters.join_executor();
    let started = Instant::now();
    let progress = coordinator.run_workflow(&plan, &join).await.unwrap();
    let elapsed = started.elapsed();
    let (branch_outputs, _) = match &progress {
        WorkflowProgress::Completed {
            branch_outputs,
            join_output_refs,
        } => (branch_outputs.clone(), join_output_refs.clone()),
        other => panic!("expected Completed, got: {other:?}"),
    };
    assert_eq!(count(&counters.shot_01), 1);
    assert_eq!(count(&counters.shot_02), 1);
    assert_eq!(count(&counters.join), 1);
    assert_eq!(
        *counters.completion_order.lock().unwrap(),
        vec!["shot-02".to_string(), "shot-01".to_string()],
        "branches did not run concurrently to out-of-order completion"
    );
    assert!(
        elapsed >= Duration::from_millis(150),
        "shot-01 delay was not honored: {elapsed:?}"
    );
    let artifacts = coordinator.artifacts();
    assert_eq!(
        read_text(artifacts, &branch_outputs[0][0], &project_id, &run_id).await,
        "shot-01-output"
    );
    assert_eq!(
        read_text(artifacts, &branch_outputs[1][0], &project_id, &run_id).await,
        "shot-02-output"
    );
    let expected_hashes: Vec<ContentHash> = branch_outputs
        .iter()
        .flatten()
        .map(|artifact| artifact.hash.clone())
        .collect();
    assert_eq!(
        *counters.received.lock().unwrap(),
        expected_hashes,
        "join order must be declared [shot-01, shot-02], not completion order"
    );
    cleanup(&root);
}

#[tokio::test]
async fn join_gate_rejects_incomplete_and_revision_mismatched_plans() {
    let root = temp_root("gate");
    let (run_id, project_id, short_id) = ids("gate");
    let counters = FixtureCounters::new();
    let (store, artifacts) = open_stores(&root);
    let coordinator = StageExecutionCoordinator::new(store, artifacts);
    let plan = two_shot_plan(
        &run_id,
        &project_id,
        &short_id,
        Revision::new(1),
        counters.shot_executor(&counters.shot_01, Arc::new(AtomicBool::new(false)), 0),
        counters.shot_executor(&counters.shot_02, Arc::new(AtomicBool::new(false)), 0),
    );
    let join = counters.join_executor();

    // Only shot-01 is checkpointed: the gate must refuse the join.
    let first = coordinator
        .execute_branch(&plan, &plan.branches[0])
        .await
        .unwrap();
    assert!(first.is_completed(), "shot-01 should complete: {first:?}");
    assert_eq!(count(&counters.shot_01), 1);
    assert_eq!(count(&counters.shot_02), 0);
    let err = coordinator.try_run_join(&plan, &join).await.unwrap_err();
    match &err {
        WorkflowError::StageExecution(StageExecutionError::JoinBlocked {
            completed_branches,
            pending_or_failed_branches,
            ..
        }) => {
            assert_eq!(*completed_branches, vec![subject("shot-01")]);
            assert_eq!(*pending_or_failed_branches, vec![subject("shot-02")]);
        }
        other => panic!("expected JoinBlocked, got: {other:?}"),
    }
    assert_eq!(
        count(&counters.join),
        0,
        "join executed behind a closed gate"
    );

    // Complete shot-02, then a plan pinned to a different input
    // revision must still be refused: its checkpoints do not match.
    let second = coordinator
        .execute_branch(&plan, &plan.branches[1])
        .await
        .unwrap();
    assert!(second.is_completed(), "shot-02 should complete: {second:?}");
    let mut mismatched = plan.clone();
    mismatched.input_revision = Revision::new(2);
    let err = coordinator
        .try_run_join(&mismatched, &join)
        .await
        .unwrap_err();
    assert!(
        matches!(
            err,
            WorkflowError::StageExecution(StageExecutionError::JoinBlocked { .. })
        ),
        "expected JoinBlocked for mismatched revision, got: {err:?}"
    );
    assert_eq!(count(&counters.join), 0);

    // The matching plan now joins exactly once; replaying the join is
    // idempotent and does not re-run the join body.
    let progress = coordinator.try_run_join(&plan, &join).await.unwrap();
    assert!(matches!(progress, WorkflowProgress::Completed { .. }));
    assert_eq!(count(&counters.join), 1);
    let replay = coordinator.try_run_join(&plan, &join).await.unwrap();
    assert!(matches!(replay, WorkflowProgress::Completed { .. }));
    assert_eq!(count(&counters.join), 1, "join re-executed on replay");
    cleanup(&root);
}
