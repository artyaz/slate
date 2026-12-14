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
    // revision must still be refused: the stored run pins revision 1
    // as its short revision, so the mismatched plan is rejected at
    // run reuse before the gate is even consulted.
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
        matches!(&err, WorkflowError::Message(msg) if msg.contains("short_revision")),
        "expected short_revision pin rejection for mismatched revision, got: {err:?}"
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

/// Finding (SLA-66 pass 1): a join checkpoint must only replay for the
/// exact branch plan + branch outputs that produced it. Identical
/// replay reuses it with 0 extra join calls; reversing branch order
/// (same run/join_stage/input_revision) must re-execute the join.
#[tokio::test]
async fn join_replay_binds_exact_branch_plan_and_outputs() {
    let root = temp_root("joinbind");
    let (run_id, project_id, short_id) = ids("joinbind");
    let counters = FixtureCounters::new();
    let (store, artifacts) = open_stores(&root);
    let coordinator = StageExecutionCoordinator::new(store, artifacts);
    let revision = Revision::new(1);
    let no_stop = || Arc::new(AtomicBool::new(false)) as Arc<AtomicBool>;
    let plan = two_shot_plan(
        &run_id,
        &project_id,
        &short_id,
        revision,
        counters.shot_executor(&counters.shot_01, no_stop(), 0),
        counters.shot_executor(&counters.shot_02, no_stop(), 0),
    );
    let join = counters.join_executor();
    let first = coordinator.run_workflow(&plan, &join).await.unwrap();
    let WorkflowProgress::Completed {
        branch_outputs,
        join_output_refs: first_join_refs,
    } = &first
    else {
        panic!("expected Completed, got: {first:?}");
    };
    assert_eq!(count(&counters.join), 1);

    // Digest/key helpers: identical inputs are stable, reversed
    // branch order (plan and outputs together) changes the digest.
    let digest = join_inputs_digest(&plan, branch_outputs);
    assert_eq!(digest, join_inputs_digest(&plan, branch_outputs));
    let mut reversed_outputs = branch_outputs.clone();
    reversed_outputs.reverse();
    let mut reversed_plan = plan.clone();
    reversed_plan.branches.reverse();
    assert_ne!(
        digest,
        join_inputs_digest(&reversed_plan, &reversed_outputs),
        "reversed branch order must change the join inputs digest"
    );
    assert_ne!(
        join_request_key_for_plan(&plan, branch_outputs).unwrap(),
        join_request_key_for_plan(&reversed_plan, &reversed_outputs).unwrap()
    );

    // (a) Identical replay: 0 extra join executions, same join ref.
    let replay = coordinator.try_run_join(&plan, &join).await.unwrap();
    assert_eq!(count(&counters.join), 1, "identical replay re-ran the join");
    match &replay {
        WorkflowProgress::Completed {
            join_output_refs, ..
        } => assert_eq!(*join_output_refs, *first_join_refs),
        other => panic!("expected Completed replay, got: {other:?}"),
    }

    // (b) Same (run_id, join_stage, input_revision), reversed branch
    // order: the stale join artifact must NOT be reused.
    let reversed = coordinator
        .try_run_join(&reversed_plan, &join)
        .await
        .unwrap();
    assert_eq!(
        count(&counters.join),
        2,
        "join reused stale checkpoint for a changed branch order"
    );
    let WorkflowProgress::Completed {
        branch_outputs: reversed_seen,
        join_output_refs: second_join_refs,
    } = &reversed
    else {
        panic!("expected Completed for reversed plan, got: {reversed:?}");
    };
    assert_ne!(
        *second_join_refs, *first_join_refs,
        "changed branch order returned the stale join artifact"
    );
    // Join received outputs in the reversed declared order.
    let expected_reversed: Vec<ContentHash> = reversed_seen
        .iter()
        .flatten()
        .map(|artifact| artifact.hash.clone())
        .collect();
    assert_eq!(*counters.received.lock().unwrap(), expected_reversed);
    let mut expected_original = expected_reversed.clone();
    expected_original.reverse();
    assert_ne!(expected_reversed, expected_original);

    // Replaying the reversed plan identically now reuses its join.
    let replay2 = coordinator
        .try_run_join(&reversed_plan, &join)
        .await
        .unwrap();
    assert_eq!(
        count(&counters.join),
        2,
        "identical reversed replay re-ran the join"
    );
    match &replay2 {
        WorkflowProgress::Completed {
            join_output_refs, ..
        } => assert_eq!(*join_output_refs, *second_join_refs),
        other => panic!("expected Completed replay, got: {other:?}"),
    }
    cleanup(&root);
}

