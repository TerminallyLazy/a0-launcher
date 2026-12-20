use super::super::engine::tests::{fixture, reply};
use super::*;

const REPO: &str = "org/name";
const ACTIVE: &str = "a0-svc-active__org-name";
const OLD: &str = "a0-svc-retained__org-name__20260901T143011Z__v1";
const NEXT: &str = "a0-svc-retained__org-name__20260801T111111Z__v0";

fn row(id: &str, name: &str, state: &str) -> Value {
    json!({"containerId":id,"containerName":name,"state":state,"isBackendImage":true})
}

#[test]
fn require_ack_before_queuing_any_switch() {
    for action in ["activateRetainedInstance", "updateToLatest"] {
        for value in [json!(null), json!(true), json!("yes")] {
            assert!(
                Intent::parse(action, &json!({"containerId":"ab","dataLossAck":value})).is_err()
            );
        }
        for value in ["has_backup", "proceed_without_backup"] {
            assert!(
                Intent::parse(action, &json!({"containerId":"ab","dataLossAck":value})).is_ok()
            );
        }
    }
    assert!(Intent::parse("deleteRetainedInstance", &json!({"containerId":"x/y"})).is_err());
}

#[test]
fn pruning_protects_the_previous_instance_and_only_accepts_our_backend() {
    let mut foreign = row("dd", NEXT, "exited");
    foreign["isBackendImage"] = false.into();
    let rows = json!([
        row("aa", ACTIVE, "running"),
        row("bb", OLD, "exited"),
        row("cc", NEXT, "exited"),
        foreign,
        row(
            "ee",
            "a0-svc-retained__org-other__20260101T000000Z__v1",
            "exited"
        ),
        row("ff", "a0-svc-retained__org-name__invalid__tag", "exited"),
    ]);
    assert_eq!(
        expired(REPO, &rows, &json!({"keepCount":0}), ""),
        vec!["cc"]
    );
    assert_eq!(
        expired(REPO, &rows, &json!({"keepCount":0}), "cc"),
        vec!["bb"]
    );
    assert!(expired(REPO, &rows, &json!({"keepCount":2}), "").is_empty());
    for id in ["aa", "dd", "ee", "ff"] {
        assert!(selected(&rows, REPO, id).is_err());
    }
    let label = "a0-svc-retained__org-name__dev__20260301T010101Z__beta__2";
    assert_eq!(
        retained("org/name__dev", &row("00", label, "exited")).unwrap()["versionTag"],
        "beta__2"
    );
}

#[tokio::test]
async fn failed_rollback_frees_the_active_name_before_restoring_the_previous_instance() {
    let (engine, server) = fixture().await;
    let rows = json!([row("aa", ACTIVE, "running"), row("bb", NEXT, "exited")]);
    let run = async {
        let mut swap = Switch::new(&engine, REPO, &rows);
        swap.park(OLD).await.unwrap();
        assert!(swap.promote(&rows[1]).await.is_err());
        assert!(swap.undo().await);
    };
    let daemon = async {
        for (request, status) in [
            ("POST /containers/aa/stop?t=10".to_string(), 204),
            (format!("POST /containers/aa/rename?name={OLD}"), 204),
            (format!("POST /containers/bb/rename?name={ACTIVE}"), 204),
            ("POST /containers/bb/start".to_string(), 500),
            ("POST /containers/bb/stop?t=10".to_string(), 304),
            (format!("POST /containers/bb/rename?name={NEXT}"), 204),
            (format!("POST /containers/aa/rename?name={ACTIVE}"), 204),
            ("POST /containers/aa/start".to_string(), 204),
        ] {
            reply(&server, &request, status, b"").await;
        }
    };
    tokio::join!(run, daemon);
}

#[tokio::test]
async fn failed_retention_rename_restarts_the_stopped_instance() {
    let (engine, server) = fixture().await;
    let rows = json!([row("aa", ACTIVE, "running")]);
    let run = async {
        let mut swap = Switch::new(&engine, REPO, &rows);
        assert!(swap.park(OLD).await.is_err());
        assert!(swap.undo().await);
    };
    let daemon = async {
        reply(&server, "POST /containers/aa/stop?t=10", 204, b"").await;
        reply(
            &server,
            &format!("POST /containers/aa/rename?name={OLD}"),
            409,
            b"",
        )
        .await;
        reply(&server, "POST /containers/aa/start", 204, b"").await;
    };
    tokio::join!(run, daemon);
}

#[tokio::test]
async fn aborting_a_new_version_removes_only_the_new_container_and_preserves_stopped_state() {
    let (engine, server) = fixture().await;
    let rows = json!([row("aa", ACTIVE, "exited")]);
    let run = async {
        let mut swap = Switch::new(&engine, REPO, &rows);
        swap.park(OLD).await.unwrap();
        swap.replacement = Some(Replacement::Created("bb".into()));
        assert!(swap.undo().await);
    };
    let daemon = async {
        reply(
            &server,
            &format!("POST /containers/aa/rename?name={OLD}"),
            204,
            b"",
        )
        .await;
        reply(&server, "DELETE /containers/bb?force=true", 204, b"").await;
        reply(
            &server,
            &format!("POST /containers/aa/rename?name={ACTIVE}"),
            204,
            b"",
        )
        .await;
    };
    tokio::join!(run, daemon);
}
