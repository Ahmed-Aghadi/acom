use super::*;
use crate::harness::{TokenSource, TokenUsage};
use rusqlite::StatementStatus;

impl App {
    pub(crate) fn lifecycle_steps(&self) -> i32 {
        self.lock()
            .db
            .prepare_cached(LIFECYCLE_EVENTS)
            .unwrap()
            .reset_status(StatementStatus::VmStep)
    }
}

fn fixture() -> Arc<App> {
    let home = std::env::temp_dir().join(format!("acom-agents-{}", crate::harness::new_uuid()));
    let app = App::open(home, "http://127.0.0.1:0".into()).unwrap();
    app.lock()
        .db
        .execute_batch(
            "INSERT INTO projects(id,path,name,created_at) VALUES(1,'/sample','sample',1);
         INSERT INTO agents(id,project,name,task,harness,model,effort,state,launched_by,launched_at)
         VALUES (1,1,'A','t','codex','model','medium','idle',0,1),
                (2,1,'B','t','codex','model','medium','idle',1,2),
                (3,1,'C','t','codex','model','medium','idle',1,3),
                (4,1,'D','t','codex','model','medium','idle',1,4);",
        )
        .unwrap();
    app
}

#[test]
fn lifecycle_refresh_skips_unchanged_history_and_scans_only_the_tail() {
    let app = fixture();
    app.lock()
        .db
        .execute_batch(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<2000)
         INSERT INTO events(project,agent,at,actor,kind,details)
         SELECT 1,1,i,'acom','agent.turn-started','{}' FROM n;",
        )
        .unwrap();
    let page = |sort| {
        app.filtered_agents_page(
            Some(1),
            AgentFilter {
                sort,
                ..Default::default()
            },
            PageQuery::default(),
        )
        .unwrap()
    };
    for sort in [
        None,
        Some("id"),
        Some("name"),
        Some("launched"),
        Some("tokens"),
    ] {
        page(sort);
    }
    assert_eq!(
        app.lifecycle_steps(),
        0,
        "unrelated agent reads loaded the history"
    );
    assert_eq!(page(Some("last_turn"))["items"][0]["last_turn"], 2000);
    let cold = app.lifecycle_steps();
    assert!(cold > 2000);
    for _ in 0..5 {
        assert!(page(Some("last_paused"))["items"][0]["last_paused"].is_null());
        assert_eq!(page(Some("last_turn"))["items"][0]["last_turn"], 2000);
    }
    assert_eq!(
        app.lifecycle_steps(),
        0,
        "unchanged polls ran the lifecycle query"
    );
    app.lock().set_state(1, "paused").unwrap();
    assert!(page(Some("last_paused"))["items"][0]["last_paused"].is_i64());
    let tail = app.lifecycle_steps();
    assert!(
        tail > 0 && tail < cold / 10,
        "appending one event reread the history"
    );
    app.lock()
        .db
        .execute("UPDATE events SET at=0 WHERE kind='agent.state'", [])
        .unwrap();
    assert!(page(Some("last_paused"))["items"][0]["last_paused"].is_null());
    assert_eq!(page(Some("last_turn"))["items"][0]["last_turn"], 2000);
}

#[test]
fn token_order_matches_the_retained_total_and_distinguishes_missing_from_zero() {
    let app = fixture();
    {
        let st = app.lock();
        for (id, total) in [(1, Some(25)), (2, Some(0)), (4, Some(65)), (4, None)] {
            tokens::record(
                &st,
                id,
                TokenUsage {
                    source: TokenSource::CodexSession { finalized: true },
                    counts: [None, None, None, Some(0)],
                    total,
                },
            )
            .unwrap();
        }
    }
    for (direction, expected) in [(None, [4, 1, 2, 3]), (Some("asc"), [2, 1, 4, 3])] {
        let page = app
            .filtered_agents_page(
                Some(1),
                AgentFilter {
                    sort: Some("tokens"),
                    direction,
                    ..Default::default()
                },
                PageQuery::default(),
            )
            .unwrap();
        let items = page["items"].as_array().unwrap();
        assert_eq!(
            items
                .iter()
                .map(|v| v["id"].as_i64().unwrap())
                .collect::<Vec<_>>(),
            expected
        );
        let retained = items.iter().find(|v| v["id"] == 4).unwrap();
        assert!(retained["total_tokens"].is_null());
        assert_eq!(retained["token_usage_last_total"]["tokens"], 65);
    }
}