/// Finding (SLA-66 pass 1): branches colliding with the join
/// checkpoint identity are rejected by plan validation.
#[tokio::test]
async fn branch_colliding_with_join_checkpoint_is_rejected() {
    let root = temp_root("joincol");
    let (run_id, project_id, short_id) = ids("joincol");
    let counters = FixtureCounters::new();
    let (store, artifacts) = open_stores(&root);
    let coordinator = StageExecutionCoordinator::new(store, artifacts);
    let join = counters.join_executor();
    let exec =
        |c: &Arc<AtomicUsize>| counters.shot_executor(c, Arc::new(AtomicBool::new(false)), 0);

    // Branch stage == join_stage (any subject) collides.
    let bad_stage = BranchPlan::new(
        run_id.clone(),
        project_id.clone(),
        short_id.clone(),
        Revision::new(1),
        vec![BranchSpec::new(
            stage("join-assemble"),
            subject("shot-01"),
            exec(&counters.shot_01),
        )],
        stage("join-assemble"),
    );
    let err = coordinator
        .try_run_join(&bad_stage, &join)
        .await
        .unwrap_err();
    assert!(
        matches!(
            err,
            WorkflowError::StageExecution(StageExecutionError::InvalidPlan { .. })
        ),
        "expected InvalidPlan for join-stage branch, got: {err:?}"
    );
    assert!(
        err.to_string().contains("reserved for the join"),
        "error must explain the collision: {err}"
    );

    // Branch subject == reserved join subject collides even on a
    // different stage.
    let reserved = join_subject(&stage("join-assemble")).unwrap();
    let bad_subject = BranchPlan::new(
        run_id.clone(),
        project_id.clone(),
        short_id.clone(),
        Revision::new(1),
        vec![BranchSpec::new(
            stage("shot-render"),
            reserved,
            exec(&counters.shot_01),
        )],
        stage("join-assemble"),
    );
    let err = coordinator
        .try_run_join(&bad_subject, &join)
        .await
        .unwrap_err();
    assert!(
        matches!(
            err,
            WorkflowError::StageExecution(StageExecutionError::InvalidPlan { .. })
        ),
        "expected InvalidPlan for join-subject branch, got: {err:?}"
    );
    assert!(
        err.to_string().contains("join checkpoint subject"),
        "error must explain the collision: {err}"
    );
    assert_eq!(count(&counters.join), 0);
    cleanup(&root);
}

struct PanickingExecutor;

impl BranchExecutor for PanickingExecutor {
    fn execute<'a>(
        &'a self,
        _ctx: BranchContext,
    ) -> Pin<Box<dyn Future<Output = Result<BranchOutput, BranchError>> + Send + 'a>> {
        Box::pin(async move { panic!("branch executor boom") })
    }
}

/// Finding (SLA-66 pass 1): a panicking branch task must surface as a
/// clean `Err(WorkflowError::Message(..))`, never an OOB panic while
/// indexing outcomes.
#[tokio::test]
async fn panicking_branch_returns_clean_error() {
    let root = temp_root("panic");
    let (run_id, project_id, short_id) = ids("panic");
    let counters = FixtureCounters::new();
    let (store, artifacts) = open_stores(&root);
    let coordinator = StageExecutionCoordinator::new(store, artifacts);
    let plan = BranchPlan::new(
        run_id.clone(),
        project_id.clone(),
        short_id.clone(),
        Revision::new(1),
        vec![
            BranchSpec::new(
                stage("shot-render"),
                subject("shot-01"),
                Arc::new(PanickingExecutor),
            ),
            BranchSpec::new(
                stage("shot-render"),
                subject("shot-02"),
                counters.shot_executor(&counters.shot_02, Arc::new(AtomicBool::new(false)), 0),
            ),
        ],
        stage("join-assemble"),
    );
    let join = counters.join_executor();
    let err = coordinator.run_workflow(&plan, &join).await.unwrap_err();
    assert!(
        matches!(&err, WorkflowError::Message(msg) if msg.contains("branch task failed")),
        "expected clean Message error from panicking branch, got: {err:?}"
    );
    assert_eq!(
        count(&counters.join),
        0,
        "join ran behind a panicked branch"
    );
    cleanup(&root);
}

