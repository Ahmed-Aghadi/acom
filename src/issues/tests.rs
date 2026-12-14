use super::*;

const PROJECT: &str = "70000000-0000-4000-8000-000000000000";

fn path() -> PathBuf {
    std::env::temp_dir().join(format!("acom-issue-{}.db", crate::harness::new_uuid()))
}

fn sample(store: &Store) -> Report<'_> {
    Report {
        store,
        project: PROJECT,
        agent: 3,
        code: TURN.code,
        subject: "",
        session: None,
        turn: None,
    }
}

#[test]
fn persistent_issue_writer_uses_delete_extra() {
    let file = path();
    let store = Store::new(file.clone());
    let journal = store.open(true).unwrap();
    let mode: String = journal
        .db
        .query_row("PRAGMA journal_mode", [], |r| r.get(0))
        .unwrap();
    let sync: i64 = journal
        .db
        .query_row("PRAGMA synchronous", [], |r| r.get(0))
        .unwrap();
    assert_eq!(mode, "delete");
    assert_eq!(sync, 3);
    drop(journal);
    drop(store);
    std::fs::remove_file(file).unwrap();
}

#[test]
fn repeats_across_restarts_keep_their_history_and_reject_stale_actions() {
    let file = path();
    {
        let store = Store::new(file.clone());
        sample(&store).resolved();
        assert_eq!(store.counts(Filter::default()).unwrap()["all"], 0);
        assert!(!file.exists());
        sample(&store)
            .turn(1)
            .session(Some("invalid session text"))
            .record(json!({"status":504}));
        let item = store.read(1).unwrap();
        assert!(item["session"].is_null());
        assert_eq!(item["occurrences"], 1);
        assert_eq!(item["version"], 1);
        store.acknowledge(1, 1, true).unwrap();
    }
    let store = Store::new(file.clone());
    let issue = sample(&store).session(Some("test-session")).turn(2);
    issue.record(json!({"status":501}));
    let item = store.read(1).unwrap();
    assert_eq!(item["details"], json!({"status":501}));
    assert_eq!(item["session"], "test-session");
    assert_eq!(item["occurrences"], 2);
    assert_eq!(item["version"], 3);
    assert_eq!(store.acknowledge(1, 2, false).unwrap_err().0, 409);
    assert_eq!(store.counts(Filter::default()).unwrap()["acknowledged"], 1);
    issue.resolved();
    issue.resolved();
    let old = store.read(1).unwrap();
    assert_eq!(old["version"], 4);
    assert_eq!(store.acknowledge(1, 4, false).unwrap_err().0, 409);
    issue.record(json!({"status":500}));
    assert_eq!(store.read(1).unwrap(), old);
    assert_eq!(store.read(2).unwrap()["occurrences"], 1);
    assert_eq!(
        store.counts(Filter::default()).unwrap(),
        json!({"open":1,"resolved":1,"acknowledged":0,"all":2})
    );
    drop(store);
    std::fs::remove_file(file).unwrap();
}

#[test]
fn serialized_repeats_and_bounded_filtered_pages_are_consistent() {
    let file = path();
    let store = Store::new(file.clone());
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                for _ in 0..5 {
                    sample(&store).record(json!({}));
                }
            });
        }
    });
    assert_eq!(store.read(1).unwrap()["occurrences"], 20);
    for i in 2..=5 {
        sample(&store)
            .subject(&i.to_string())
            .record(json!({"attempt":i,"stage":"x".repeat(700)}));
    }
    let other = Report {
        agent: 4,
        ..sample(&store)
    };
    other.record(json!({}));
    let filter = || Filter {
        project: Some(PROJECT),
        agent: Some(3),
    };
    let tiny = store
        .list(
            filter(),
            "open",
            PageQuery {
                max_bytes: 512,
                ..Default::default()
            },
        )
        .unwrap();
    assert!(tiny.to_string().len() <= 512);
    assert_eq!(tiny["items"][0]["truncated"], true);
    assert_eq!(tiny["total"], 5);
    let next = PageQuery {
        before: tiny["next_before"].as_i64(),
        revision: tiny["revision"].as_str().map(str::to_owned),
        through: Some(6),
        ..Default::default()
    };
    let page = store.list(filter(), "open", next.clone()).unwrap();
    assert_eq!(page["items"][0]["id"], 4);
    assert_eq!(
        store
            .list(Filter::default(), "open", next.clone())
            .unwrap_err()
            .0,
        409
    );
    sample(&store).resolved();
    assert_eq!(store.list(filter(), "open", next).unwrap_err().0, 409);
    drop(store);
    std::fs::remove_file(file).unwrap();
}

#[test]
fn unavailable_or_unknown_issue_storage_never_overwrites_existing_data() {
    let file = path();
    {
        let db = Connection::open(&file).unwrap();
        db.execute_batch("CREATE TABLE unrelated(data BLOB);")
            .unwrap();
    }
    let original = std::fs::read(&file).unwrap();
    let store = Store::new(file.clone());
    sample(&store).record(json!({}));
    assert_eq!(store.counts(Filter::default()).unwrap_err().0, 503);
    assert_eq!(std::fs::read(&file).unwrap(), original);
    drop(store);
    std::fs::remove_file(file).unwrap();
}
