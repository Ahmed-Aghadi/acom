use super::*;

struct Fixture {
    app: Arc<App>,
    home: TestHome,
}

impl Fixture {
    fn new() -> Self {
        let home =
            std::env::temp_dir().join(format!("acom-delegation-{}", crate::harness::new_uuid()));
        let app = App::open(home.clone(), "http://127.0.0.1:0".into()).unwrap();
        app.lock().db.execute_batch(
            "INSERT INTO projects(id,path,name,created_at) VALUES(1,'/sample','Sample',0),(2,'/other','Other',0);
             INSERT INTO agents(id,project,name,task,harness,model,effort,state,launched_by,launched_at)
             VALUES(1,1,'Lead','Coordinate','codex','m','e','working',0,0),
                   (2,1,'Deputy','Review','codex','m','e','working',1,0),
                   (3,1,'Worker','Check','codex','m','e','idle',2,0),
                   (4,1,'Peer','Review','codex','m','e','idle',0,0),
                   (5,1,'Helper','Check','codex','m','e','idle',1,0),
                   (6,2,'Other','Review','codex','m','e','working',0,0);
             INSERT INTO locks(project,name,about,created_at)
             VALUES(1,'alpha','Fixture',0),(1,'beta','Fixture',0),(1,'gamma','Fixture',0);",
        ).unwrap();
        Self {
            app,
            home: TestHome(home),
        }
    }

    fn direct(&self, id: i64, rules: Vec<PermissionGrant>) {
        self.app
            .lock()
            .atomic(|st| initial_grants(st, id, rules))
            .unwrap();
    }

    fn issue(&self, issuer: i64, target: i64, rules: Vec<PermissionGrant>) -> R<Value> {
        self.app
            .lock()
            .atomic(|st| issue(st, issuer, target, rules, false, &who(issuer)))
    }

    fn replace(&self, old: i64, new: i64) {
        self.app.lock().atomic(|st| {
            st.db.execute(
                "INSERT INTO agents(id,project,name,task,harness,model,effort,state,launched_by,launched_at)
                 SELECT ?2,project,name,task,harness,model,effort,'working',launched_by,launched_at
                 FROM agents WHERE id=?1",
                params![old, new],
            )?;
            st.db.execute("UPDATE agents SET state='replaced' WHERE id=?1",[old])?;
            super::super::inherit(st, old, new)
        }).unwrap();
    }
}

struct TestHome(PathBuf);

impl Drop for TestHome {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn decode(value: Value) -> PermissionGrant {
    serde_json::from_value(value).unwrap()
}

fn plain(scope: &str, states: &[&str]) -> PermissionGrant {
    decode(json!({"action":"pause","scope":scope,"states":states}))
}

fn authority(grant: &PermissionGrant, depth: Value) -> PermissionGrant {
    decode(json!({"action":"delegate","grant":grant,"depth":depth}))
}

fn issued_id(receipt: &Value) -> i64 {
    receipt["issued"][0]["id"].as_i64().unwrap()
}

fn edit<'a>(id: i64, rules: Vec<PermissionGrant>, keep: &'a [i64]) -> OwnerEdit<'a> {
    OwnerEdit {
        id,
        rules,
        keep,
        namespace: "fixture",
        notify: false,
    }
}

fn preview(f: &Fixture, edit: &OwnerEdit<'_>) -> Value {
    preview_owner_edit(&f.app.lock(), edit).unwrap()
}

fn apply(f: &Fixture, edit: &OwnerEdit<'_>, preview: &Value) -> R<Value> {
    f.app
        .lock()
        .atomic(|st| apply_owner_edit(st, edit, preview["version"].as_str(), "user"))
}