/// Fake store simulating a lost `create_run` race: the run is absent
/// on first load, `create_run` reports `Conflict`, and the winning
/// record (different project) appears on reload.
#[derive(Clone)]
struct RacingStore {
    winner: Arc<Mutex<Option<RunRecord>>>,
    winner_project: ProjectId,
    winner_short: Option<ShortId>,
}

impl RacingStore {
    fn conflict_err() -> RunStoreError {
        RunStoreError::Conflict {
            expected: Revision::new(0),
            actual: Revision::new(1),
        }
    }
    fn not_found(run_id: &RunId) -> RunStoreError {
        RunStoreError::NotFound {
            run_id: run_id.clone(),
        }
    }
}

impl RunStore for RacingStore {
    async fn create_run(&self, run: NewRun) -> Result<RunRecord, RunStoreError> {
        let mut slot = self.winner.lock().unwrap();
        if slot.is_none() {
            *slot = Some(RunRecord::new(
                run.run_id.clone(),
                self.winner_project.clone(),
                self.winner_short
                    .clone()
                    .unwrap_or_else(|| run.short_id.clone()),
                run.short_revision,
                run.pinned_directory_revision,
                Revision::new(1),
                StageStatus::Pending,
                RunLifecycle::Active,
                run.pinned_skill_refs.clone(),
                run.policy_ref.clone(),
            ));
        }
        Err(Self::conflict_err())
    }
    async fn load_run(&self, run_id: &RunId) -> Result<RunRecord, RunStoreError> {
        match &*self.winner.lock().unwrap() {
            Some(record) if record.run_id() == run_id => Ok(record.clone()),
            _ => Err(Self::not_found(run_id)),
        }
    }
    async fn transition_run_lifecycle(
        &self,
        _run_id: &RunId,
        _expected_rev: Revision,
        _new_lifecycle: RunLifecycle,
    ) -> Result<RunRecord, RunStoreError> {
        Err(Self::conflict_err())
    }
    async fn commit_checkpoint(
        &self,
        _commit: CheckpointCommit,
    ) -> Result<CommittedCheckpoint, RunStoreError> {
        Err(Self::conflict_err())
    }
    async fn load_checkpoint(
        &self,
        _run_id: &RunId,
        _stage: &StageId,
        _subject: &SubjectKey,
    ) -> Result<Option<Checkpoint>, RunStoreError> {
        Ok(None)
    }
    async fn try_claim_dispatch(
        &self,
        _ownership: &RequestOwnership,
        _key: &RequestKey,
        _attempt_id: AttemptId,
        _owner: WorkerId,
        _lease_ttl_secs: u64,
    ) -> Result<DispatchClaim, RunStoreError> {
        Err(Self::conflict_err())
    }
    async fn record_attempt(
        &self,
        _lease: &DispatchLease,
        _attempt: AttemptRecord,
    ) -> Result<AttemptRecord, RunStoreError> {
        Err(Self::conflict_err())
    }
    async fn mark_dispatched(&self, _lease: &DispatchLease) -> Result<(), RunStoreError> {
        Err(Self::conflict_err())
    }
    async fn release_undispatched_claim(
        &self,
        _lease: &DispatchLease,
    ) -> Result<(), RunStoreError> {
        Ok(())
    }
    async fn update_attempt(
        &self,
        _lease: &DispatchLease,
        _outcome: AttemptOutcome,
    ) -> Result<AttemptRecord, RunStoreError> {
        Err(Self::conflict_err())
    }
    async fn reconcile_unknown_attempt(
        &self,
        _key: &RequestKey,
        _attempt_id: &AttemptId,
        _resolution: ReconciliationResolution,
    ) -> Result<ReconciliationRecord, RunStoreError> {
        Err(Self::conflict_err())
    }
    async fn list_attempts(
        &self,
        _run_id: &RunId,
        _request_key: &RequestKey,
    ) -> Result<Vec<AttemptRecord>, RunStoreError> {
        Ok(Vec::new())
    }
    async fn reserve_spend(
        &self,
        _lease: &DispatchLease,
        _reservation: NewSpendReservation,
    ) -> Result<SpendReservation, RunStoreError> {
        Err(Self::conflict_err())
    }
    async fn settle_spend(
        &self,
        _reservation_id: &str,
        _settlement: SpendSettlement,
    ) -> Result<SpendReservation, RunStoreError> {
        Err(Self::conflict_err())
    }
    async fn load_reservation(
        &self,
        _attempt_id: &AttemptId,
    ) -> Result<Option<SpendReservation>, RunStoreError> {
        Ok(None)
    }
}

