//! SLA-41 scenario tests. Each test records only what the real framework
//! store, journal, and counters observably did; see
//! `docs/architecture/workflow-recovery.md` for the decision record.

use std::path::PathBuf;

use laravel::testing::{MakesConsoleRequests, RunsWorkflows};
use laravel::time::ToSpan;
use laravel::workflow::store::EntryStatus;
use laravel::workflow::Status;
use slate_workflow_recovery_benchmark::{
    build_app, counters, migrate_workflow_tables, AlwaysFailRender, CrashWindowRender,
    SingleShotRender, TwoShotRender, WaitForDecision,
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

/// Scenario B2: the same crash window with an application-level durable
/// claim taken before the effect (the harness stand-in for Slate's SQLite
/// `RequestKey` claim). The retry replays the step body, sees the claim,
/// and returns the cached output without repeating the effect.
#[test]
fn scenario_b2_durable_claim_fences_crash_window_duplicate() {
    laravel::testing::__run(async {
        let tag = "scenario-b2";
        let db = fresh_db_path(tag);
        let observed = counters(tag);
        let app = build_app(&db, None);
        migrate_workflow_tables(&app).await;

        let run = app
            .workflow(CrashWindowRender {
                tag: tag.to_string(),
                guarded: true,
            })
            .await;
        assert_eq!(run.info().unwrap().status(), Status::Waiting);
        assert_eq!(observed.external_effects(), 1);

        app.travel(2.minutes());
        run.advance().await;

        run.assert_completed_with("cached-output");
        assert_eq!(observed.external_effects(), 1);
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