#[test]
fn authority_input_is_strict_and_never_conveys_use() {
    let f = Fixture::new();
    let pause = plain("project", &["idle"]);
    for depth in [
        json!(0),
        json!(65),
        json!(-1),
        json!(1.0),
        json!("1"),
        json!("Unlimited"),
        json!(null),
    ] {
        assert!(
            serde_json::from_value::<PermissionGrant>(
                json!({"action":"delegate","grant":pause,"depth":depth})
            )
            .is_err()
        );
    }
    assert!(
        serde_json::from_value::<PermissionGrant>(
            json!({"action":"delegate","grant":pause,"depth":1,"scope":"project"})
        )
        .is_err()
    );
    let nested = json!({
        "action":"delegate",
        "grant":authority(&pause,json!(1)),
        "depth":2
    });
    assert!(serde_json::from_value::<PermissionGrant>(nested).is_err());
    assert!(serde_json::from_value::<PermissionGrant>(json!(["delegate", pause, 1])).is_err());
    assert_eq!(f.issue(1, 2, vec![pause.clone()]).unwrap_err().0, 403);
    f.direct(1, vec![authority(&pause, json!(1))]);
    assert_eq!(
        authorize(&f.app.lock(), 1, 4, "pause", "idle")
            .unwrap_err()
            .0,
        403
    );
    assert_eq!(
        f.issue(1, 2, vec![authority(&pause, json!(1))])
            .unwrap_err()
            .0,
        403
    );
    for recipient in [1, 3, 4, 6] {
        assert_eq!(
            f.issue(1, recipient, vec![pause.clone()]).unwrap_err().0,
            403
        );
    }
    let first = f.issue(1, 2, vec![pause.clone()]).unwrap();
    let retry = f.issue(1, 2, vec![pause]).unwrap();
    assert!(first["changed"].as_bool().unwrap());
    assert!(!retry["changed"].as_bool().unwrap());
    assert_eq!(first["issued"], retry["issued"]);
    assert!(authorize(&f.app.lock(), 2, 4, "pause", "idle").is_ok());
    assert_eq!(
        f.issue(2, 3, vec![plain("project", &["idle"])])
            .unwrap_err()
            .0,
        403
    );
}

#[test]
fn scope_states_depth_and_preference_limits_can_only_narrow() {
    let f = Fixture::new();
    let ready = plain("launched", &["idle", "working"]);
    let lock = decode(json!({"action":"lock-disable","scope":"selected","locks":["alpha","beta"]}));
    let preference = decode(
        json!({"action":"self-guidance","scope":"self","states":["working"],"limits":{"occasions":["wake"],"max_bytes":40}}),
    );
    f.direct(
        1,
        vec![
            authority(&ready, json!(2)),
            authority(&lock, json!(1)),
            authority(&preference, json!(1)),
        ],
    );
    for rejected in [
        plain("project", &["idle"]),
        plain("launched", &["done"]),
        decode(json!({"action":"pause","scope":"selected","agents":[3],"states":["idle"]})),
        decode(json!({"action":"lock-disable","scope":"project"})),
        decode(json!({"action":"lock-enable","scope":"selected","locks":["alpha"]})),
        decode(json!({"action":"lock-disable","scope":"selected","locks":["gamma"]})),
        decode(json!({"action":"self-guidance","scope":"self","states":["working"]})),
        decode(
            json!({"action":"self-guidance","scope":"self","states":["working"],"limits":{"occasions":["wake"],"max_bytes":41}}),
        ),
        authority(&ready, json!("unlimited")),
    ] {
        assert_eq!(f.issue(1, 2, vec![rejected]).unwrap_err().0, 403);
    }
    let smaller = plain("launched", &["idle"]);
    let grant = authority(&smaller, json!(1));
    f.issue(1, 2, vec![grant.clone()]).unwrap();
    f.issue(2, 3, vec![smaller.clone()]).unwrap();
    assert_eq!(f.issue(2, 3, vec![grant]).unwrap_err().0, 403);
    let narrow_lock = decode(json!({"action":"lock-disable","scope":"selected","locks":["beta"]}));
    let narrow_pref = decode(
        json!({"action":"self-guidance","scope":"self","states":["working"],"limits":{"occasions":["wake"],"max_bytes":20}}),
    );
    f.issue(1, 2, vec![narrow_lock, narrow_pref]).unwrap();
    f.issue(1, 2, vec![smaller]).unwrap();
    assert!(authorize(&f.app.lock(), 2, 3, "pause", "idle").is_ok());
    assert_eq!(
        authorize(&f.app.lock(), 2, 5, "pause", "idle")
            .unwrap_err()
            .0,
        403
    );
}