/// Finding (SLA-66 pass 1): when a concurrent creator wins the
/// `create_run` race with a different `project_id`, the loser must
/// reject the winner's run instead of reusing it unchecked.
#[tokio::test]
async fn concurrent_create_conflict_enforces_project_ownership() {
    let root = temp_root("race");
    let (run_id, project_id, short_id) = ids("race");
    let winner_project = ProjectId::new("project-sla66-other-winner".to_string()).unwrap();
    let counters = FixtureCounters::new();
    let artifacts = LocalArtifactStore::new(root.join("artifacts")).unwrap();
    let store = RacingStore {
        winner: Arc::new(Mutex::new(None)),
        winner_project: winner_project.clone(),
        winner_short: None,
    };
    let coordinator = StageExecutionCoordinator::new(store, artifacts);
    let plan = two_shot_plan(
        &run_id,
        &project_id,
        &short_id,
        Revision::new(1),
        counters.shot_executor(&counters.shot_01, Arc::new(AtomicBool::new(false)), 0),
        counters.shot_executor(&counters.shot_02, Arc::new(AtomicBool::new(false)), 0),
    );
    let err = coordinator
        .execute_branch(&plan, &plan.branches[0])
        .await
        .unwrap_err();
    assert!(
        matches!(&err, WorkflowError::Message(msg) if msg.contains("belongs to project")),
        "cross-project race winner must be rejected, got: {err:?}"
    );
    assert!(
        err.to_string().contains(winner_project.as_str()),
        "error must name the winner project: {err}"
    );
    assert_eq!(
        count(&counters.shot_01),
        0,
        "branch executed under a foreign-project run"
    );
    cleanup(&root);
}

/// Finding (SLA-66 pass 2): reusing an existing `run_id` with a
/// mismatched short pin or input revision must be rejected cleanly
/// on the normal load path, without executing the branch.
#[tokio::test]
async fn existing_run_pin_mismatches_are_rejected() {
    let root = temp_root("pins");
    let (run_id, project_id, short_id) = ids("pins");
    let counters = FixtureCounters::new();
    let (store, artifacts) = open_stores(&root);
    let coordinator = StageExecutionCoordinator::new(store, artifacts);
    let no_stop = || Arc::new(AtomicBool::new(false)) as Arc<AtomicBool>;
    let plan = two_shot_plan(
        &run_id,
        &project_id,
        &short_id,
        Revision::new(1),
        counters.shot_executor(&counters.shot_01, no_stop(), 0),
        counters.shot_executor(&counters.shot_02, no_stop(), 0),
    );
    let first = coordinator
        .execute_branch(&plan, &plan.branches[0])
        .await
        .unwrap();
    assert!(first.is_completed());
    assert_eq!(count(&counters.shot_01), 1);

    // Same run_id + project, different short: rejected, no execution.
    let mut wrong_short = plan.clone();
    wrong_short.short_id = ShortId::new("short-sla66-other".to_string()).unwrap();
    let err = coordinator
        .execute_branch(&wrong_short, &wrong_short.branches[0])
        .await
        .unwrap_err();
    assert!(
        matches!(&err, WorkflowError::Message(msg) if msg.contains("belongs to short")),
        "mismatched short_id must be rejected, got: {err:?}"
    );
    assert_eq!(
        count(&counters.shot_01),
        1,
        "branch ran under a foreign short"
    );

    // Same run_id + project + short, different input revision:
    // rejected against the stored short_revision pin, no execution.
    let mut wrong_revision = plan.clone();
    wrong_revision.input_revision = Revision::new(2);
    let err = coordinator
        .execute_branch(&wrong_revision, &wrong_revision.branches[0])
        .await
        .unwrap_err();
    assert!(
        matches!(&err, WorkflowError::Message(msg) if msg.contains("short_revision")),
        "mismatched input_revision must be rejected, got: {err:?}"
    );
    assert_eq!(
        count(&counters.shot_01),
        1,
        "branch ran under a mismatched input revision"
    );
    cleanup(&root);
}

