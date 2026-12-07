//! Audit writes against a real SQLite store.

#![allow(
    clippy::unwrap_used,
    reason = "test helpers; a panic is the desired failure mode"
)]

use serde_json::json;
use spawn_orch_audit::{
    Action, AuditError, Entry, GENESIS, Row, append, migrator, row_hash, rows_after,
};
use spawn_orch_kernel::{Db, Timestamp};

const ENROL: Action = Action::new("node.enroll");
const APPROVE: Action = Action::requiring_reason("node.approve");

async fn store() -> (tempfile::TempDir, Db) {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("spawn.db")).await.unwrap();
    db.migrate([migrator()]).await.unwrap();
    (dir, db)
}

fn entry<'a>(action: Action, subject: &'a str, reason: Option<&'a str>) -> Entry<'a> {
    Entry {
        action,
        actor: "u_admin001",
        subject,
        node_id: Some(subject),
        reason,
        detail: json!({ "display_name": "FRONT DESK LAPTOP" }),
    }
}

async fn write(db: &Db, at: i64, entry: &Entry<'_>) -> Result<Row, AuditError> {
    let mut tx = db.writer().begin().await.unwrap();
    let row = append(&mut tx, Timestamp(at), entry).await?;
    tx.commit().await.unwrap();
    Ok(row)
}

async fn all(db: &Db) -> Vec<Row> {
    rows_after(db.reader(), 0, 10_000).await.unwrap()
}

fn assert_linear_chain(rows: &[Row]) {
    let mut prev = GENESIS.to_vec();
    for (i, row) in rows.iter().enumerate() {
        assert_eq!(row.seq, i64::try_from(i).unwrap() + 1, "seq gap");
        assert_eq!(row.prev_hash, prev, "row {} is not chained", row.seq);
        let expected = row_hash(
            &<[u8; 32]>::try_from(row.prev_hash.as_slice()).unwrap(),
            row,
        );
        assert_eq!(
            row.hash, expected,
            "row {} hash does not match its contents",
            row.seq
        );
        prev.clone_from(&row.hash);
    }
}

#[tokio::test]
async fn rows_chain_from_genesis() {
    let (_dir, db) = store().await;
    let first = write(&db, 100, &entry(ENROL, "n_00000001", None))
        .await
        .unwrap();
    let second = write(
        &db,
        101,
        &entry(APPROVE, "n_00000001", Some("known laptop")),
    )
    .await
    .unwrap();
    assert_eq!(first.prev_hash, GENESIS);
    assert_eq!(second.prev_hash, first.hash);
    let stored = all(&db).await;
    assert_eq!(stored, [first, second]);
    assert_linear_chain(&stored);
}

#[tokio::test]
async fn actions_requiring_a_reason_are_refused_without_one() {
    let (_dir, db) = store().await;
    for reason in [None, Some(""), Some("   ")] {
        let err = write(&db, 1, &entry(APPROVE, "n_00000001", reason))
            .await
            .unwrap_err();
        assert!(matches!(
            err,
            AuditError::ReasonRequired {
                action: "node.approve"
            }
        ));
    }
    assert!(all(&db).await.is_empty());
}

#[tokio::test]
async fn malformed_entries_are_refused() {
    let (_dir, db) = store().await;
    let mut bad = entry(ENROL, "n_00000001", None);
    bad.detail = json!(["not", "an", "object"]);
    assert!(matches!(
        write(&db, 1, &bad).await,
        Err(AuditError::DetailNotObject)
    ));
    let mut bad = entry(ENROL, "n_00000001", None);
    bad.actor = "";
    assert!(matches!(
        write(&db, 1, &bad).await,
        Err(AuditError::Empty { field: "actor" })
    ));
    assert!(matches!(
        write(&db, 1, &entry(ENROL, "", None)).await,
        Err(AuditError::Empty { field: "subject" })
    ));
    assert!(all(&db).await.is_empty());
}

#[tokio::test]
async fn rows_cannot_be_updated_or_deleted() {
    let (_dir, db) = store().await;
    write(&db, 1, &entry(ENROL, "n_00000001", None))
        .await
        .unwrap();
    for sql in [
        "UPDATE audit SET actor = 'someone-else'",
        "DELETE FROM audit",
    ] {
        let err = sqlx::query(sql).execute(db.writer()).await.unwrap_err();
        assert!(err.to_string().contains("append-only"), "{sql}: {err}");
    }
    assert_eq!(all(&db).await.len(), 1);
}

#[tokio::test]
async fn a_rolled_back_action_leaves_no_row_and_the_chain_continues() {
    let (_dir, db) = store().await;
    let kept = write(&db, 1, &entry(ENROL, "n_00000001", None))
        .await
        .unwrap();

    let mut tx = db.writer().begin().await.unwrap();
    append(&mut tx, Timestamp(2), &entry(ENROL, "n_00000002", None))
        .await
        .unwrap();
    tx.rollback().await.unwrap();

    let next = write(&db, 3, &entry(ENROL, "n_00000003", None))
        .await
        .unwrap();
    assert_eq!(next.seq, 2);
    assert_eq!(next.prev_hash, kept.hash);
    assert_linear_chain(&all(&db).await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_appends_form_one_linear_chain() {
    let (_dir, db) = store().await;
    let tasks: Vec<_> = (0..40)
        .map(|i| {
            let db = db.clone();
            tokio::spawn(async move {
                let subject = format!("n_{i:08x}");
                write(&db, i, &entry(ENROL, &subject, None)).await.unwrap();
            })
        })
        .collect();
    for task in tasks {
        task.await.unwrap();
    }
    let rows = all(&db).await;
    assert_eq!(rows.len(), 40);
    assert_linear_chain(&rows);
}