#[test]
fn scheduled_idle_issuer_rechecks_revocation_before_install() {
    let f = Fixture::new();
    let pause = plain("project", &["idle"]);
    f.direct(1, vec![authority(&pause, json!("unlimited"))]);
    f.app
        .lock()
        .db
        .execute("UPDATE agents SET state='idle' WHERE id=1", [])
        .unwrap();
    let downstream = authority(&pause, json!("unlimited"));
    let mut st = f.app.lock();
    assert_eq!(
        st.atomic(|st| issue(st, 1, 2, vec![downstream.clone()], false, "agent 1"))
            .unwrap_err()
            .0,
        403,
    );
    st.atomic(|st| issue(st, 1, 2, vec![downstream.clone()], true, "agent 1"))
        .unwrap();
    st.atomic(|st| issue(st, 1, 5, vec![pause.clone()], true, "agent 1"))
        .unwrap();
    assert_eq!(st.agent(5).unwrap().state, "idle");
    drop(st);
    f.issue(2, 3, vec![downstream]).unwrap();
    let remove = edit(1, vec![], &[]);
    apply(&f, &remove, &preview(&f, &remove)).unwrap();
    let mut st = f.app.lock();
    assert_eq!(
        st.atomic(|st| issue(st, 1, 5, vec![pause], true, "agent 1"))
            .unwrap_err()
            .0,
        403
    );
    assert!(effective_issued(&st, 5).unwrap().is_empty());
}

#[test]
fn owner_narrowing_preserves_covered_children_and_independent_overlap() {
    let f = Fixture::new();
    let broad = plain("project", &["working", "idle"]);
    let narrower = plain("launched", &["idle"]);
    f.direct(1, vec![authority(&broad, json!(3))]);
    f.direct(5, vec![broad.clone()]);
    let child = f.issue(1, 2, vec![authority(&narrower, json!(1))]).unwrap();
    let grandchild = f.issue(2, 3, vec![narrower.clone()]).unwrap();
    let overlap = f.issue(1, 5, vec![broad.clone()]).unwrap();
    let change = edit(1, vec![authority(&narrower, json!(2))], &[]);
    let plan = preview(&f, &change);
    assert_eq!(plan["affected"][0]["id"], issued_id(&overlap));
    assert_eq!(plan["affected"][0]["retained"], true);
    assert_eq!(plan["reparented"][0]["id"], issued_id(&child));
    let current = direct_version(
        &f.app.lock(),
        1,
        &[authority(&plain("project", &["idle", "working"]), json!(3))],
        "fixture",
    )
    .unwrap();
    assert_eq!(
        f.app
            .lock()
            .atomic(|st| apply_owner_edit(st, &change, Some(&current), "user"))
            .unwrap_err()
            .0,
        409
    );
    apply(&f, &change, &plan).unwrap();
    let st = f.app.lock();
    let actual = permissions(&st, 3).unwrap();
    assert_eq!(actual["received"][0]["id"], issued_id(&grandchild));
    assert_ne!(
        actual["received"][0]["root"],
        grandchild["issued"][0]["root"]
    );
    assert!(effective_issued(&st, 5).unwrap().is_empty());
    assert!(authorize(&st, 5, 4, "pause", "idle").is_ok());
    assert!(validate_archive(&st.db).is_ok());
}