/// Finding (SLA-66 pass 2): the `Conflict` reload path enforces the
/// same short pin as the normal load path.
#[tokio::test]
async fn concurrent_create_conflict_enforces_short_ownership() {
    let root = temp_root("raceshort");
    let (run_id, project_id, short_id) = ids("raceshort");
    let winner_short = ShortId::new("short-sla66-other-winner".to_string()).unwrap();
    let counters = FixtureCounters::new();
    let artifacts = LocalArtifactStore::new(root.join("artifacts")).unwrap();
    let store = RacingStore {
        winner: Arc::new(Mutex::new(None)),
        winner_project: project_id.clone(),
        winner_short: Some(winner_short.clone()),
    };
    let coordinator = StageExecutionCoordinator::new(store, artifacts);
    let plan = two_shot_plan(
        &run_id,
        &project_id,
        &short_id,
        Revision::new(1),
        counters.shot_executor(&counters.shot_01, Arc::new(AtomicBool::new(false)), 0),
        counters.shot_executor(&counters.shot_02, Arc::new(AtomicBool::new(false)), 0),
    );
    let err = coordinator
        .execute_branch(&plan, &plan.branches[0])
        .await
        .unwrap_err();
    assert!(
        matches!(&err, WorkflowError::Message(msg) if msg.contains("belongs to short")),
        "race winner with a different short must be rejected, got: {err:?}"
    );
    assert!(
        err.to_string().contains(winner_short.as_str()),
        "error must name the winner short: {err}"
    );
    assert_eq!(count(&counters.shot_01), 0);
    cleanup(&root);
}

/// Finding (SLA-66 pass 2): `execute_branch` rejects branch specs
/// that are not declared in the plan — undeclared, mutated subject,
/// or mutated executor — with zero executor calls and zero
/// checkpoints written.
#[tokio::test]
async fn undeclared_or_mutated_branch_spec_is_rejected() {
    let root = temp_root("undeclared");
    let (run_id, project_id, short_id) = ids("undeclared");
    let counters = FixtureCounters::new();
    let (store, artifacts) = open_stores(&root);
    let coordinator = StageExecutionCoordinator::new(store, artifacts);
    let plan = BranchPlan::new(
        run_id.clone(),
        project_id.clone(),
        short_id.clone(),
        Revision::new(1),
        vec![BranchSpec::new(
            stage("shot-render"),
            subject("shot-01"),
            counters.shot_executor(&counters.shot_01, Arc::new(AtomicBool::new(false)), 0),
        )],
        stage("join-assemble"),
    );

    // Undeclared branch: publish/final is not in the plan.
    let undeclared_executions = Arc::new(AtomicUsize::new(0));
    let undeclared = BranchSpec::new(
        stage("publish"),
        subject("final"),
        counters.shot_executor(&undeclared_executions, Arc::new(AtomicBool::new(false)), 0),
    );
    let err = coordinator
        .execute_branch(&plan, &undeclared)
        .await
        .unwrap_err();
    assert!(
        matches!(
            &err,
            WorkflowError::StageExecution(StageExecutionError::InvalidPlan { .. })
        ),
        "expected InvalidPlan for undeclared spec, got: {err:?}"
    );
    assert!(
        err.to_string().contains("not declared"),
        "error must explain the spec is undeclared: {err}"
    );

    // Mutated subject on an otherwise declared spec.
    let mut mutated_subject = plan.branches[0].clone();
    mutated_subject.subject = subject("shot-99");
    let err = coordinator
        .execute_branch(&plan, &mutated_subject)
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("not declared"),
        "mutated subject must be rejected as undeclared: {err}"
    );

    // Same stage/subject but a different executor instance.
    let mutated_executor = BranchSpec::new(
        stage("shot-render"),
        subject("shot-01"),
        counters.shot_executor(&undeclared_executions, Arc::new(AtomicBool::new(false)), 0),
    );
    let err = coordinator
        .execute_branch(&plan, &mutated_executor)
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("not declared"),
        "mutated executor must be rejected as undeclared: {err}"
    );

    assert_eq!(count(&counters.shot_01), 0, "declared executor ran");
    assert_eq!(count(&undeclared_executions), 0, "foreign executor ran");
    let store = coordinator.run_store();
    for (stage_id, subject_key) in [
        (stage("publish"), subject("final")),
        (stage("shot-render"), subject("shot-99")),
        (stage("shot-render"), subject("shot-01")),
    ] {
        let checkpoint = store
            .load_checkpoint(&run_id, &stage_id, &subject_key)
            .await
            .unwrap();
        assert!(
            checkpoint.is_none(),
            "checkpoint written for rejected spec {stage_id}:{subject_key}"
        );
    }
    cleanup(&root);
}

