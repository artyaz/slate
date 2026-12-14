//! SLA-41 scenario tests. Each test records only what the real framework
//! store, journal, and counters observably did; see
//! `docs/architecture/workflow-recovery.md` for the decision record.

use std::path::PathBuf;

use laravel::testing::{MakesConsoleRequests, RunsWorkflows};
use laravel::time::ToSpan;
use laravel::workflow::store::EntryStatus;
use laravel::workflow::Status;
use slate_workflow_recovery_benchmark::{
    build_app, counters, dispatch_claim_state, migrate_app_tables, migrate_workflow_tables,
    provider_executions, provider_outcome, AlwaysFailRender, CrashWindowRender, SingleShotRender,
    TwoShotRender, WaitForDecision,
};

fn fresh_db_path(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("slate41-{tag}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("workflow.sqlite");
    let _ = std::fs::remove_file(&path);
    path
}

fn step_tries(info: &laravel::workflow::RunInfo, name: &str) -> (EntryStatus, u32) {
    let step = info
        .steps()
        .iter()
        .find(|step| step.name() == name)
        .unwrap_or_else(|| panic!("step {name} missing from {:?}", info.steps()));
    (step.status(), step.tries())
}

async fn find_run(
    app: &laravel::Application,
    id: laravel::workflow::RunId,
) -> laravel::workflow::RunInfo {
    app.scope(async move || {
        laravel::workflow::find(id)
            .await
            .unwrap()
            .expect("run persisted")
    })
    .await
}

/// Scenario A: fan out two shot steps, stop the worker after `shot-01` has
/// committed and `shot-02` has failed transiently, restart the worker from
/// the same SQLite file, finish `shot-02`, and join both outputs.
#[test]
fn scenario_a_restart_after_one_success_recovers_and_joins() {
    laravel::testing::__run(async {
        let tag = "scenario-a";
        let db = fresh_db_path(tag);
        let observed = counters(tag);

        // Worker 1: the real start path on the sync queue runs the first
        // advance inline: shot-01 reaches a journaled success, then shot-02
        // fails its first try and the run suspends for its backoff retry.
        let run_id;
        {
            let app1 = build_app(&db, Some("sync"));
            migrate_workflow_tables(&app1).await;
            run_id = app1
                .scope(async || {
                    TwoShotRender {
                        tag: tag.to_string(),
                        fail_shot_02_times: 1,
                    }
                    .start()
                    .await
                    .unwrap()
                })
                .await;

            let info = find_run(&app1, run_id).await;
            assert_eq!(info.status(), Status::Waiting);
            assert_eq!(observed.shot_01(), 1);
            assert_eq!(observed.shot_02(), 1);
            assert_eq!(observed.join(), 0);
            assert_eq!(step_tries(&info, "shot-01"), (EntryStatus::Completed, 1));
            assert_eq!(step_tries(&info, "shot-02"), (EntryStatus::Pending, 1));
            // app1 drops here: the worker is stopped.
        }

        // Worker 2: a brand-new Application over the same SQLite file. The
        // persisted run and journal are intact before anything advances.
        let app2 = build_app(&db, Some("sync"));
        let before = find_run(&app2, run_id).await;
        assert_eq!(before.status(), Status::Waiting);
        assert_eq!(step_tries(&before, "shot-01"), (EntryStatus::Completed, 1));

        // Once the backoff has passed, the framework's own recovery command
        // wakes overdue runs; on the sync queue the advance runs inline.
        app2.travel(2.minutes());
        app2.command("workflow:recover").await.assert_successful();
        let after = find_run(&app2, run_id).await;

        assert_eq!(after.status(), Status::Completed);
        assert_eq!(
            after.output::<String>().unwrap(),
            Some("shot-01-output|shot-02-output".to_string())
        );
        // Replay after restart returned shot-01 from the journal: its body
        // ran exactly once across both workers. shot-02 ran twice (one
        // transient failure, one success) and join ran once, after both.
        assert_eq!(observed.shot_01(), 1);
        assert_eq!(observed.shot_02(), 2);
        assert_eq!(observed.join(), 1);
    });
}

/// Scenario B1: crash after the external effect but before the step result
/// is journaled. The framework re-executes the step body on retry, so the
/// external effect fires twice. The workflow store alone does not prevent
/// this duplicate.
#[test]
fn scenario_b1_crash_window_duplicates_external_effect_without_guard() {
    laravel::testing::__run(async {
        let tag = "scenario-b1";
        let db = fresh_db_path(tag);
        let observed = counters(tag);
        let app = build_app(&db, None);
        migrate_workflow_tables(&app).await;

        let run = app
            .workflow(CrashWindowRender {
                tag: tag.to_string(),
                guarded: false,
                db_path: db.display().to_string(),
            })
            .await;
        assert_eq!(run.info().unwrap().status(), Status::Waiting);
        assert_eq!(observed.external_effects(), 1);

        app.travel(2.minutes());
        run.advance().await;

        run.assert_completed_with("external-output");
        assert_eq!(observed.external_effects(), 2);
    });
}

/// Scenario B2: the same crash window with the protocol from
/// `docs/architecture/ports-and-contracts.md`: a durable SQLite claim
/// (`app_dispatch_claims`, same file as the workflow store) is inserted
/// in phase `dispatched` before the provider call, the mock provider
/// records its real output in its durable ledger
/// (`app_provider_outcomes`) keyed by `request_key`, and the worker
/// crashes before journaling any local output.
///
/// The claim is then read back through fresh connections with the whole
/// `Application` dropped, proving it survives reopening the file (the
/// process-restart analogue). On recovery the retry sees `dispatched`
/// with no local output, surfaces `OutcomeUnknown`, does not re-invoke
/// the provider and does not fabricate an output: it reconciles against
/// the provider ledger by `request_key` and returns the real provider
/// output recovered from that ledger.
#[test]
fn scenario_b2_durable_claim_reconciles_crash_window_after_reopen() {
    laravel::testing::__run(async {
        let tag = "scenario-b2";
        let db = fresh_db_path(tag);
        let observed = counters(tag);
        let request_key = format!("{tag}:external-effect");
        migrate_app_tables(&db);

        // Worker 1: attempt 1 claims `dispatched`, executes the provider
        // once, then crashes before local journaling. The inline (sync)
        // advance fails the step and the run waits for its retry.
        let run_id;
        {
            let app1 = build_app(&db, Some("sync"));
            migrate_workflow_tables(&app1).await;
            run_id = app1
                .scope(async || {
                    CrashWindowRender {
                        tag: tag.to_string(),
                        guarded: true,
                        db_path: db.display().to_string(),
                    }
                    .start()
                    .await
                    .unwrap()
                })
                .await;

            let info = find_run(&app1, run_id).await;
            assert_eq!(info.status(), Status::Waiting);
            assert_eq!(observed.external_effects(), 1);
            assert_eq!(observed.outcome_unknown_seen(), 0);
            // The crash-window state, read through a fresh connection.
            assert_eq!(
                dispatch_claim_state(&db, &request_key),
                Some(("dispatched".to_string(), None))
            );
            assert_eq!(provider_executions(&db, &request_key), 1);
            // app1 drops here: the worker (and its connections) are gone.
        }

        // Reopen proof: brand-new connections to the same file still see
        // the dispatched claim with no local output, and the provider
        // ledger still holds the one real output. Nothing was fabricated
        // locally: `local_output` is still NULL.
        let real_output = provider_outcome(&db, &request_key).expect("provider executed once");
        assert!(real_output.starts_with("provider-output-1-for-"));
        assert_ne!(real_output, "cached-output");
        assert_eq!(
            dispatch_claim_state(&db, &request_key),
            Some(("dispatched".to_string(), None))
        );
        assert_eq!(provider_executions(&db, &request_key), 1);

        // Worker 2: a fresh Application on the same file. Recovery wakes
        // the overdue run; the retry surfaces OutcomeUnknown, reconciles
        // against the ledger, and completes with the real output.
        let app2 = build_app(&db, Some("sync"));
        app2.travel(2.minutes());
        app2.command("workflow:recover").await.assert_successful();

        let after = find_run(&app2, run_id).await;
        assert_eq!(after.status(), Status::Completed);
        assert_eq!(after.output::<String>().unwrap(), Some(real_output.clone()));
        // No second execution, no fabrication: the output is exactly the
        // provider's recorded one, the provider ran once in total (in
        // the counter and in its durable ledger), and the retry passed
        // through OutcomeUnknown reconciliation exactly once.
        assert_eq!(observed.external_effects(), 1);
        assert_eq!(provider_executions(&db, &request_key), 1);
        assert_eq!(observed.outcome_unknown_seen(), 1);
        assert_eq!(observed.reconciliations(), 1);
        // Reconciliation journaled the recovered output into the claim.
        assert_eq!(
            dispatch_claim_state(&db, &request_key),
            Some(("completed".to_string(), Some(real_output)))
        );
    });
}

/// Scenario B3: the framework's own duplicate-start fence. Two starts with
/// the same `unique` key while the first run is unfinished save one run;
/// the second start reports the existing run's ID.
#[test]
fn scenario_b3_unique_start_deduplicates_unfinished_run() {
    laravel::testing::__run(async {
        let tag = "scenario-b3";
        let db = fresh_db_path(tag);
        let app = build_app(&db, Some("sync"));
        migrate_workflow_tables(&app).await;
        let key = format!("{tag}-decision-run");

        let (first, second, run_id) = app
            .scope(async || {
                let first = WaitForDecision {
                    tag: tag.to_string(),
                }
                .start()
                .unique(key.clone())
                .await
                .unwrap();
                let second = WaitForDecision {
                    tag: tag.to_string(),
                }
                .start()
                .unique(key)
                .await
                .unwrap();
                (first, second, first.id())
            })
            .await;

        assert!(matches!(first, laravel::workflow::Started::New(_)));
        assert!(matches!(second, laravel::workflow::Started::Existing(id) if id == run_id));

        let waiting = find_run(&app, run_id).await;
        assert_eq!(waiting.status(), Status::Waiting);

        app.scope(async || {
            laravel::workflow::resume(format!("{tag}-decision"), "approved".to_string())
                .await
                .unwrap();
        })
        .await;

        let done = find_run(&app, run_id).await;
        assert_eq!(done.status(), Status::Completed);
        assert_eq!(
            done.output::<String>().unwrap(),
            Some("decision-output".to_string())
        );
    });
}

/// Scenario C1: `shot-02` fails twice and succeeds on its third (final)
/// try under `tries(3)`; the run then completes and joins in order.
#[test]
fn scenario_c1_bounded_retry_succeeds_on_last_try() {
    laravel::testing::__run(async {
        let tag = "scenario-c1";
        let db = fresh_db_path(tag);
        let observed = counters(tag);
        let app = build_app(&db, None);
        migrate_workflow_tables(&app).await;

        let run = app
            .workflow(TwoShotRender {
                tag: tag.to_string(),
                fail_shot_02_times: 2,
            })
            .await;
        assert_eq!(run.info().unwrap().status(), Status::Waiting);
        assert_eq!(observed.shot_02(), 1);

        app.travel(2.minutes());
        run.advance().await;
        assert_eq!(run.info().unwrap().status(), Status::Waiting);
        assert_eq!(observed.shot_02(), 2);

        app.travel(2.minutes());
        run.advance().await;

        run.assert_completed_with("shot-01-output|shot-02-output");
        assert_eq!(observed.shot_01(), 1);
        assert_eq!(observed.shot_02(), 3);
        assert_eq!(
            step_tries(&run.info().unwrap(), "shot-02"),
            (EntryStatus::Completed, 3)
        );
    });
}

/// Scenario C2: a step that always fails exhausts `tries(2)`; the run ends
/// `Failed` and is not advanced again.
#[test]
fn scenario_c2_retry_ceiling_fails_the_run() {
    laravel::testing::__run(async {
        let tag = "scenario-c2";
        let db = fresh_db_path(tag);
        let observed = counters(tag);
        let app = build_app(&db, None);
        migrate_workflow_tables(&app).await;

        let run = app
            .workflow(AlwaysFailRender {
                tag: tag.to_string(),
            })
            .await;
        assert_eq!(run.info().unwrap().status(), Status::Waiting);
        assert_eq!(
            step_tries(&run.info().unwrap(), "doomed"),
            (EntryStatus::Pending, 1)
        );

        app.travel(2.minutes());
        run.advance().await;

        run.assert_failed();
        assert_eq!(observed.single_render(), 2);
        assert_eq!(
            step_tries(&run.info().unwrap(), "doomed"),
            (EntryStatus::Failed, 2)
        );
        assert!(run.info().unwrap().error().unwrap().contains("doomed"));
    });
}

/// Scenario C3: two independent shot runs finish out of timeline order
/// (`shot-02` completes first). The join keys outputs by shot and emits
/// timeline order, independent of completion order.
#[test]
fn scenario_c3_join_is_timeline_ordered_when_shot_02_finishes_first() {
    laravel::testing::__run(async {
        let tag = "scenario-c3";
        let db = fresh_db_path(tag);
        let app = build_app(&db, None);
        migrate_workflow_tables(&app).await;

        let mut completion_order: Vec<String> = Vec::new();
        let mut outputs: Vec<(String, String)> = Vec::new();

        // shot-02 is started and completed before shot-01.
        for shot_id in ["shot-02", "shot-01"] {
            let run = app
                .workflow(SingleShotRender {
                    tag: tag.to_string(),
                    shot_id: shot_id.to_string(),
                })
                .await;
            run.assert_completed();
            let info = run.info().unwrap();
            let output = info.output::<String>().unwrap().unwrap();
            completion_order.push(shot_id.to_string());
            outputs.push((shot_id.to_string(), output));
        }

        assert_eq!(completion_order, ["shot-02", "shot-01"]);

        // Join: order by timeline position (shot_id), never by completion.
        outputs.sort_by(|a, b| a.0.cmp(&b.0));
        let joined: Vec<String> = outputs.into_iter().map(|(_, output)| output).collect();
        assert_eq!(joined, ["shot-01-output", "shot-02-output"]);
    });
}