#[test]
fn owner_can_preserve_a_descendant_without_its_ancestors() {
    let f = Fixture::new();
    let pause = plain("project", &["idle"]);
    f.direct(1, vec![authority(&pause, json!(3))]);
    let deputy = f.issue(1, 2, vec![authority(&pause, json!(2))]).unwrap();
    let worker = f
        .issue(2, 3, vec![authority(&pause, json!(1)), pause.clone()])
        .unwrap();
    let mut keep = worker["issued"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["id"].as_i64().unwrap())
        .collect::<Vec<_>>();
    keep.reverse();
    let change = edit(1, vec![], &keep);
    let plan = preview(&f, &change);
    assert_eq!(plan["affected"].as_array().unwrap().len(), 3);
    assert_eq!(plan["affected"][0]["id"], issued_id(&deputy));
    assert_eq!(plan["affected"][0]["revoked"], true);
    assert!(
        plan["affected"].as_array().unwrap()[1..]
            .iter()
            .all(|row| row["kept"] == true)
    );
    let count = |st: &St| {
        st.db
            .query_row("SELECT count(*) FROM notices WHERE agent_id=3", [], |row| {
                row.get::<_, i64>(0)
            })
            .unwrap()
    };
    let notices = count(&f.app.lock());
    apply(&f, &change, &plan).unwrap();
    let st = f.app.lock();
    assert_eq!(count(&st), notices + 1);
    assert!(effective_issued(&st, 2).unwrap().is_empty());
    assert_eq!(grants(&st, 3).unwrap().len(), 2);
    assert!(authorize(&st, 3, 4, "pause", "idle").is_ok());
    assert_eq!(
        permissions(&st, 3).unwrap()["authorities"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert!(validate_archive(&st.db).is_ok());
}

#[test]
fn replacements_keep_sources_and_only_current_issuer_can_withdraw() {
    let f = Fixture::new();
    let pause = plain("project", &["idle"]);
    f.direct(1, vec![authority(&pause, json!(3))]);
    let deputy = f.issue(1, 2, vec![authority(&pause, json!(2))]).unwrap();
    let worker = f.issue(2, 3, vec![pause.clone()]).unwrap();
    f.replace(1, 7);
    f.replace(2, 8);
    f.replace(3, 9);
    let mut st = f.app.lock();
    let deputy_now = permissions(&st, 8).unwrap();
    assert_eq!(deputy_now["received"][0]["id"], issued_id(&deputy));
    assert_eq!(deputy_now["received"][0]["issuer"], 7);
    let worker_now = permissions(&st, 9).unwrap();
    assert_eq!(worker_now["received"][0]["id"], issued_id(&worker));
    assert_eq!(worker_now["received"][0]["issuer"], 8);
    assert_eq!(
        worker_now["received"][0]["root"],
        worker["issued"][0]["root"]
    );
    assert!(
        permissions(&st, 2).unwrap()["issued"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        st.atomic(|st| withdraw(st, 2, issued_id(&worker), "agent 2"))
            .unwrap_err()
            .0,
        403
    );
    assert_eq!(
        st.atomic(|st| withdraw(st, 7, issued_id(&worker), "agent 7"))
            .unwrap_err()
            .0,
        403
    );
    assert!(validate_archive(&st.db).is_ok());
    st.atomic(|st| withdraw(st, 7, issued_id(&deputy), "agent 7"))
        .unwrap();
    assert!(effective_issued(&st, 9).unwrap().is_empty());
    assert!(validate_archive(&st.db).is_ok());
}

#[test]
fn stale_preview_and_failed_writes_leave_the_chain_unchanged() {
    let f = Fixture::new();
    let pause = plain("project", &["idle"]);
    f.direct(1, vec![authority(&pause, json!(2))]);
    f.issue(1, 2, vec![pause.clone()]).unwrap();
    let change = edit(1, vec![], &[]);
    let first = preview(&f, &change);
    f.issue(1, 5, vec![pause]).unwrap();
    assert_eq!(apply(&f, &change, &first).unwrap_err().0, 409);
    let pending = preview(&f, &change);
    let counts = |st: &St| {
        ["events", "notices", "permission_delegations"].map(|table| {
            st.db
                .query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
                    row.get::<_, i64>(0)
                })
                .unwrap()
        })
    };
    let before = counts(&f.app.lock());
    f.app
        .lock()
        .db
        .execute_batch(
            "CREATE TEMP TRIGGER fail_delegate_notice BEFORE INSERT ON notices
         WHEN NEW.agent_id=5 BEGIN SELECT RAISE(ABORT,'fixture failure'); END;",
        )
        .unwrap();
    assert!(apply(&f, &change, &pending).is_err());
    assert_eq!(counts(&f.app.lock()), before);
    assert_eq!(preview(&f, &change), pending);
    f.app
        .lock()
        .db
        .execute_batch("DROP TRIGGER fail_delegate_notice")
        .unwrap();
    apply(&f, &change, &pending).unwrap();
}

#[test]
fn persisted_lineage_survives_reopen_and_archive_validation_rejects_tampering() {
    let f = Fixture::new();
    let pause = plain("project", &["idle"]);
    f.direct(1, vec![authority(&pause, json!(2))]);
    let worker = f.issue(1, 2, vec![pause]).unwrap();
    let Fixture { app, home } = f;
    drop(app);
    let app = App::open(home.0.clone(), "http://127.0.0.1:0".into()).unwrap();
    let st = app.lock();
    let reopened = &st.db;
    assert!(validate_archive(reopened).is_ok());
    let root = worker["issued"][0]["root"].as_i64().unwrap();
    let issued = issued_id(&worker);
    let records = permissions(&st, 2).unwrap();
    assert_eq!(records["received"][0]["id"], issued);
    assert_eq!(records["received"][0]["root"], root);
    for (sql, arg) in [
        (
            "UPDATE permission_delegations SET source=id WHERE id=?1",
            issued,
        ),
        (
            "UPDATE permission_delegations SET recipient=4 WHERE id=?1",
            issued,
        ),
        (
            "UPDATE permission_delegations SET grant='{}' WHERE id=?1",
            root,
        ),
        ("DELETE FROM control_grants WHERE agent=?1", 1),
    ] {
        reopened.execute_batch("SAVEPOINT mutation").unwrap();
        reopened.execute(sql, [arg]).unwrap();
        assert!(validate_archive(reopened).is_err(), "{sql}");
        reopened
            .execute_batch("ROLLBACK TO mutation; RELEASE mutation")
            .unwrap();
    }
}

#[test]
fn selected_authority_covers_its_holders_successor_as_a_target() {
    let f = Fixture::new();
    let selected_manager =
        decode(json!({"action":"pause","scope":"selected","agents":[1],"states":["idle"]}));
    f.direct(1, vec![authority(&selected_manager, json!(2))]);
    f.replace(1, 7);
    let selected_successor =
        decode(json!({"action":"pause","scope":"selected","agents":[7],"states":["idle"]}));
    let selected_peer =
        decode(json!({"action":"pause","scope":"selected","agents":[4],"states":["idle"]}));
    assert_eq!(f.issue(7, 2, vec![selected_peer]).unwrap_err().0, 403);
    f.issue(7, 2, vec![selected_successor]).unwrap();
    assert!(authorize(&f.app.lock(), 2, 7, "pause", "idle").is_ok());
    assert_eq!(
        authorize(&f.app.lock(), 2, 4, "pause", "idle")
            .unwrap_err()
            .0,
        403
    );
}

#[test]
fn independent_direct_and_live_sources_can_cover_different_states() {
    let f = Fixture::new();
    let allowed = plain("project", &["idle", "working"]);
    f.direct(1, vec![authority(&allowed, json!(1))]);
    f.direct(5, vec![plain("project", &["idle"])]);
    f.issue(1, 5, vec![allowed]).unwrap();
    f.app
        .lock()
        .db
        .execute(
            "INSERT INTO permission_rules(project,rule) VALUES(1,?1)",
            [
                json!({"recipients":{"type":"all"},"grants":[plain("project",&["working"])]})
                    .to_string(),
            ],
        )
        .unwrap();
    let change = edit(1, vec![], &[]);
    let plan = preview(&f, &change);
    assert_eq!(plan["affected"][0]["retained"], true);
    f.app
        .lock()
        .db
        .execute("DELETE FROM permission_rules", [])
        .unwrap();
    assert_eq!(apply(&f, &change, &plan).unwrap_err().0, 409);
    let plan = preview(&f, &change);
    assert_eq!(plan["affected"][0]["retained"], false);
    apply(&f, &change, &plan).unwrap();
    let st = f.app.lock();
    assert!(authorize(&st, 5, 4, "pause", "idle").is_ok());
    assert_eq!(authorize(&st, 5, 4, "pause", "working").unwrap_err().0, 403);
}

#[test]
fn preserving_an_authority_transfers_its_unselected_subtree_to_an_independent_root() {
    let f = Fixture::new();
    let pause = plain("project", &["idle"]);
    let deputy = authority(&pause, json!(1));
    f.direct(1, vec![authority(&pause, json!(2))]);
    let issued_authority = f.issue(1, 2, vec![deputy.clone()]).unwrap();
    let issued_use = f.issue(2, 3, vec![pause]).unwrap();
    let add = edit(2, vec![deputy], &[]);
    apply(&f, &add, &preview(&f, &add)).unwrap();
    let independent = permissions(&f.app.lock(), 2).unwrap()["authorities"][0]["id"]
        .as_i64()
        .unwrap();
    let keep = [issued_id(&issued_authority)];
    let revoke = edit(1, vec![], &keep);
    let affected = preview(&f, &revoke);
    assert_eq!(affected["affected"][0]["kept"], true);
    assert_eq!(affected["affected"][1]["revoked"], false);
    apply(&f, &revoke, &affected).unwrap();
    let st = f.app.lock();
    let incoming = permissions(&st, 3).unwrap();
    assert_eq!(incoming["received"][0]["id"], issued_id(&issued_use));
    assert_eq!(incoming["received"][0]["source"], independent);
    assert_eq!(incoming["received"][0]["root"], independent);
    assert!(
        permissions(&st, 2).unwrap()["received"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(validate_archive(&st.db).is_ok());
}

#[test]
#[ignore = "synthetic permission read benchmark"]
fn benchmark_permissions_shared_ancestry() {
    let f = Fixture::new();
    let pause = plain("project", &["idle"]);
    let auth = authority(&pause, json!("unlimited"));
    f.direct(1, vec![auth.clone()]);
    let receipt = f.issue(1, 2, vec![auth]).unwrap();
    let source = issued_id(&receipt);
    let root = receipt["issued"][0]["root"].as_i64().unwrap();
    f.app.lock().atomic(|st| {
        for id in 1000..1256 {
            st.db.execute(
                "INSERT INTO agents(id,project,name,task,harness,model,effort,state,launched_by,launched_at)
                 VALUES(?1,1,'Helper','Check','codex','m','e','idle',2,0)",
                [id],
            )?;
            insert(&st.db, 1, id, Some(2), Some(source), &pause)?;
        }
        Ok(())
    }).unwrap();
    let read = || {
        let response = f.app.permissions(2, None).unwrap();
        let records = response["delegation"]["issued"].as_array().unwrap();
        assert_eq!(records.len(), 256);
        assert!(records.iter().all(|record| record["root"] == root));
        assert_eq!(response["delegation"]["received"][0]["root"], root);
    };
    read();
    let start = std::time::Instant::now();
    for _ in 0..50 {
        read();
    }
    eprintln!(
        "50 permissions reads, 256 grants sharing authority: {:?}",
        start.elapsed()
    );
}