/// Store wrapper that pauses the run (Active -> ResumableStop) the
/// first time `mark_dispatched` is attempted, simulating a pause
/// landing after claim preparation but before dispatch.
struct PauseOnDispatchStore {
    inner: LocalRunStore,
    pause_once: Arc<AtomicBool>,
}

impl RunStore for PauseOnDispatchStore {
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
        if self.pause_once.swap(false, Ordering::SeqCst) {
            let record = self.inner.load_run(&lease.ownership.run_id).await?;
            self.inner
                .transition_run_lifecycle(
                    &lease.ownership.run_id,
                    record.revision(),
                    RunLifecycle::ResumableStop,
                )
                .await?;
        }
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
        self.inner.reserve_spend(lease, reservation).await
    }
    async fn settle_spend(
        &self,
        reservation_id: &str,
        settlement: SpendSettlement,
    ) -> Result<SpendReservation, RunStoreError> {
        self.inner.settle_spend(reservation_id, settlement).await
    }
    async fn load_reservation(
        &self,
        attempt_id: &AttemptId,
    ) -> Result<Option<SpendReservation>, RunStoreError> {
        self.inner.load_reservation(attempt_id).await
    }
}

/// Finding (SLA-66 pass 2): when the run pauses between claim
/// preparation and `mark_dispatched`, the undispatched claim and
/// its spend reservation are released immediately, so resuming runs
/// the branch instead of hitting a stranded `AlreadyInFlight`.
#[tokio::test]
async fn pause_before_dispatch_releases_undispatched_claim() {
    let root = temp_root("pause");
    let (run_id, project_id, short_id) = ids("pause");
    let counters = FixtureCounters::new();
    let (inner, artifacts) = open_stores(&root);
    let store = PauseOnDispatchStore {
        inner,
        pause_once: Arc::new(AtomicBool::new(true)),
    };
    let coordinator = StageExecutionCoordinator::new(store, artifacts);
    let plan = two_shot_plan(
        &run_id,
        &project_id,
        &short_id,
        Revision::new(1),
        counters.shot_executor(&counters.shot_01, Arc::new(AtomicBool::new(false)), 0),
        counters.shot_executor(&counters.shot_02, Arc::new(AtomicBool::new(false)), 0),
    );

    let err = coordinator
        .execute_branch(&plan, &plan.branches[0])
        .await
        .unwrap_err();
    assert!(
        matches!(
            &err,
            WorkflowError::RunStore(RunStoreError::RunNotDispatchable {
                state: RunLifecycle::ResumableStop,
                ..
            })
        ),
        "expected RunNotDispatchable from the paused dispatch, got: {err:?}"
    );
    assert_eq!(count(&counters.shot_01), 0, "branch body ran while paused");

    // The Preparing claim was released and its reservation is no
    // longer stranded in Reserved.
    let request_key = branch_request_key(
        &run_id,
        &stage("shot-render"),
        &subject("shot-01"),
        Revision::new(1),
    )
    .unwrap();
    let store = coordinator.run_store();
    let attempts = store.list_attempts(&run_id, &request_key).await.unwrap();
    assert_eq!(attempts.len(), 1, "expected the one prepared attempt");
    let reservation = store
        .load_reservation(&attempts[0].attempt_id)
        .await
        .unwrap()
        .expect("prepared attempt must carry a reservation");
    assert_ne!(
        reservation.state,
        ReservationState::Reserved,
        "undispatched spend reservation was stranded in Reserved"
    );

    // Resume the run: the branch now executes cleanly instead of
    // returning Pending/AlreadyInFlight behind a stranded claim.
    let record = store.load_run(&run_id).await.unwrap();
    store
        .transition_run_lifecycle(&run_id, record.revision(), RunLifecycle::Active)
        .await
        .unwrap();
    let outcome = coordinator
        .execute_branch(&plan, &plan.branches[0])
        .await
        .unwrap();
    assert!(
        outcome.is_completed(),
        "branch must complete after resume, got: {outcome:?}"
    );
    assert_eq!(count(&counters.shot_01), 1);
    cleanup(&root);
}
