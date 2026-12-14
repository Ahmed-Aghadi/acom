use super::*;

impl App {
    fn configure_agent(
        self: &Arc<Self>,
        id: i64,
        by: i64,
        model: Option<&str>,
        effort: Option<&str>,
        continuation: Option<&str>,
        ack_crashes: bool,
    ) -> R<()> {
        self.apply_agent_config(
            id,
            by,
            AgentConfigEdit {
                model: model.map(str::to_owned),
                effort: effort.map(str::to_owned),
                continuation: continuation.map(str::to_owned),
                ack_crashes,
                if_config: None,
            },
        )
    }
}

#[test]
fn incompatible_core_format_is_rejected_without_changing_records() {
    let db = Connection::open_in_memory().unwrap();
    assert!(check_stored_schema(&db).is_ok());
    db.execute_batch("PRAGMA user_version=999").unwrap();
    assert!(check_stored_schema(&db).is_err());
    db.execute_batch("PRAGMA user_version=0").unwrap();
    db.execute_batch("CREATE TABLE projects(id INTEGER PRIMARY KEY,custom TEXT); INSERT INTO projects VALUES(42,NULL)").unwrap();
    for version in [0, 1, 2, 999] {
        db.execute_batch(&format!("PRAGMA user_version={version}"))
            .unwrap();
        assert!(
            check_stored_schema(&db)
                .unwrap_err()
                .1
                .contains("unsupported development format")
        );
        assert_eq!(
            db.query_row("SELECT id FROM projects", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            42
        );
        assert_eq!(
            db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            version
        );
    }
    db.execute_batch("PRAGMA user_version=3; PRAGMA application_id=1094929731")
        .unwrap();
    assert!(check_stored_schema(&db).is_ok());
}

/// Project 1 with three working claude agents (1, 2, 3); project 2 with agent 4.
fn st() -> St {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(SCHEMA).unwrap();
    initialize_views(&db).unwrap();
    db.execute_batch(
        "INSERT INTO projects(id,path,name,created_at) VALUES(1,'/p1','p1',0),(2,'/p2','p2',0)",
    )
    .unwrap();
    for (id, project) in [(1, 1), (2, 1), (3, 1), (4, 2)] {
        db.execute(
                "INSERT INTO agents(id,project,name,task,harness,model,effort,state,launched_by,launched_at)
                 VALUES(?1,?2,'a','t','claude','m','e','working',0,0)",
                [id, project],
            )
            .unwrap();
    }
    St {
        project_key: None,
        db,
        shutting_down: false,
        starts_held: false,
        waiting_updates: HashMap::new(),
        stopping_agents: HashSet::new(),
        queues: HashMap::new(),
        procs: HashMap::new(),
        reaped: HashSet::new(),
    }
}

fn hold(st: &St, name: &str, holder: i64, expires_at: Option<i64>) {
    st.db
            .execute(
                "INSERT INTO locks(project,name,about,created_at,holder,acquired_at,expires_at) VALUES(1,?1,'x',0,?2,0,?3)",
                params![name, holder, expires_at],
            )
            .unwrap();
}

fn lock(st: &St, name: &str) -> (Option<i64>, Option<i64>) {
    st.db
        .query_row(
            "SELECT holder, expires_at FROM locks WHERE name=?1",
            [name],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap()
}

#[test]
fn settings_reject_unknown_fields_at_each_input_level() {
    let base = serde_json::to_value(Settings::default()).unwrap();
    for pointer in [
        "",
        "/limits",
        "/limits/active",
        "/limits/active_per_harness/codex",
        "/limits/usage/codex",
        "/harnesses/codex",
        "/prompts",
    ] {
        let mut value = base.clone();
        value
            .pointer_mut(pointer)
            .unwrap()
            .as_object_mut()
            .unwrap()
            .insert("misspelled_field".into(), json!(true));
        assert!(
            serde_json::from_value::<Settings>(value).is_err(),
            "unknown field at {pointer} must not be silently ignored"
        );
    }
    let mut value = base;
    value["crash_retries"] = json!({"source":{
        "harness":"codex", "model":"custom-target", "same_model_retry":1
    }});
    assert!(serde_json::from_value::<Settings>(value).is_err());
}

#[test]
fn settings_validate_model_lists_and_defaults_without_closing_custom_ids() {
    for model in ["", "bad model", "claude-opus-5-5"] {
        let mut settings = Settings::default();
        settings
            .harnesses
            .get_mut("codex")
            .unwrap()
            .models
            .push(model.into());
        assert!(settings.check().is_err(), "invalid allowed model {model:?}");
    }
    for effort in ["", "bad effort"] {
        let mut settings = Settings::default();
        settings
            .harnesses
            .get_mut("codex")
            .unwrap()
            .efforts
            .push(effort.into());
        assert!(
            settings.check().is_err(),
            "invalid allowed effort {effort:?}"
        );
    }
    let mut settings = Settings::default();
    let cfg = settings.harnesses.get_mut("codex").unwrap();
    cfg.model = "custom-model".into();
    cfg.models.push(cfg.model.clone());
    assert!(settings.check().is_ok());
    let cfg = settings.harnesses.get_mut("codex").unwrap();
    cfg.model = "claude-opus-5-5".into();
    cfg.models.push(cfg.model.clone());
    assert!(settings.check().is_err());
}

#[test]
fn settings_reject_nonfinite_limits() {
    for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let mut settings = Settings::default();
        settings.limits.context.soft = Some(value);
        assert!(settings.check().is_err());
        let mut settings = Settings::default();
        settings.limits.usage.get_mut("codex").unwrap().hard = Some(value);
        assert!(settings.check().is_err());
    }
}

#[test]
fn invalid_saved_settings_fail_startup_without_replacing_or_rewriting_them() {
    for custom in [false, true] {
        let app = app_with_two_projects();
        let mut invalid = serde_json::to_value(Settings::default()).unwrap();
        invalid["auto_resum"] = json!(false);
        let text = invalid.to_string();
        let id = if custom {
            app.lock()
                .db
                .execute("UPDATE projects SET custom=?1 WHERE id=1", [&text])
                .unwrap();
            1
        } else {
            let id = app.add_config("Mine", Settings::default(), "user").unwrap();
            app.lock()
                .db
                .execute(
                    "UPDATE global.configs SET settings=?1 WHERE id=?2",
                    params![text, id],
                )
                .unwrap();
            id
        };
        let home = app.home.clone();
        drop(app);
        let error = App::open(home.clone(), "http://127.0.0.1:0".into())
            .err()
            .unwrap();
        assert!(error.1.contains("invalid saved settings"));
        let db = Connection::open(home.join("acom.db")).unwrap();
        db.execute(
            "ATTACH DATABASE ?1 AS global",
            [home.join("shared.db").to_string_lossy().as_ref()],
        )
        .unwrap();
        let query = if custom {
            "SELECT custom FROM projects WHERE id=?1"
        } else {
            "SELECT settings FROM global.configs WHERE id=?1"
        };
        let retained: String = db.query_row(query, [id], |row| row.get(0)).unwrap();
        assert_eq!(retained, text);
    }
}

#[test]
fn blank_config_rename_rejects_the_entire_settings_update() {
    let app = app_with_two_projects();
    let original = Settings::default();
    let id = app.add_config("Mine", original.clone(), "user").unwrap();
    let mut changed = original.clone();
    changed.auto_resume = !original.auto_resume;
    for name in ["", "  "] {
        assert_eq!(
            app.put_config(id, Some(name), changed.clone(), "user")
                .unwrap_err()
                .0,
            400
        );
        let saved = app.configs().unwrap();
        let saved = saved.iter().find(|config| config["id"] == id).unwrap();
        assert_eq!(saved["name"], "Mine");
        assert_eq!(saved["settings"], json!(original));
    }
}

#[test]
fn lock_ttl_settings_require_an_explicit_finite_ceiling() {
    let mut value = serde_json::to_value(Settings::default()).unwrap();
    value.as_object_mut().unwrap().remove("max_lock_ttl_secs");
    assert!(serde_json::from_value::<Settings>(value.clone()).is_err());
    let mut s = Settings::default();
    assert_eq!(s.max_lock_ttl_secs, 900);
    s.max_lock_ttl_secs = 0;
    assert!(s.check().is_err());
    for ttl in [json!(-1), json!(1.5), json!(4294967296_u64), Value::Null] {
        value["max_lock_ttl_secs"] = ttl;
        assert!(serde_json::from_value::<Settings>(value.clone()).is_err());
    }
}

#[test]
fn lock_acquisition_and_renewal_enforce_the_project_ceiling() {
    let app = app_with_two_projects();
    app.lock()
        .db
        .execute("UPDATE agents SET state='working'", [])
        .unwrap();
    custom(&app, 1, |s| s.max_lock_ttl_secs = 60);
    app.new_lock(1, "schema", "exclusive schema edits").unwrap();
    app.new_lock(2, "schema", "another project").unwrap();
    for ttl in [0, 61, u64::MAX] {
        assert_eq!(app.acquire(1, "schema", 0, Some(ttl)).unwrap_err().0, 400);
    }
    assert!(app.locks(Some(1)).unwrap()[0]["holder"].is_null());
    assert!(
        app.acquire(1, "schema", 0, None)
            .unwrap()
            .contains("expires")
    );
    let expiry = app.locks(Some(1)).unwrap()[0]["expires_at"]
        .as_i64()
        .unwrap();
    assert!((now() + 59..=now() + 60).contains(&expiry));
    assert!(app.acquire(1, "schema", 0, Some(61)).is_err());
    assert_eq!(app.locks(Some(1)).unwrap()[0]["expires_at"], expiry);
    app.acquire(1, "schema", 0, Some(10)).unwrap();
    app.acquire(1, "schema", 0, None).unwrap();
    assert!(
        app.locks(Some(1)).unwrap()[0]["expires_at"]
            .as_i64()
            .unwrap()
            >= now() + 59
    );
    app.acquire(2, "schema", 0, Some(61)).unwrap(); // Independent ceiling.
    app.lock()
        .db
        .execute(
            "UPDATE locks SET expires_at=?1 WHERE project=1",
            [now() - 1],
        )
        .unwrap();
    app.tick().unwrap();
    let mut st = app.lock();
    assert_eq!(st.agent(1).unwrap().state, "working");
    assert!(st.take_updates(1).unwrap().contains("its TTL ran out"));
    assert!(st.held_by(1).unwrap().is_empty());
    assert!(st.held_by(2).unwrap().contains(&"schema".into()));
}

#[test]
fn ttl_reduction_waits_for_the_supervisor_to_renew() {
    let app = app_with_two_projects();
    let mut st = app.lock();
    let expiry = now() + 30;
    hold(&st, "protected", 1, Some(expiry));
    st.db
        .execute("UPDATE locks SET run_id='lease' WHERE name='protected'", [])
        .unwrap();
    st.cap_lock_ttls(1, 1).unwrap();
    assert_eq!(
        st.db
            .query_row(
                "SELECT expires_at FROM locks WHERE name='protected'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        expiry
    );
    assert!(
        LeaseRequest {
            run_id: Some("lease".into()),
            renewing: true
        }
        .ttl(None, 1)
        .is_err()
    );
}

#[test]
fn ttl_changes_bound_existing_leases_without_extending_them() {
    let app = app_with_two_projects();
    {
        let st = app.lock();
        hold(&st, "long", 1, Some(now() + 800));
        hold(&st, "untimed", 1, None);
        hold(&st, "short", 1, Some(now() + 10));
        st.db.execute("INSERT INTO locks(project,name,about,created_at,holder,expires_at) VALUES(2,'other','x',0,2,?1)", [now()+800]).unwrap();
    }
    let mut s = Settings {
        max_lock_ttl_secs: 60,
        ..Settings::default()
    };
    app.set_project_config(1, None, Some(s.clone()), "user")
        .unwrap();
    let deadline = app
        .lock()
        .db
        .query_row("SELECT expires_at FROM locks WHERE name='long'", [], |r| {
            r.get::<_, i64>(0)
        })
        .unwrap();
    assert!((now() + 59..=now() + 60).contains(&deadline));
    assert_eq!(lock(&app.lock(), "untimed").1, Some(deadline));
    assert!(lock(&app.lock(), "short").1.unwrap() < deadline);
    assert!(lock(&app.lock(), "other").1.unwrap() > deadline);
    s.max_lock_ttl_secs = 30;
    app.set_project_config(1, None, Some(s.clone()), "user")
        .unwrap();
    let shortened = lock(&app.lock(), "long").1.unwrap();
    assert!((now() + 29..=now() + 30).contains(&shortened));
    s.max_lock_ttl_secs = 90;
    app.set_project_config(1, None, Some(s), "user").unwrap();
    assert_eq!(lock(&app.lock(), "long").1, Some(shortened));
    // A shared-config edit affects only projects using that config.
    let config = app
        .add_config("shared", Settings::default(), "user")
        .unwrap();
    app.set_project_config(2, Some(config), None, "user")
        .unwrap();
    let shared = Settings {
        max_lock_ttl_secs: 15,
        ..Settings::default()
    };
    app.put_config(config, None, shared, "user").unwrap();
    assert!(lock(&app.lock(), "other").1.unwrap() <= now() + 15);
    assert_eq!(lock(&app.lock(), "long").1, Some(shortened));
    let mut st = app.lock();
    assert!(st.take_updates(1).unwrap().contains("maximum TTL: 30s"));
    hold(&st, "legacy-running", 1, None);
    drop(st);
    app.tick().unwrap();
    assert!(lock(&app.lock(), "legacy-running").1.unwrap() <= now() + 90);
}

#[test]
fn config_edits_and_all_affected_lease_notices_commit_together() {
    for shared in [false, true] {
        let app = app_with_two_projects();
        let config = if shared {
            let id = app
                .add_config("shared", Settings::default(), "user")
                .unwrap();
            for project in [1, 2] {
                app.set_project_config(project, Some(id), None, "user")
                    .unwrap();
            }
            Some(id)
        } else {
            None
        };
        let original = now() + 800;
        {
            let st = app.lock();
            hold(&st, "one", 1, Some(original));
            if shared {
                st.db.execute("INSERT INTO locks(project,name,about,created_at,holder,expires_at) VALUES(2,'two','shared lease',0,2,?1)", [original]).unwrap();
            }
            st.db.execute_batch(&format!("CREATE TRIGGER fail_shortening_notice BEFORE INSERT ON notices WHEN NEW.agent_id={} AND NEW.text LIKE 'Lock % was shortened%' BEGIN SELECT RAISE(ABORT,'shortening notice failed'); END;", if shared {2} else {1})).unwrap();
        }
        let project_before = app.project_view(1).unwrap();
        let config_before = config.map(|id| app.config_view(id).unwrap());
        let snapshot = || {
            let st = app.lock();
            rows(
                &st.db,
                "SELECT name,value FROM view_revisions ORDER BY name",
                [],
            )
            .unwrap()
        };
        let before = snapshot();
        let settings = Settings {
            max_lock_ttl_secs: 1,
            ..Settings::default()
        };
        let save = || match config {
            Some(id) => app.put_config(id, Some("updated"), settings.clone(), "user"),
            None => app.set_project_config(1, None, Some(settings.clone()), "user"),
        };
        assert!(save().unwrap_err().1.contains("shortening notice failed"));
        assert_eq!(app.project_view(1).unwrap(), project_before);
        assert_eq!(config.map(|id| app.config_view(id).unwrap()), config_before);
        assert_eq!(
            snapshot(),
            before,
            "lease, notices and activity revisions roll back too"
        );
        assert_eq!(lock(&app.lock(), "one").1, Some(original));
        if shared {
            assert_eq!(lock(&app.lock(), "two").1, Some(original));
        }
        app.lock()
            .db
            .execute_batch("DROP TRIGGER fail_shortening_notice")
            .unwrap();
        save().unwrap();
        assert_eq!(app.settings(Some(1)).max_lock_ttl_secs, 1);
        assert!(lock(&app.lock(), "one").1.unwrap() <= now() + 1);
        if shared {
            assert_eq!(app.settings(Some(2)).max_lock_ttl_secs, 1);
            assert!(lock(&app.lock(), "two").1.unwrap() <= now() + 1);
        }
    }
}

#[test]
fn config_create_and_remove_roll_back_when_activity_cannot_be_saved() {
    let app = app_with_two_projects();
    let id = app
        .add_config("saved", Settings::default(), "user")
        .unwrap();
    app.lock().db.execute_batch("CREATE TRIGGER fail_config_activity BEFORE INSERT ON activity BEGIN SELECT RAISE(ABORT,'config log failed'); END;").unwrap();
    assert!(
        app.add_config("not saved", Settings::default(), "user")
            .unwrap_err()
            .1
            .contains("config log failed")
    );
    assert!(
        app.remove_config(id, "user")
            .unwrap_err()
            .1
            .contains("config log failed")
    );
    assert_eq!(app.config_view(id).unwrap()["name"], "saved");
    assert_eq!(
        app.lock()
            .db
            .query_row(
                "SELECT count(*) FROM global.configs WHERE name='not saved'",
                [],
                |row| row.get::<_, i64>(0)
            )
            .unwrap(),
        0
    );
    app.lock()
        .db
        .execute_batch("DROP TRIGGER fail_config_activity")
        .unwrap();
    app.add_config("not saved", Settings::default(), "user")
        .unwrap();
    app.remove_config(id, "user").unwrap();
}

#[test]
fn config_write_errors_are_not_reported_as_duplicate_names() {
    let app = app_with_two_projects();
    let id = app
        .add_config("original", Settings::default(), "user")
        .unwrap();
    app.add_config("taken", Settings::default(), "user")
        .unwrap();
    let duplicate = app
        .put_config(id, Some("taken"), Settings::default(), "user")
        .unwrap_err();
    assert_eq!(duplicate.0, 409);
    assert!(duplicate.1.contains("already a config"));
    app.lock().db.execute_batch("CREATE TRIGGER global.fail_config_write BEFORE UPDATE ON configs BEGIN SELECT RAISE(ABORT,'injected config write failure'); END;").unwrap();
    let error = app
        .put_config(id, None, Settings::default(), "user")
        .unwrap_err();
    assert_eq!(error.0, 500);
    assert!(error.1.contains("injected config write failure"));
    assert_eq!(app.config_view(id).unwrap()["name"], "original");
    app.lock()
        .db
        .execute_batch("DROP TRIGGER fail_config_write")
        .unwrap();
    app.put_config(id, Some("updated"), Settings::default(), "user")
        .unwrap();
    assert_eq!(app.config_view(id).unwrap()["name"], "updated");
}

#[test]
fn existing_project_locks_report_enabled_by_default() {
    let app = app_with_two_projects();
    app.new_lock(1, "device", "Use the device").unwrap();
    let record = app
        .lock_view(LockLookup::Name("device".into()), Some(1))
        .unwrap();
    assert_eq!(record["disabled"], false);
    assert_eq!(
        app.locks_page(Some(1), PageQuery::default()).unwrap()["items"][0]["disabled"],
        false
    );
}

#[test]
fn disabling_a_project_lock_preserves_the_lease_and_cancels_existing_waiters() {
    let app = app_with_two_projects();
    app.lock()
        .db
        .execute("UPDATE agents SET project=1,state='working'", [])
        .unwrap();
    app.new_lock(1, "device", "Device").unwrap();
    app.acquire(1, "device", 0, Some(90)).unwrap();
    let original = lock(&app.lock(), "device");
    let before = app.locks_page(Some(1), PageQuery::default()).unwrap()["revision"].clone();
    let waiting = app.clone();
    let waiter = std::thread::spawn(move || waiting.acquire(2, "device", 20, None));
    let deadline = Instant::now() + Duration::from_secs(2);
    while !app
        .lock()
        .queues
        .get(&(1, "device".into()))
        .is_some_and(|q| q.contains(&2))
    {
        assert!(Instant::now() < deadline, "acquisition did not queue");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(app.set_lock_enabled(1, "device", false, None).unwrap());
    assert!(!app.set_lock_enabled(1, "device", false, None).unwrap());
    assert_eq!(lock(&app.lock(), "device"), original);
    let view = app
        .lock_view(LockLookup::Name("device".into()), Some(1))
        .unwrap();
    assert_eq!(view["disabled"], true);
    assert_eq!(view["holder"], 1);
    assert_eq!(view["queue"], json!([]));
    assert_ne!(
        app.overview(Some(1), None).unwrap()["revisions"]["locks"],
        before
    );
    for agent in [1, 2] {
        let error = app.acquire(agent, "device", 0, Some(10)).unwrap_err();
        assert_eq!(error.0, 409);
        assert!(error.1.contains("disabled"));
    }
    let notices = rows(
        &app.lock().db,
        "SELECT text FROM notices WHERE agent_id=1",
        [],
    )
    .unwrap();
    assert_eq!(notices.len(), 1);
    assert!(notices[0]["text"].as_str().unwrap().contains("disabled"));
    assert!(app.set_lock_enabled(1, "device", true, None).unwrap());
    app.release(1, "device").unwrap();
    let error = waiter.join().unwrap().unwrap_err();
    assert_eq!(error.0, 409);
    assert!(error.1.contains("disabled"));
    assert!(app.acquire(2, "device", 0, None).is_ok());
}

#[test]
fn project_lock_waiter_cannot_rejoin_or_disturb_a_new_queue_after_reenable() {
    let app = app_with_two_projects();
    app.lock()
        .db
        .execute("UPDATE agents SET project=1,state='working'", [])
        .unwrap();
    app.new_lock(1, "device", "Device").unwrap();
    app.acquire(1, "device", 0, None).unwrap();
    let waiting = app.clone();
    let waiter = std::thread::spawn(move || waiting.acquire(2, "device", 10, None));
    let key = (1, "device".to_owned());
    let deadline = Instant::now() + Duration::from_secs(2);
    while !app.lock().queues.contains_key(&key) {
        assert!(Instant::now() < deadline, "acquisition did not queue");
        std::thread::sleep(Duration::from_millis(5));
    }
    // Model all three operations beating the sleeping request to the mutex.
    {
        let mut st = app.lock();
        st.set_local_lock_enabled(1, "device", false, None).unwrap();
        st.set_local_lock_enabled(1, "device", true, None).unwrap();
        st.release_lock(1, "device", None).unwrap();
        st.queues.insert(key.clone(), vec![2]); // a fresh request by the same agent
    }
    app.cv.notify_all();
    assert!(waiter.join().unwrap().unwrap_err().1.contains("disabled"));
    let st = app.lock();
    assert_eq!(st.queues.get(&key), Some(&vec![2]));
    assert_eq!(lock(&st, "device").0, None);
}

#[test]
fn disabled_project_lock_availability_tracks_release_expiry_and_enable() {
    let app = app_with_two_projects();
    let watch = LockWatch {
        name: "device".into(),
        global: false,
    };
    let available = || app.lock().lock_available(1, &watch).unwrap();
    let last_event = || {
        rows(&app.lock().db,
            "SELECT kind,json_extract(details,'$.available') available FROM events WHERE lock='device' ORDER BY id DESC LIMIT 1",
            []).unwrap().remove(0)
    };
    app.lock()
        .db
        .execute("UPDATE agents SET state='working' WHERE id=1", [])
        .unwrap();
    app.new_lock(1, "device", "Device").unwrap();
    assert!(available());
    for expire in [false, true] {
        app.acquire(1, "device", 0, None).unwrap();
        app.set_lock_enabled(1, "device", false, None).unwrap();
        assert!(!available());
        app.set_lock_enabled(1, "device", true, None).unwrap();
        assert_eq!(last_event(), json!({"kind":"lock.enabled","available":0}));
        assert!(!available());
        app.set_lock_enabled(1, "device", false, None).unwrap();
        if expire {
            app.lock()
                .db
                .execute("UPDATE locks SET expires_at=0", [])
                .unwrap();
            assert!(app.lock().expire_locks().unwrap());
            assert_eq!(last_event(), json!({"kind":"lock.expired","available":0}));
        } else {
            app.free(1, "device", "user").unwrap();
            assert_eq!(last_event(), json!({"kind":"lock.released","available":0}));
        }
        assert!(!available());
        app.set_lock_enabled(1, "device", true, None).unwrap();
        assert!(available());
        assert_eq!(last_event(), json!({"kind":"lock.enabled","available":1}));
    }
}

#[test]
fn failed_disable_rolls_back_the_policy_and_holder_notice() {
    let app = app_with_two_projects();
    hold(&app.lock(), "device", 1, Some(now() + 60));
    app.lock()
        .db
        .execute_batch(
            "CREATE TEMP TRIGGER reject_switch_log BEFORE INSERT ON activity
            BEGIN SELECT RAISE(ABORT,'switch rejected'); END;",
        )
        .unwrap();
    let error = app.set_lock_enabled(1, "device", false, None).unwrap_err();
    assert_eq!(error.0, 500);
    let st = app.lock();
    assert!(!App::lock_row(&st, 1, "device").unwrap().disabled);
    for table in ["lock_controls", "notices"] {
        assert!(
            rows(&st.db, &format!("SELECT * FROM {table}"), [])
                .unwrap()
                .is_empty()
        );
    }
    assert!(
        rows(
            &st.db,
            "SELECT id FROM events WHERE kind='lock.disabled'",
            []
        )
        .unwrap()
        .is_empty()
    );
}

#[test]
fn queued_acquisition_rechecks_the_ttl_ceiling_and_leaves_the_queue_on_rejection() {
    let app = app_with_two_projects();
    app.lock()
        .db
        .execute("UPDATE agents SET state='working',project=1", [])
        .unwrap();
    custom(&app, 1, |s| s.max_lock_ttl_secs = 60);
    app.new_lock(1, "schema", "x").unwrap();
    app.acquire(1, "schema", 0, Some(60)).unwrap();
    let waiter_app = app.clone();
    let waiter = std::thread::spawn(move || waiter_app.acquire(2, "schema", 5, Some(60)));
    let deadline = Instant::now() + Duration::from_secs(2);
    while !app
        .lock()
        .queues
        .get(&(1, "schema".into()))
        .is_some_and(|q| q.contains(&2))
    {
        assert!(Instant::now() < deadline, "waiter did not queue");
        std::thread::sleep(Duration::from_millis(5));
    }
    let s = Settings {
        max_lock_ttl_secs: 30,
        ..Settings::default()
    };
    app.set_project_config(1, None, Some(s), "user").unwrap();
    let error = waiter.join().unwrap().unwrap_err();
    assert_eq!(error.0, 400);
    assert!(error.1.contains("1–30 seconds"));
    assert!(app.lock().queues[&(1, "schema".into())].is_empty());
    assert_eq!(lock(&app.lock(), "schema").0, Some(1));
}

#[test]
fn queued_lock_request_cannot_cross_into_another_working_turn() {
    for changed in ["turns=turns+1", "pid=77"] {
        let app = app_with_two_projects();
        app.lock()
            .db
            .execute("UPDATE agents SET state='working',project=1", [])
            .unwrap();
        app.new_lock(1, "schema", "turn-bound request").unwrap();
        app.acquire(1, "schema", 0, None).unwrap();
        let waiting = app.clone();
        let waiter = std::thread::spawn(move || waiting.acquire(2, "schema", 5, None));
        let deadline = Instant::now() + Duration::from_secs(2);
        while !app
            .lock()
            .queues
            .get(&(1, "schema".into()))
            .is_some_and(|queue| queue.contains(&2))
        {
            assert!(Instant::now() < deadline, "request did not queue");
            std::thread::sleep(Duration::from_millis(5));
        }
        {
            let mut st = app.lock();
            // A continuation can end and restart under one mutex hold.
            st.set_state(2, "idle").unwrap();
            st.db
                .execute(
                    &format!("UPDATE agents SET state='working',{changed} WHERE id=2"),
                    [],
                )
                .unwrap();
            st.release_lock(1, "schema", None).unwrap();
        }
        app.cv.notify_all();
        let error = waiter.join().unwrap().unwrap_err();
        assert_eq!(error.0, 409);
        assert!(error.1.contains("working turn changed or stopped"));
        assert!(app.lock().queues[&(1, "schema".into())].is_empty());
        assert_eq!(lock(&app.lock(), "schema").0, None);
        assert!(
            app.acquire(2, "schema", 0, None)
                .unwrap()
                .starts_with("acquired")
        );
    }
}

#[test]
fn excessive_lock_wait_returns_an_error_instead_of_panicking() {
    let app = app_with_two_projects();
    for wait in [i64::MAX as u64, u64::MAX] {
        let error = app.acquire(1, "schema", wait, None).unwrap_err();
        assert_eq!(error.0, 400);
        assert!(error.1.contains("wait is too long"));
    }
}

#[test]
fn failed_queued_acquisition_removes_its_orphaned_queue_entry() {
    let app = app_with_two_projects();
    app.lock()
        .db
        .execute("UPDATE agents SET state='working',project=1", [])
        .unwrap();
    app.new_lock(1, "schema", "queue failure").unwrap();
    app.acquire(1, "schema", 0, None).unwrap();
    let waiting = app.clone();
    let waiter = std::thread::spawn(move || waiting.acquire(2, "schema", 5, None));
    let deadline = Instant::now() + Duration::from_secs(2);
    while !app
        .lock()
        .queues
        .get(&(1, "schema".into()))
        .is_some_and(|queue| queue.contains(&2))
    {
        assert!(Instant::now() < deadline, "request did not queue");
        std::thread::sleep(Duration::from_millis(5));
    }
    app.lock().db.execute_batch("CREATE TRIGGER fail_queued_acquire BEFORE UPDATE OF holder ON locks WHEN NEW.holder=2 BEGIN SELECT RAISE(ABORT,'queued write failed'); END;").unwrap();
    app.release(1, "schema").unwrap();
    assert!(
        waiter
            .join()
            .unwrap()
            .unwrap_err()
            .1
            .contains("queued write failed")
    );
    assert!(app.lock().queues[&(1, "schema".into())].is_empty());
    app.lock()
        .db
        .execute_batch("DROP TRIGGER fail_queued_acquire")
        .unwrap();
    assert!(
        app.acquire(1, "schema", 0, None)
            .unwrap()
            .starts_with("acquired")
    );
}

#[test]
fn manual_and_all_pauses_release_locks_without_restoring_ttl() {
    for all in [false, true] {
        let app = app_with_two_projects();
        hold(&app.lock(), "schema", 1, Some(now() + 100));
        if all {
            app.pause_all(None, "user").unwrap();
        } else {
            app.pause(1, "user").unwrap();
        }
        drop(app.wait_stopped(app.lock(), &[1, 2]));
        assert_eq!(lock(&app.lock(), "schema"), (None, None));
        assert_eq!(app.agent_view(1).unwrap()["paused_by"], "user");
        app.resume(1, "user").unwrap();
        assert!(app.agent_view(1).unwrap()["paused_by"].is_null());
        assert_eq!(app.lock().agent(1).unwrap().state, "idle");
        assert_eq!(lock(&app.lock(), "schema"), (None, None));
    }
}

#[test]
fn a_lock_already_past_its_ttl_is_released() {
    let mut st = st();
    hold(&st, "late", 1, Some(now() - 1));
    st.expire_locks().unwrap();
    assert_eq!(lock(&st, "late"), (None, None));
    let text = st.take_updates(1).unwrap();
    assert!(
        text.contains("You no longer hold lock `late`: its TTL ran out"),
        "{text}"
    );
}

#[test]
fn lock_expiry_and_forced_release_keep_the_lease_until_notice_can_commit() {
    let mut st = st();
    hold(&st, "expiring", 1, Some(now() - 1));
    st.db.execute_batch("CREATE TRIGGER fail_lock_notice BEFORE INSERT ON notices BEGIN SELECT RAISE(ABORT,'loss notice failed'); END;").unwrap();
    assert!(
        st.expire_locks()
            .unwrap_err()
            .1
            .contains("loss notice failed")
    );
    assert_eq!(lock(&st, "expiring").0, Some(1));
    assert_eq!(
        st.db
            .query_row(
                "SELECT count(*) FROM events WHERE kind='lock.expired'",
                [],
                |row| row.get::<_, i64>(0)
            )
            .unwrap(),
        0
    );
    st.db
        .execute_batch("DROP TRIGGER fail_lock_notice")
        .unwrap();
    assert!(st.expire_locks().unwrap());
    assert_eq!(lock(&st, "expiring").0, None);
    assert!(!st.expire_locks().unwrap());
    assert_eq!(
        st.db
            .query_row("SELECT count(*) FROM notices WHERE agent_id=1", [], |row| {
                row.get::<_, i64>(0)
            })
            .unwrap(),
        1
    );

    let app = app_with_two_projects();
    hold(&app.lock(), "forced", 1, Some(now() + 60));
    app.lock().db.execute_batch("CREATE TRIGGER fail_lock_notice BEFORE INSERT ON notices BEGIN SELECT RAISE(ABORT,'loss notice failed'); END;").unwrap();
    assert!(
        app.free(1, "forced", "user")
            .unwrap_err()
            .1
            .contains("loss notice failed")
    );
    assert_eq!(lock(&app.lock(), "forced").0, Some(1));
    app.lock()
        .db
        .execute_batch("DROP TRIGGER fail_lock_notice")
        .unwrap();
    app.free(1, "forced", "user").unwrap();
    assert_eq!(lock(&app.lock(), "forced").0, None);
    assert_eq!(
        app.lock()
            .db
            .query_row("SELECT count(*) FROM notices WHERE agent_id=1", [], |row| {
                row.get::<_, i64>(0)
            })
            .unwrap(),
        1
    );
}

#[test]
fn forced_lock_release_rolls_back_when_activity_cannot_commit() {
    let app = app_with_two_projects();
    hold(&app.lock(), "forced-activity", 1, Some(now() + 600));
    let snapshot = |st: &St| {
        (
            lock(st, "forced-activity"),
            rows(&st.db, "SELECT * FROM notices ORDER BY id", []).unwrap(),
            rows(&st.db, "SELECT * FROM events ORDER BY id", []).unwrap(),
            rows(&st.db, "SELECT * FROM activity ORDER BY id", []).unwrap(),
        )
    };
    let before = snapshot(&app.lock());
    app.lock().db.execute_batch("CREATE TRIGGER fail_free_activity BEFORE INSERT ON activity BEGIN SELECT RAISE(ABORT,'lock activity write failed'); END;").unwrap();
    let error = app.free(1, "forced-activity", "user").unwrap_err();
    assert_eq!(error.0, 500);
    assert!(error.1.contains("lock activity write failed"));
    assert_eq!(snapshot(&app.lock()), before);
    app.lock()
        .db
        .execute_batch("DROP TRIGGER fail_free_activity")
        .unwrap();
    app.free(1, "forced-activity", "user").unwrap();
    let after = snapshot(&app.lock());
    assert_eq!(after.0, (None, None));
    assert_eq!(after.1.len(), before.1.len() + 1);
    assert_eq!(
        after.1.last().unwrap()["text"],
        "You no longer hold lock `forced-activity`: the user freed it. Acquire it again if you still need it."
    );
    assert_eq!(after.2.len(), before.2.len() + 1);
    assert_eq!(after.2.last().unwrap()["kind"], "lock.released");
    assert_eq!(after.3.len(), before.3.len() + 1);
    assert_eq!(
        after.3.last().unwrap()["what"],
        "freed lock forced-activity (held by agent 1)"
    );
    assert_eq!(app.free(1, "forced-activity", "user").unwrap_err().0, 409);
    assert_eq!(snapshot(&app.lock()), after);
}

#[test]
fn updates_list_senders_never_content_and_only_once() {
    let mut st = st();
    st.db
        .execute(
            "INSERT INTO threads(id,project,title,created_by,created_at) VALUES(1,1,'t',0,0)",
            [],
        )
        .unwrap();
    for a in 1..=3 {
        st.db
            .execute("INSERT INTO members(thread_id,agent_id) VALUES(1,?1)", [a])
            .unwrap();
    }
    for (sender, text) in [(2, "secret plan"), (0, "hi"), (2, "more"), (1, "mine")] {
        st.db
            .execute(
                "INSERT INTO messages(thread_id,sender,text,at) VALUES(1,?1,?2,0)",
                params![sender, text],
            )
            .unwrap();
    }
    let text = st.take_updates(1).unwrap();
    assert_eq!(
        text,
        "[acom] 3 new messages from agent 2, user. Read them with `acom inbox` when you're ready."
    );
    assert_eq!(st.take_updates(1).unwrap(), "");
    assert_eq!(st.pending(3).unwrap().len(), 4);
}

#[test]
fn dated_ids_are_the_same_model_but_versions_differ() {
    assert!(same_model("claude-haiku-4-5", "claude-haiku-4-5-20251001"));
    assert!(same_model("gpt-6-luna", "gpt-6-luna"));
    assert!(!same_model("claude-opus-5", "claude-opus-5-5"));
    assert!(!same_model("claude-fable-5-1", "claude-opus-4-8"));
}

#[test]
fn long_sender_lists_are_cut_in_the_middle() {
    assert_eq!(sender_list(&[2, 0]), "agent 2, user");
    assert_eq!(
        sender_list(&[1, 2, 3, 4, 5, 6, 7, 0]),
        "agent 1, agent 2, agent 3, … agent 7, user"
    );
}

fn save_config(st: &St, id: i64, s: &Settings) {
    st.db
        .execute(
            "INSERT OR REPLACE INTO global.configs(id,name,settings) VALUES(?1,?2,?3)",
            params![
                id,
                format!("config {id}"),
                serde_json::to_string(s).unwrap()
            ],
        )
        .unwrap();
}

fn active_hard(n: Option<f64>) -> Settings {
    let mut s = Settings::default();
    s.limits.active = Limit {
        soft: None,
        hard: n,
    };
    s.limits.active_per_harness.clear();
    s
}

#[test]
fn each_project_has_its_own_limits() {
    // Project 1 has three working agents, project 2 has one.
    let st = st();
    save_config(&st, 2, &active_hard(Some(3.0)));
    st.db.execute("UPDATE projects SET config=2", []).unwrap();
    assert_eq!(
        st.no_room(1, "claude").unwrap().unwrap(),
        "Hard limit reached: 3 active agents (soft none, hard 3)"
    );
    assert_eq!(st.no_room(2, "claude").unwrap(), None);
    assert!(
        st.limits_text(Some(1))
            .unwrap()
            .starts_with("Active agents: 3 (soft none, hard 3)")
    );
    assert!(
        st.limits_text(Some(2))
            .unwrap()
            .starts_with("Active agents: 1 (soft none, hard 3)")
    );

    // An agent that marked itself done no longer takes a slot.
    st.db
        .execute("UPDATE agents SET done_req=1 WHERE id=1", [])
        .unwrap();
    assert_eq!(st.no_room(1, "claude").unwrap(), None);
    st.db.execute("UPDATE agents SET done_req=0", []).unwrap();

    // Project 1 switches to a saved config with no limit; project 2 gets its own.
    save_config(&st, 3, &active_hard(None));
    st.db
        .execute("UPDATE projects SET config=3 WHERE id=1", [])
        .unwrap();
    assert_eq!(st.no_room(1, "claude").unwrap(), None);
    assert!(
        st.limits_text(Some(1))
            .unwrap()
            .starts_with("Active agents: 3 (no limit)")
    );
    let custom = serde_json::to_string(&active_hard(Some(1.0))).unwrap();
    st.db
        .execute(
            "UPDATE projects SET config=NULL, custom=?1 WHERE id=2",
            [custom],
        )
        .unwrap();
    assert!(st.no_room(2, "claude").unwrap().is_some());
    // The Default config is unchanged for everyone else.
    assert_eq!(st.settings_for(None), Settings::default());
}

/// A real App on a temporary database, with two projects and one idle claude agent each
/// (agent 1 in project 1, agent 2 in project 2). Nothing here starts a process.
fn app_with_two_projects() -> Arc<App> {
    let home = std::env::temp_dir().join(format!("acom-test-{}", crate::harness::new_uuid()));
    let app = App::open(home, "http://127.0.0.1:0".into()).unwrap();
    {
        let st = app.lock();
        st.db
                .execute_batch(
                    "INSERT INTO projects(id,path,name,created_at) VALUES(1,'/p1','p1',0),(2,'/p2','p2',0);
                     INSERT INTO agents(id,project,name,task,harness,model,effort,state,launched_by,launched_at)
                       VALUES(1,1,'a','t','claude','m','e','idle',0,0),(2,2,'b','t','claude','m','e','idle',0,0);",
                )
                .unwrap();
    }
    app
}

#[test]
fn safeguards_count_only_failed_turns_and_unresolved_workers_per_project_and_provider() {
    let app = app_with_two_projects();
    let rule = safeguards::CrashThresholds {
        unresolved: Some(2),
        failures: Some(2),
        window_secs: Some(60),
    };
    custom(&app, 1, |s| {
        s.limits
            .provider_crashes
            .insert("claude".into(), rule.clone());
    });
    let limits = app.settings(Some(1)).limits;
    {
        let st = app.lock();
        for id in [1, 1, 2] {
            st.remember_crash(id, &st.agent(id).unwrap()).unwrap();
        }
        for (project, agent, kind, provider, seconds) in [
            (1, 1, "agent.failed", "claude", 1),
            (1, 1, "agent.failed", "claude", 61),
            (1, 1, "agent.failed", "codex", 1),
            (2, 2, "agent.failed", "claude", 1),
            (1, 1, "agent.state", "claude", 1),
        ] {
            st.db.execute("INSERT INTO events(project,at,kind,actor,agent,details) VALUES(?1,?2,?3,'acom',?4,?5)",
                    params![project,now()-seconds,kind,agent,json!({"harness":provider}).to_string()]).unwrap();
        }
        assert!(
            safeguards::provider_hold(&st, 1, "claude", &limits)
                .unwrap()
                .is_none()
        );
        st.event(
            1,
            Some(1),
            None,
            "agent.failed",
            "acom",
            json!({"harness":"claude"}),
        )
        .unwrap();
        let why = safeguards::provider_hold(&st, 1, "claude", &limits)
            .unwrap()
            .unwrap();
        assert!(why.contains("2/2 failures in 60s"), "{why}");
        assert!(!why.contains("unresolved workers"));
        assert!(
            safeguards::provider_hold(&st, 2, "claude", &limits)
                .unwrap()
                .is_none()
        );
        st.db
            .execute("UPDATE agents SET state='working' WHERE id=1", [])
            .unwrap();
    }
    app.turn_ended(1, 0, true, None).unwrap();
    {
        let st = app.lock();
        assert!(
            safeguards::provider_hold(&st, 1, "claude", &limits)
                .unwrap()
                .is_some(),
            "recovery must not erase the rolling count"
        );
        assert_eq!(
            st.db
                .query_row(
                    "SELECT count(*) FROM worker_crashes WHERE agent=1",
                    [],
                    |r| r.get::<_, i64>(0)
                )
                .unwrap(),
            0
        );
        st.db
            .execute("UPDATE events SET at=at-61 WHERE kind='agent.failed'", [])
            .unwrap();
        assert!(
            safeguards::provider_hold(&st, 1, "claude", &limits)
                .unwrap()
                .is_none()
        );
    }
}

#[test]
fn safeguards_accepted_attempts_follow_the_replaced_worker() {
    let app = app_with_two_projects();
    custom(&app, 1, |s| s.limits.delegated_crash_retries = Some(1));
    let mut st = app.lock();
    st.db.execute_batch("UPDATE agents SET state='crashed' WHERE id=1;
            INSERT INTO agents(id,project,name,task,harness,model,effort,state,launched_by,launched_at)
            VALUES(3,1,'Successor','task','codex','model','medium','done',1,0)").unwrap();
    st.atomic(|st| {
        safeguards::record(st, 1, "claude")?;
        safeguards::delegated_recovery(st, 1)?;
        App::commit_replacement(st, 1, 3)
    })
    .unwrap();
    safeguards::record(&st, 3, "codex").unwrap();
    let why = safeguards::delegated_recovery(&st, 3).unwrap_err().1;
    assert!(why.contains("1/1"), "{why}");
    let remaining: i64 = st
        .db
        .query_row(
            "SELECT count(*) FROM worker_crashes WHERE agent=1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(remaining, 0);
    safeguards::validate_archive(&st.db).unwrap();
}

#[test]
fn safeguards_pending_automatic_replacement_rechecks_creation_budget() {
    let app = app_with_two_projects();
    let set_budget = |max| {
        custom(&app, 1, |s| {
            s.limits.max_agents_created = Some(max);
            s.crash_retries.insert(
                "gpt-6-sol".into(),
                RetryRule {
                    harness: "claude".into(),
                    model: "claude-opus-5-5".into(),
                    same_model_retries: 0,
                },
            );
        })
    };
    set_budget(1);
    app.lock()
        .db
        .execute(
            "UPDATE agents SET harness='codex',model='gpt-6-sol',effort='medium' WHERE id=1",
            [],
        )
        .unwrap();
    record_test_crash(&app, 1);
    app.tick().unwrap();
    let view = app.agent_view(1).unwrap();
    assert_eq!(view["state"], "crashed");
    assert!(
        view["retry"]["blocked"]
            .as_str()
            .unwrap()
            .contains("creation budget")
    );
    set_budget(2);
    app.tick().unwrap();
    let original = app.agent_view(1).unwrap();
    assert_eq!(original["state"], "replaced");
    let next = original["retry"]["replacement"].as_i64().unwrap();
    assert!(next > 2);
    assert!(
        app.agent_view(next).unwrap()["limits"]
            .as_str()
            .unwrap()
            .contains("2/2 used")
    );
}

#[test]
fn usage_schedule_rolls_back_reservations_if_a_later_provider_fails() {
    let app = app_with_two_projects();
    app.lock()
        .db
        .execute_batch(
            "INSERT INTO global.usage_checks(provider,next_check) VALUES('claude',0),('codex',0);
             CREATE TEMP TRIGGER reject_usage_reservation BEFORE UPDATE ON global.usage_checks
             WHEN NEW.provider='codex' BEGIN SELECT RAISE(ABORT,'reservation rejected'); END;",
        )
        .unwrap();
    // Both providers are due. Failure must occur before any external check starts.
    assert!(crate::usage::schedule(&app).is_err());
    let st = app.lock();
    let checks = rows(&st.db,
            "SELECT provider,in_flight,attempted_at,next_check FROM global.usage_checks ORDER BY provider", []).unwrap();
    for check in checks {
        assert_eq!(check["in_flight"], 0, "{check}");
        assert!(check["attempted_at"].is_null(), "{check}");
        assert_eq!(check["next_check"], 0, "{check}");
    }
}

#[test]
fn overview_invalidates_on_each_collection_dependency() {
    let app = app_with_two_projects();
    for (key, mutation) in [
        (
            "agents",
            "INSERT INTO events(project,at,kind,actor,agent,details) VALUES(1,1,'agent.status','user',1,'{}')",
        ),
        (
            "threads",
            "INSERT OR REPLACE INTO thread_filters VALUES(1,'working','','active')",
        ),
    ] {
        let before = app.overview(Some(1), None).unwrap();
        app.lock().db.execute(mutation, []).unwrap();
        let fresh = app.overview(Some(1), None).unwrap();
        assert_ne!(before["revisions"][key], fresh["revisions"][key]);
        let polled = app.overview(Some(1), before["revision"].as_str()).unwrap();
        assert_eq!(polled["revisions"][key], fresh["revisions"][key], "{key}");
    }
}

#[test]
fn overview_invalidates_when_only_token_reporting_state_changes() {
    let app = app_with_two_projects();
    {
        let st = app.lock();
        st.db
            .execute(
                "UPDATE agents SET harness='codex',state='working' WHERE id=1",
                [],
            )
            .unwrap();
        tokens::begin(&st, 1, None).unwrap();
    }
    for finalized in [false, true] {
        let before = app.overview(Some(1), None).unwrap();
        let agent_revision: i64 = app
            .lock()
            .db
            .query_row(
                "SELECT value FROM view_revisions WHERE name='agents'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        app.record_tokens(
            1,
            crate::harness::TokenUsage {
                source: crate::harness::TokenSource::CodexSession { finalized },
                counts: [Some(0); 4],
                total: Some(0),
            },
        )
        .unwrap();
        assert_eq!(
            app.lock()
                .db
                .query_row(
                    "SELECT value FROM view_revisions WHERE name='agents'",
                    [],
                    |r| r.get::<_, i64>(0)
                )
                .unwrap(),
            agent_revision
        );
        let after = app.overview(Some(1), before["revision"].as_str()).unwrap();
        assert_ne!(
            after["unchanged"], true,
            "ledger-only change must reach the normal UI polling path"
        );
        assert_ne!(after["revisions"]["agents"], before["revisions"]["agents"]);
    }
}

#[test]
fn confirmed_native_sessions_drive_resume_and_do_not_duplicate_accounting_prefixes() {
    let app = app_with_two_projects();
    app.lock()
        .db
        .execute(
            "UPDATE agents SET harness='codex',session_id='a' WHERE id=1",
            [],
        )
        .unwrap();
    for (reported, total) in [("a", 10), ("b", 2), ("b", 3)] {
        let session = app.lock().agent(1).unwrap().session;
        tokens::begin(&app.lock(), 1, session.as_deref()).unwrap();
        app.set_session(1, reported).unwrap();
        app.record_tokens(
            1,
            crate::harness::TokenUsage {
                source: crate::harness::TokenSource::CodexSession { finalized: true },
                counts: [Some(total), Some(0), Some(0), Some(0)],
                total: Some(total),
            },
        )
        .unwrap();
        tokens::finish(&app.lock(), 1).unwrap();
    }
    assert_eq!(app.lock().agent(1).unwrap().session.as_deref(), Some("b"));
    assert_eq!(app.agent_view(1).unwrap()["total_tokens"], 13);
}

#[test]
fn overview_separates_project_actions_from_global_counts() {
    let app = app_with_two_projects();
    app.lock().db.execute_batch("UPDATE agents SET state='paused',pause_reason='restart',pause_from='idle' WHERE id=2;
            INSERT INTO agents(id,project,name,task,harness,model,effort,state,launched_by,launched_at,pause_reason,pause_from)
            VALUES(3,1,'done','t','claude','m','e','done',0,0,NULL,NULL),
                  (4,1,'manual','t','claude','m','e','paused',0,0,'user','idle'),
                  (5,2,'closed','t','claude','m','e','closed',0,0,NULL,NULL);").unwrap();
    let first = app.overview(Some(1), None).unwrap();
    assert_eq!(first["pause_eligible"], 2);
    assert_eq!(first["resume_eligible"], 2);
    assert_eq!(first["restart_paused"], 1);
    assert_eq!(
        first["project_actions"],
        json!({"pause_eligible":2,"resume_eligible":1,"restart_paused":0})
    );
    assert_eq!(
        app.overview(Some(2), None).unwrap()["project_actions"],
        json!({"pause_eligible":0,"resume_eligible":1,"restart_paused":1})
    );
    assert_eq!(
        app.overview(None, None).unwrap()["project_actions"],
        first["project_actions"]
    );
    app.lock()
        .db
        .execute_batch("DELETE FROM agents; DELETE FROM projects;")
        .unwrap();
    assert_eq!(
        app.overview(None, None).unwrap()["project_actions"],
        json!({"pause_eligible":0,"resume_eligible":0,"restart_paused":0})
    );
}

#[test]
fn project_bulk_controls_leave_other_projects_untouched() {
    let app = app_with_two_projects();
    {
        let st = app.lock();
        hold(&st, "own", 1, Some(now() + 120));
        st.db
            .execute(
                "INSERT INTO locks(project,name,about,created_at,holder,acquired_at,expires_at)
                VALUES(2,'foreign','',0,2,0,?1)",
                [now() + 120],
            )
            .unwrap();
    }
    assert_eq!(app.pause_all(Some(1), "user").unwrap()["ids"], json!([1]));
    drop(app.wait_stopped(app.lock(), &[1]));
    {
        let st = app.lock();
        assert_eq!(st.agent(1).unwrap().state, "paused");
        assert_eq!(st.agent(2).unwrap().state, "idle");
        assert_eq!(lock(&st, "own").0, None);
        assert_eq!(
            st.db
                .query_row("SELECT holder FROM locks WHERE project=2", [], |r| r
                    .get::<_, i64>(0))
                .unwrap(),
            2
        );
        assert_eq!(
            st.db
                .query_row("SELECT pause_reason FROM agents WHERE id=1", [], |r| r
                    .get::<_, String>(
                    0
                ))
                .unwrap(),
            "user"
        );
    }
    assert_eq!(app.resume_all(Some(2), "user").unwrap()["ids"], json!([]));
    assert_eq!(app.resume_all(Some(1), "user").unwrap()["ids"], json!([1]));
    assert_eq!(app.pause_all(None, "user").unwrap()["ids"], json!([1, 2]));
    drop(app.wait_stopped(app.lock(), &[1, 2]));
    assert_eq!(app.resume_all(None, "user").unwrap()["ids"], json!([1, 2]));
    assert!(app.lock().procs.is_empty());
}

#[test]
fn bulk_resume_reports_partial_results_and_attempts_later_agents() {
    let app = app_with_two_projects();
    app.lock().db.execute_batch(
            "UPDATE agents SET state='paused',pause_reason='user',pause_from='idle' WHERE id=1;
             INSERT INTO agents(id,project,name,task,harness,model,effort,state,launched_by,launched_at,pause_reason,pause_from)
             VALUES(3,1,'fails','t','codex','gpt-6-sol','medium','paused',0,0,'user','working'),
                   (4,1,'later','t','claude','m','e','paused',0,0,'user','idle');"
        ).unwrap();
    let result = serde_json::to_value(app.resume_all(Some(1), "user").unwrap()).unwrap();
    assert_eq!(result["ids"], json!([1, 4]));
    assert_eq!(result["errors"].as_array().unwrap().len(), 1);
    assert!(result["errors"][0].as_str().unwrap().contains("agent 3:"));
    assert_eq!(app.agent_view(1).unwrap()["state"], "idle");
    assert_eq!(app.agent_view(3).unwrap()["state"], "paused");
    assert_eq!(app.agent_view(4).unwrap()["state"], "idle");
    assert_start_issue(&app, 3, "resume", 1);
}

#[test]
fn bulk_pause_reports_partial_results_and_attempts_later_agents() {
    let app = app_with_two_projects();
    app.lock().db.execute_batch(
            "INSERT INTO agents(id,project,name,task,harness,model,effort,state,launched_by,launched_at)
             VALUES(3,1,'fails','t','claude','m','e','idle',0,0),
                   (4,1,'later','t','claude','m','e','idle',0,0);
             CREATE TRIGGER reject_middle_pause BEFORE UPDATE OF state ON agents
             WHEN NEW.id=3 AND NEW.state='paused' BEGIN SELECT RAISE(ABORT,'synthetic pause failure'); END;"
        ).unwrap();
    let result = serde_json::to_value(app.pause_all(Some(1), "user").unwrap()).unwrap();
    assert_eq!(result["ids"], json!([1, 4]));
    assert_eq!(result["errors"].as_array().unwrap().len(), 1);
    assert!(result["errors"][0].as_str().unwrap().contains("agent 3:"));
    assert_eq!(app.agent_view(1).unwrap()["state"], "paused");
    assert_eq!(app.agent_view(3).unwrap()["state"], "idle");
    assert_eq!(app.agent_view(4).unwrap()["state"], "paused");
    drop(app.wait_stopped(app.lock(), &[1, 4]));
}

#[test]
fn project_restart_resume_scopes_agents_and_cleanup_warnings() {
    let app = app_with_two_projects();
    {
        let st = app.lock();
        st.db.execute_batch("UPDATE agents SET state='paused',pause_reason='restart',pause_from='idle';
                INSERT INTO agents(id,project,name,task,harness,model,effort,state,launched_by,launched_at,pause_reason,pause_from)
                VALUES(3,1,'manual','t','claude','m','e','paused',0,0,'user','idle'),
                      (4,1,'limited','t','claude','m','e','paused',0,0,'limit','idle');
                INSERT INTO locks(project,name,about,created_at,holder,acquired_at)
                VALUES(2,'foreign','',0,2,0);").unwrap();
    }
    let result = app.resume_restart(Some(1), "user").unwrap();
    assert_eq!(result, json!({"ids":[1],"errors":[],"warnings":[]}));
    assert_eq!(app.lock().agent(1).unwrap().state, "idle");
    for id in [2, 3, 4] {
        assert_eq!(app.lock().agent(id).unwrap().state, "paused");
    }
    app.lock()
        .db
        .execute("UPDATE locks SET holder=NULL WHERE project=2", [])
        .unwrap();
    assert_eq!(
        app.resume_restart(Some(2), "user").unwrap()["ids"],
        json!([2])
    );
    assert_eq!(
        app.resume_all(Some(1), "user").unwrap()["ids"],
        json!([3, 4])
    );
    assert!(app.lock().procs.is_empty());
}

#[test]
fn bulk_controls_reject_invalid_project_before_any_changes() {
    let app = app_with_two_projects();
    let snapshot = || {
        let st = app.lock();
        json!([
            rows(&st.db, "SELECT * FROM agents ORDER BY id", []).unwrap(),
            rows(&st.db, "SELECT * FROM events ORDER BY id", []).unwrap(),
            rows(&st.db, "SELECT * FROM activity ORDER BY id", []).unwrap(),
        ])
    };
    let before = snapshot();
    for project in [-1, 0, 999] {
        let expected = if project > 0 { 404 } else { 400 };
        assert_eq!(
            app.pause_all(Some(project), "user").unwrap_err().0,
            expected
        );
        assert_eq!(
            app.resume_all(Some(project), "user").unwrap_err().0,
            expected
        );
        assert_eq!(
            app.resume_restart(Some(project), "user").unwrap_err().0,
            expected
        );
        assert_eq!(snapshot(), before);
    }
    assert!(app.lock().stopping_agents.is_empty());
    assert!(app.lock().procs.is_empty());
}

#[test]
fn newer_hold_invalidates_a_resume_waiting_for_cleanup() {
    let app = app_with_two_projects();
    let through = {
        let mut st = app.lock();
        st.db.execute("UPDATE agents SET state='paused',pause_reason='limit',pause_from='idle',paused_at=1 WHERE id=1", []).unwrap();
        st.stopping_agents.insert(1);
        st.db
            .query_row("SELECT max(id) FROM events", [], |r| r.get::<_, i64>(0))
            .unwrap()
    };
    app.keep_paused(1, "user").unwrap();
    let mut st = app.lock();
    assert!(st.stopping_agents.remove(&1));
    assert!(!App::unchanged_pause(&st, 1, Some(1), RESUME_ELIGIBLE, through).unwrap());
    drop(st);
    assert_eq!(app.resume_all(Some(1), "user").unwrap()["ids"], json!([1]));
    assert_eq!(app.lock().agent(1).unwrap().state, "idle");
}

#[test]
fn bulk_resume_recheck_preserves_newer_lifecycle_actions() {
    let app = app_with_two_projects();
    let st = app.lock();
    st.db
        .execute(
            "UPDATE agents SET state='paused',pause_reason='restart',pause_from='idle',paused_at=1",
            [],
        )
        .unwrap();
    let through: i64 = st
        .db
        .query_row("SELECT max(id) FROM events", [], |r| r.get(0))
        .unwrap();
    assert!(App::unchanged_pause(&st, 1, Some(1), RESUME_ELIGIBLE, through).unwrap());
    assert!(!App::unchanged_pause(&st, 1, Some(2), RESUME_ELIGIBLE, through).unwrap());
    st.db
        .execute("UPDATE agents SET status_text='updated' WHERE id=1", [])
        .unwrap();
    st.db
        .execute("UPDATE agents SET state='idle' WHERE id=2", [])
        .unwrap();
    assert!(App::unchanged_pause(&st, 1, Some(1), RESUME_ELIGIBLE, through).unwrap());
    st.db
        .execute("UPDATE agents SET pause_reason='user' WHERE id=1", [])
        .unwrap();
    assert!(!App::unchanged_pause(&st, 1, Some(1), RESTART_PAUSED, through).unwrap());
    for state in ["closed", "crashed", "idle", "done", "paused"] {
        st.db
            .execute("UPDATE agents SET state=?1 WHERE id=1", [state])
            .unwrap();
        assert!(
            !App::unchanged_pause(&st, 1, Some(1), RESUME_ELIGIBLE, through).unwrap(),
            "{state}"
        );
    }
    // A second pause can have the same timestamp/reason as the first one.
    st.db
        .execute("UPDATE agents SET pause_reason='restart' WHERE id=1", [])
        .unwrap();
    assert!(!App::unchanged_pause(&st, 1, None, RESTART_PAUSED, through).unwrap());
    assert_eq!(st.agent(1).unwrap().state, "paused");
}

#[test]
fn shutdown_preserves_pause_reasons_and_releases_paused_locks() {
    let app = app_with_two_projects();
    {
        let st = app.lock();
        st.db.execute_batch("UPDATE agents SET state='working' WHERE id=1;
                INSERT INTO agents(id,project,name,task,harness,model,effort,state,launched_by,launched_at,pause_reason,pause_from)
                VALUES(3,1,'manual','t','claude','m','e','paused',0,0,'user','idle'),
                      (4,2,'limited','t','claude','m','e','paused',0,0,'limit','idle');
                INSERT INTO agent_continuations(agent_id,text) VALUES(1,'cancel me');").unwrap();
        hold(&st, "schema", 1, Some(now() + 120));
    }
    app.shutdown().unwrap();
    let st = app.lock();
    let agents = rows(
        &st.db,
        "SELECT id,state,pause_reason FROM agents ORDER BY id",
        [],
    )
    .unwrap();
    assert_eq!(agents[0]["state"], "paused");
    assert_eq!(agents[0]["pause_reason"], "restart");
    assert_eq!(agents[1]["state"], "idle");
    assert_eq!(agents[2]["pause_reason"], "user");
    assert_eq!(agents[3]["pause_reason"], "limit");
    assert_eq!(lock(&st, "schema"), (None, None));
    assert!(!App::has_handoff(&st, 1).unwrap());
    assert_eq!(
        st.db
            .query_row("SELECT count(*) FROM agent_continuations", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
    assert!(st.shutting_down);
    drop(st);
    assert_eq!(app.overview(Some(2), None).unwrap()["restart_paused"], 1);
}

#[test]
fn resume_restart_is_global_and_leaves_other_pause_reasons_and_idle_alone() {
    let app = app_with_two_projects();
    app.lock().db.execute_batch("UPDATE agents SET state='paused',pause_from='idle',pause_reason='restart';
            INSERT INTO agents(id,project,name,task,harness,model,effort,state,launched_by,launched_at,pause_reason,pause_from)
            VALUES(3,1,'manual','t','claude','m','e','paused',0,0,'user','idle'),
                  (4,2,'limited','t','claude','m','e','paused',0,0,'limit','idle'),
                  (5,1,'idle','t','claude','m','e','idle',0,0,NULL,NULL);").unwrap();
    let before = app.overview(Some(1), None).unwrap();
    assert_eq!(before["restart_paused"], 2);
    let result = app.resume_restart(None, "user").unwrap();
    assert_eq!(result["ids"], json!([1, 2]));
    assert_eq!(result["errors"], json!([]));
    assert_eq!(app.lock().agent(3).unwrap().state, "paused");
    assert_eq!(app.lock().agent(4).unwrap().state, "paused");
    assert_eq!(app.lock().agent(5).unwrap().state, "idle");
    let after = app.overview(Some(1), before["revision"].as_str()).unwrap();
    assert_eq!(after["restart_paused"], 0);
    assert_ne!(after["unchanged"], true);
    assert_eq!(app.resume_restart(None, "user").unwrap()["ids"], json!([]));
}

#[test]
fn failed_shutdown_save_still_records_restart_pause_at_worker_exit() {
    let app = app_with_two_projects();
    app.lock()
        .db
        .execute_batch(
            "UPDATE agents SET state='working' WHERE id=1;
            CREATE TRIGGER fail_shutdown BEFORE UPDATE ON agents WHEN NEW.state='paused'
            BEGIN SELECT RAISE(ABORT,'shutdown fixture'); END;",
        )
        .unwrap();
    assert!(app.shutdown().is_err());
    assert!(app.lock().shutting_down);
    app.lock()
        .db
        .execute_batch("DROP TRIGGER fail_shutdown")
        .unwrap();
    app.turn_ended(1, u32::MAX, false, Some("stopped deliberately"))
        .unwrap();
    let state = rows(
        &app.lock().db,
        "SELECT state,pause_reason FROM agents WHERE id=1",
        [],
    )
    .unwrap();
    assert_eq!(state[0]["state"], "paused");
    assert_eq!(state[0]["pause_reason"], "restart");
}

#[test]
fn view_revisions_are_atomic_and_include_quiet_changes() {
    let app = app_with_two_projects();
    let initial = app
        .agents_page(Some(1), None, PageQuery::default())
        .unwrap();
    {
        let mut st = app.lock();
        st.db
            .execute("UPDATE agents SET task=task WHERE id=1", [])
            .unwrap();
        let failed: R<()> = st.atomic(|st| {
            metric_history::record_context(st, 1, 1)?;
            Err(bad("rollback fixture"))
        });
        assert!(failed.is_err());
    }
    let revision = initial["revision"].as_str().unwrap().to_owned();
    assert_eq!(
        app.agents_page(Some(1), None, PageQuery::default())
            .unwrap()["revision"],
        revision
    );
    metric_history::record_context(&app.lock(), 1, 1).unwrap();
    assert_eq!(
        app.agents_page(
            Some(1),
            None,
            PageQuery {
                revision: Some(revision),
                ..Default::default()
            }
        )
        .unwrap_err()
        .0,
        409
    );
    assert_eq!(
        app.overview(Some(1), None).unwrap()["revisions"]["agents"],
        app.agents_page(Some(1), None, PageQuery::default())
            .unwrap()["revision"]
    );
    let locks = app.locks_page(Some(1), PageQuery::default()).unwrap();
    app.lock().queues.insert((1, "waiting".into()), vec![1]);
    let queued = app.locks_page(Some(1), PageQuery::default()).unwrap();
    assert_ne!(locks["revision"], queued["revision"]);
    assert_eq!(
        app.overview(Some(1), None).unwrap()["revisions"]["locks"],
        queued["revision"]
    );
}

#[test]
fn paged_ids_do_not_reuse_deleted_high_water_marks_after_restart() {
    let app = app_with_two_projects();
    // Never wake a real client: only the user belongs to these threads.
    let (thread, _) = app.new_thread(0, Some(1), "first", &[], true, &[]).unwrap();
    let (message, _) = app.post(0, thread, "first").unwrap();
    app.new_lock(1, "first", "first").unwrap();
    {
        let st = app.lock();
        st.log(Some(1), "user", "first").unwrap();
        st.notice(1, "first").unwrap();
        // External high IDs are also recorded by the allocator triggers.
        st.db
            .execute("INSERT INTO activity VALUES(900,1,0,'user','external')", [])
            .unwrap();
        st.db.execute_batch("DELETE FROM messages; DELETE FROM threads; DELETE FROM locks; DELETE FROM activity; DELETE FROM notices;").unwrap();
    }
    let home = app.home.clone();
    drop(app);
    let app = App::open(home, "http://127.0.0.1:0".into()).unwrap();
    let (next_thread, _) = app.new_thread(0, Some(1), "next", &[], true, &[]).unwrap();
    let (next_message, _) = app.post(0, next_thread, "next").unwrap();
    app.new_lock(1, "next", "next").unwrap();
    assert!(next_thread > thread);
    assert!(next_message > message);
    assert!(
        app.locks_page(Some(1), PageQuery::default()).unwrap()["items"][0]["id"]
            .as_i64()
            .unwrap()
            > 1
    );
    let st = app.lock();
    st.log(Some(1), "user", "next").unwrap();
    st.notice(1, "next").unwrap();
    assert!(
        st.db
            .query_row("SELECT max(id) FROM activity", [], |r| r.get::<_, i64>(0))
            .unwrap()
            > 900
    );
    assert!(
        st.db
            .query_row("SELECT max(id) FROM notices", [], |r| r.get::<_, i64>(0))
            .unwrap()
            > 1
    );
}

#[test]
fn bounded_notices_remain_recoverable_and_undelivered_notices_wait() {
    let app = app_with_two_projects();
    let original = "☃\\\"\n😀".repeat(3000);
    {
        let st = app.lock();
        st.notice(1, &original).unwrap();
        for _ in 0..35 {
            st.notice(1, &"\\\"".repeat(300)).unwrap();
        }
    }
    let first = app.lock().take_updates(1).unwrap();
    assert!(json!({"text":first}).to_string().len() < 11000);
    assert!(first.contains("Notice #1 shortened"));
    assert!(first.contains("more notices waiting"));
    assert_eq!(app.notice_view(1, 1).unwrap()["text"], original);
    assert_eq!(app.notice_view(2, 1).unwrap_err().0, 404);
    let page = app
        .notices_page(
            1,
            PageQuery {
                after: Some(0),
                max_bytes: 512,
                ..Default::default()
            },
        )
        .unwrap();
    assert!(page.to_string().len() <= 512);
    assert_eq!(page["items"][0]["id"], 1);
    assert_eq!(page["items"][0]["truncated"], true);
    assert!(
        !app.lock()
            .take_updates(1)
            .unwrap()
            .contains("Notice #1 shortened")
    );
    for _ in 0..10 {
        app.lock().take_updates(1).unwrap();
    }
    assert!(app.lock().take_updates(1).unwrap().is_empty());
    assert_eq!(
        app.notices_page(1, PageQuery::default()).unwrap()["total"],
        36
    );
}

fn wait_registered(app: &App, id: i64) {
    let deadline = Instant::now() + Duration::from_secs(3);
    while !app.lock().waiting_updates.contains_key(&id) {
        assert!(Instant::now() < deadline, "wait was not registered");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn watch_app() -> Arc<App> {
    let app = self_change_app();
    app.lock().db.execute("INSERT INTO agents(id,project,name,task,harness,model,effort,state,launched_by,launched_at) VALUES(3,1,'peer','task','claude','model','medium','working',0,0)",[]).unwrap();
    app
}

fn watch_options() -> WaitOptions {
    WaitOptions {
        agents: Some(WaitAgents::All("all".into())),
        ..Default::default()
    }
}

#[test]
fn context_watch_counts_strict_crossings_and_an_initial_high_only_once() {
    let app = watch_app();
    let watch = WaitOptions {
        context_above: Some(10),
        ..watch_options()
    };
    app.record_context(3, 11).unwrap();
    app.subscribe(1, None, watch.clone()).unwrap();
    let count = || {
        app.lock()
            .db
            .query_row(
                "SELECT count(*) FROM subscription_updates WHERE agent=1",
                [],
                |r| r.get::<_, i64>(0),
            )
            .unwrap()
    };
    assert_eq!(count(), 1);
    app.record_context(3, 12).unwrap();
    app.record_context(1, 12).unwrap();
    app.record_context(3, 10).unwrap();
    assert_eq!(count(), 1);
    app.record_context(3, 12).unwrap();
    app.record_context(3, 12).unwrap();
    assert_eq!(count(), 2);
    assert!(app.subscribe(1, Some(2), watch.clone()).is_err());
    assert!(
        app.subscribe(
            1,
            None,
            WaitOptions {
                after: Some(0),
                ..watch
            }
        )
        .is_err()
    );
}

fn event_ceiling(app: &App) -> i64 {
    app.lock()
        .db
        .query_row("SELECT coalesce(max(id),0) FROM events", [], |row| {
            row.get(0)
        })
        .unwrap()
}

fn delivered_events(batch: &Value) -> Vec<i64> {
    batch["text"]
        .as_str()
        .unwrap()
        .lines()
        .filter_map(|line| {
            line.strip_prefix("[acom] Event #")
                .and_then(|line| line.split_whitespace().next())
                .and_then(|id| id.parse().ok())
        })
        .collect()
}

#[test]
fn wait_watch_preserves_fast_transitions_new_agents_and_between_call_events() {
    let app = watch_app();
    let active = app.lock().active_counts(Some(1)).unwrap();
    let waiting = app.clone();
    let thread = std::thread::spawn(move || waiting.wait_for(1, 10, watch_options()));
    wait_registered(&app, 1);
    let view = app.agent_view(1).unwrap();
    assert_eq!(view["state"], "working");
    assert_eq!(view["waiting"]["agents"], "all");
    assert!(view["waiting"].get("remaining_secs").is_none());
    let list = app
        .agents_page(Some(1), None, PageQuery::default())
        .unwrap();
    let listed = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|agent| agent["id"] == 1)
        .unwrap();
    assert!((1..=10).contains(&listed["waiting"]["remaining_secs"].as_u64().unwrap()));
    assert_eq!(app.lock().active_counts(Some(1)).unwrap(), active);
    {
        let mut st = app.lock();
        st.atomic(|st| {
                st.set_state(3,"crashed")?;
                st.event(1,Some(3),None,"agent.failed","acom",json!({"reason":"specific failure"}))?;
                st.set_state(3,"working")?;
                st.set_state(2,"crashed")?;
                st.db.execute("UPDATE agents SET status_text='own status' WHERE id=1",[])?;
                st.db.execute("INSERT INTO agents(id,project,name,task,harness,model,effort,state,launched_by,launched_at) VALUES(4,1,'new peer','t','claude','m','medium','idle',0,0)",[])?;
                st.set_state(4,"done")
            }).unwrap();
    }
    let batch = thread.join().unwrap().unwrap();
    let text = batch["text"].as_str().unwrap();
    assert!(text.contains("\"to\":\"crashed\""));
    assert!(text.contains("\"to\":\"working\""));
    assert!(text.contains("specific failure"));
    assert!(text.contains("agent 4 agent.created"));
    assert!(!text.contains("agent 2 "));
    assert!(!text.contains("own status"));
    assert_eq!(delivered_events(&batch).len(), 5);
    assert!(app.agent_view(1).unwrap()["waiting"].is_null());
    app.ack_updates(1, batch["delivery_id"].as_i64().unwrap())
        .unwrap();
    {
        let st = app.lock();
        st.set_state(3, "idle").unwrap();
        st.set_state(3, "done").unwrap();
        st.coordination_summary(1, true).unwrap();
    }
    let next = app.wait_for(1, 1, watch_options()).unwrap();
    assert_eq!(delivered_events(&next).len(), 2);
    assert!(delivered_events(&next)[0] > delivered_events(&batch).last().copied().unwrap());
}

#[test]
fn wait_watch_baseline_filters_and_pending_receipts_are_independent() {
    let app = watch_app();
    let baseline = event_ceiling(&app);
    {
        let st = app.lock();
        st.set_state(3, "crashed").unwrap();
        st.set_state(3, "working").unwrap();
        st.db
            .execute(
                "UPDATE agents SET status_text='text after recovery' WHERE id=3",
                [],
            )
            .unwrap();
    }
    let options = WaitOptions {
        agents: Some(WaitAgents::Selected(vec![3, 3])),
        states: Some(vec!["crashed".into()]),
        after: Some(baseline),
        ..Default::default()
    };
    let first = app.wait_for(1, 1, options.clone()).unwrap();
    assert_eq!(delivered_events(&first).len(), 1);
    assert!(
        first["text"]
            .as_str()
            .unwrap()
            .contains("\"to\":\"crashed\"")
    );
    assert!(
        !first["text"]
            .as_str()
            .unwrap()
            .contains("text after recovery")
    );
    let changed = WaitOptions {
        context_above: None,
        message_tag: None,
        lock: None,
        agents: Some(WaitAgents::All("all".into())),
        states: Some(vec!["done".into()]),
        status_text: true,
        after: Some(event_ceiling(&app)),
        usage: None,
    };
    assert_eq!(
        app.wait_for(1, 1, changed).unwrap(),
        first,
        "new filters/cursor must not overwrite a pending batch"
    );
    app.ack_updates(1, first["delivery_id"].as_i64().unwrap())
        .unwrap();
    let status = app
        .wait_for(
            1,
            1,
            WaitOptions {
                status_text: true,
                ..options.clone()
            },
        )
        .unwrap();
    assert!(
        status["text"]
            .as_str()
            .unwrap()
            .contains("text after recovery")
    );
    assert_eq!(delivered_events(&status).len(), 2);
    app.ack_updates(1, status["delivery_id"].as_i64().unwrap())
        .unwrap();
    let no_replay = app
        .wait_for(
            1,
            1,
            WaitOptions {
                after: None,
                status_text: true,
                ..options
            },
        )
        .unwrap();
    assert_eq!(no_replay["timed_out"], true);
}

#[test]
fn wait_watch_first_use_starts_now_and_rejects_invalid_scopes() {
    let app = watch_app();
    app.lock().set_state(3, "crashed").unwrap();
    let first = app.wait_for(1, 1, watch_options()).unwrap();
    assert_eq!(
        first["timed_out"], true,
        "first use must not replay historical failures"
    );
    for options in [
        WaitOptions {
            agents: Some(WaitAgents::Selected(vec![2])),
            ..Default::default()
        },
        WaitOptions {
            agents: Some(WaitAgents::Selected(vec![])),
            ..Default::default()
        },
        WaitOptions {
            agents: Some(WaitAgents::Selected(vec![0])),
            ..Default::default()
        },
        WaitOptions {
            agents: Some(WaitAgents::Selected(vec![1])),
            ..Default::default()
        },
        WaitOptions {
            agents: Some(WaitAgents::All("active".into())),
            ..Default::default()
        },
        WaitOptions {
            states: Some(vec!["crashed".into()]),
            ..Default::default()
        },
        WaitOptions {
            status_text: true,
            ..Default::default()
        },
        WaitOptions {
            after: Some(0),
            ..Default::default()
        },
        WaitOptions {
            states: Some(vec!["busy".into()]),
            ..watch_options()
        },
        WaitOptions {
            after: Some(-1),
            ..watch_options()
        },
        WaitOptions {
            after: Some(event_ceiling(&app) + 1),
            ..watch_options()
        },
    ] {
        assert!(app.wait_for(1, 1, options).is_err());
        assert!(app.lock().waiting_updates.is_empty());
    }
}

#[test]
fn wait_watch_batches_are_bounded_ordered_and_do_not_drop_overflow() {
    let app = watch_app();
    let baseline = event_ceiling(&app);
    {
        let st = app.lock();
        for index in 0..120 {
            st.db
                .execute(
                    "UPDATE agents SET status_text=?1 WHERE id=3",
                    [format!("{index} {}", "☃\\\"\n😀".repeat(180))],
                )
                .unwrap();
        }
        for _ in 0..30 {
            st.notice(1, &"☃\\\"\n😀".repeat(180)).unwrap();
        }
    }
    let expected: Vec<i64> = rows(
        &app.lock().db,
        "SELECT id FROM events WHERE agent=3 AND kind='agent.status' AND id>?1 ORDER BY id",
        [baseline],
    )
    .unwrap()
    .iter()
    .map(|event| event["id"].as_i64().unwrap())
    .collect();
    let mut seen = Vec::new();
    for attempt in 0..80 {
        let batch = app
            .wait_for(
                1,
                1,
                WaitOptions {
                    after: if attempt == 0 { Some(baseline) } else { None },
                    status_text: true,
                    ..watch_options()
                },
            )
            .unwrap();
        assert!(batch.to_string().len() <= 16000);
        let ids = delivered_events(&batch);
        assert!(ids.len() <= 50);
        assert!(!ids.is_empty(), "watch backlog unexpectedly disappeared");
        seen.extend(ids);
        assert_eq!(
            app.wait_updates(1, 1).unwrap(),
            batch,
            "plain waits must replay original watched batches"
        );
        app.ack_updates(1, batch["delivery_id"].as_i64().unwrap())
            .unwrap();
        if seen.len() == expected.len() {
            break;
        }
    }
    assert_eq!(seen, expected);
}

#[test]
fn wait_watch_details_remain_chunkable_across_countdown_ticks() {
    let app = watch_app();
    let task = "large ☃ task".repeat(1000);
    app.lock()
        .db
        .execute("UPDATE agents SET task=?1 WHERE id=1", [&task])
        .unwrap();
    let waiter = app.clone();
    let thread = std::thread::spawn(move || waiter.wait_for(1, 30, watch_options()));
    wait_registered(&app, 1);
    let stub = bounded_record(app.agent_view(1).unwrap(), None, 512, None).unwrap();
    assert_eq!(stub["truncated"], true);
    let version = stub["version"].as_str().unwrap();
    let mut text = String::new();
    let mut offset = 0;
    loop {
        let chunk =
            bounded_record(app.agent_view(1).unwrap(), Some(offset), 512, Some(version)).unwrap();
        text.push_str(chunk["chunk"].as_str().unwrap());
        if offset == 0 {
            std::thread::sleep(Duration::from_millis(1100));
        }
        if chunk["has_more"] == false {
            break;
        }
        offset = chunk["next_offset"].as_i64().unwrap();
    }
    let complete: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(complete["task"], task);
    assert!(complete["waiting"].is_object());
    assert!(complete["waiting"].get("remaining_secs").is_none());
    app.lock().notice(1, "finish waiting").unwrap();
    app.cv.notify_all();
    assert!(thread.join().unwrap().is_ok());
}

#[test]
fn wait_watch_cursor_and_receipt_commit_or_roll_back_together() {
    let app = watch_app();
    let baseline = event_ceiling(&app);
    app.lock().set_state(3, "crashed").unwrap();
    app.lock().db.execute_batch("CREATE TRIGGER reject_watch_receipt BEFORE INSERT ON update_deliveries BEGIN SELECT RAISE(ABORT,'watch receipt fixture'); END").unwrap();
    let options = WaitOptions {
        after: Some(baseline),
        ..watch_options()
    };
    assert!(app.wait_for(1, 1, options.clone()).is_err());
    assert!(app.lock().waiting_updates.is_empty());
    assert_eq!(
        app.lock()
            .db
            .query_row(
                "SELECT count(*) FROM wait_watch_cursors WHERE agent_id=1",
                [],
                |row| row.get::<_, i64>(0)
            )
            .unwrap(),
        0
    );
    app.lock()
        .db
        .execute_batch("DROP TRIGGER reject_watch_receipt")
        .unwrap();
    assert_eq!(
        delivered_events(&app.wait_for(1, 1, options).unwrap()).len(),
        1
    );
}

#[test]
fn wait_watch_selected_ids_report_replacements_without_following_them() {
    let app = watch_app();
    let baseline = event_ceiling(&app);
    {
        let st = app.lock();
        st.db.execute("INSERT INTO agents(id,project,name,task,harness,model,effort,state,launched_by,launched_at) VALUES(4,1,'replacement','t','claude','m','medium','working',0,0)",[]).unwrap();
        st.set_state(3, "replaced").unwrap();
        st.event(
            1,
            Some(3),
            None,
            "agent.replaced",
            "acom",
            json!({"replacement":4}),
        )
        .unwrap();
    }
    let options = WaitOptions {
        agents: Some(WaitAgents::Selected(vec![3])),
        after: Some(baseline),
        ..Default::default()
    };
    let batch = app.wait_for(1, 1, options.clone()).unwrap();
    assert_eq!(delivered_events(&batch).len(), 2);
    assert!(
        batch["text"]
            .as_str()
            .unwrap()
            .contains("\"replacement\":4")
    );
    assert!(!batch["text"].as_str().unwrap().contains("agent 4 "));
    app.ack_updates(1, batch["delivery_id"].as_i64().unwrap())
        .unwrap();
    app.lock().set_state(4, "crashed").unwrap();
    assert_eq!(
        app.wait_for(
            1,
            1,
            WaitOptions {
                after: None,
                ..options
            }
        )
        .unwrap()["timed_out"],
        true
    );
}

#[test]
fn wait_watch_cursor_and_pending_batch_follow_replacement_and_restart() {
    let app = watch_app();
    let baseline = event_ceiling(&app);
    app.lock().set_state(3, "crashed").unwrap();
    let first = app
        .wait_for(
            1,
            1,
            WaitOptions {
                after: Some(baseline),
                ..watch_options()
            },
        )
        .unwrap();
    {
        let mut st = app.lock();
        st.atomic(|st| {
                st.db.execute("INSERT INTO agents(id,project,name,task,harness,model,effort,state,launched_by,launched_at) VALUES(4,1,'successor','t','claude','m','medium','working',0,0)",[])?;
                App::inherit_memberships(st,1,4)
            }).unwrap();
    }
    assert_eq!(app.wait_for(4, 1, watch_options()).unwrap(), first);
    assert_eq!(
        app.lock()
            .db
            .query_row(
                "SELECT count(*) FROM wait_watch_cursors WHERE agent_id=4",
                [],
                |row| row.get::<_, i64>(0)
            )
            .unwrap(),
        1
    );
    let home = app.home.clone();
    drop(app);
    let app = App::open(home, "http://127.0.0.1:0".into()).unwrap();
    app.lock()
        .db
        .execute("UPDATE agents SET state='working' WHERE id=4", [])
        .unwrap();
    assert_eq!(app.wait_for(4, 1, watch_options()).unwrap(), first);
    app.ack_updates(4, first["delivery_id"].as_i64().unwrap())
        .unwrap();
    app.lock().set_state(3, "done").unwrap();
    let next = app.wait_for(4, 1, watch_options()).unwrap();
    assert!(next["text"].as_str().unwrap().contains("\"to\":\"done\""));
    assert!(delivered_events(&next)[0] > delivered_events(&first)[0]);
}

#[test]
fn wait_updates_transfers_once_and_leaves_new_arrivals_for_after_ack() {
    let app = self_change_app();
    let (thread, _) = app
        .new_thread(0, Some(1), "wait", &["1".into()], true, &[])
        .unwrap();
    let (message, _) = app
        .post(0, thread, "not message content in the notice")
        .unwrap();
    {
        let st = app.lock();
        st.notice(1, "first notice").unwrap();
        st.notice(2, "other agent notice").unwrap();
        hold(&st, "held", 1, Some(now() + 120));
    }
    let active = app.lock().active_counts(Some(1)).unwrap();
    let first = app.wait_updates(1, 1).unwrap();
    let delivery = first["delivery_id"].as_i64().unwrap();
    let text = first["text"].as_str().unwrap();
    assert!(text.contains("first notice"));
    assert!(text.contains("1 new message from user"));
    assert!(!text.contains("not message content"));
    assert!(!text.contains("other agent notice"));
    assert_eq!(first["timed_out"], false);
    assert_eq!(app.wait_updates(1, 1).unwrap(), first);
    app.lock().notice(1, "later notice").unwrap();
    assert!(app.hook(1).unwrap().is_empty());
    assert_eq!(app.lock().agent(1).unwrap().state, "working");
    assert_eq!(app.lock().active_counts(Some(1)).unwrap(), active);
    assert_eq!(lock(&app.lock(), "held").0, Some(1));
    let st = app.lock();
    assert_eq!(
        st.db
            .query_row(
                "SELECT count(*) FROM marks WHERE agent_id=1 AND message_id=?1",
                [message],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        0
    );
    assert_eq!(
        st.db
            .query_row("SELECT shown FROM notices WHERE agent_id=2", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
    drop(st);
    app.ack_updates(1, delivery).unwrap();
    let next = app.hook(1).unwrap();
    assert!(next.contains("later notice"));
    assert!(!next.contains("first notice"));
    assert!(!next.contains("new message"));
    assert!(app.hook(1).unwrap().is_empty());
}

#[test]
fn wait_ack_is_owned_idempotent_bounded_and_does_not_clear_a_newer_batch() {
    let app = self_change_app();
    app.lock().notice(1, "first").unwrap();
    let first = app.wait_updates(1, 1).unwrap()["delivery_id"]
        .as_i64()
        .unwrap();
    assert_eq!(app.ack_updates(1, 0).unwrap_err().0, 400);
    assert_eq!(app.ack_updates(2, first).unwrap_err().0, 404);
    assert_eq!(app.ack_updates(1, first + 100).unwrap_err().0, 404);
    app.ack_updates(1, first).unwrap();
    app.ack_updates(1, first).unwrap();
    let mut latest = first;
    for i in 0..5 {
        app.lock().notice(1, &format!("batch {i}")).unwrap();
        let batch = app.wait_updates(1, 1).unwrap();
        let current = batch["delivery_id"].as_i64().unwrap();
        assert!(current > latest);
        assert_eq!(app.ack_updates(1, latest).unwrap_err().0, 409);
        assert_eq!(app.wait_updates(1, 1).unwrap(), batch);
        app.ack_updates(1, current).unwrap();
        latest = current;
    }
    assert_eq!(
        app.lock()
            .db
            .query_row(
                "SELECT count(*) FROM update_deliveries WHERE agent_id=1",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        1
    );
}

#[test]
fn wait_timeout_releases_registration_without_changing_the_turn() {
    let app = self_change_app();
    assert_eq!(app.wait_updates(1, 0).unwrap_err().0, 400);
    assert_eq!(app.wait_updates(1, 3601).unwrap_err().0, 400);
    assert_eq!(app.wait_updates(2, 1).unwrap_err().0, 409);
    let started = Instant::now();
    assert_eq!(
        app.wait_updates(1, 1).unwrap(),
        json!({"text":"","delivery_id":null,"timed_out":true})
    );
    assert!(started.elapsed() >= Duration::from_millis(900));
    let st = app.lock();
    assert!(st.waiting_updates.is_empty());
    assert_eq!(st.agent(1).unwrap().state, "working");
    assert!(st.pending_delivery(1).unwrap().is_none());
}

#[test]
fn wait_is_exclusive_and_backstop_delivers_unsignalled_notices() {
    let app = self_change_app();
    let waiting = app.clone();
    let thread = std::thread::spawn(move || waiting.wait_updates(1, 10));
    wait_registered(&app, 1);
    assert_eq!(app.wait_updates(1, 1).unwrap_err().0, 409);
    assert!(app.hook(1).unwrap().is_empty());
    app.lock()
        .notice(1, "notice without a producer signal")
        .unwrap();
    let delivery = thread.join().unwrap().unwrap();
    assert!(
        delivery["text"]
            .as_str()
            .unwrap()
            .contains("notice without a producer signal")
    );
    assert!(app.lock().waiting_updates.is_empty());
    assert!(app.hook(1).unwrap().is_empty());
    app.ack_updates(1, delivery["delivery_id"].as_i64().unwrap())
        .unwrap();
    assert!(app.hook(1).unwrap().is_empty());
}

#[test]
fn wait_aborts_on_state_turn_pid_or_shutdown_changes() {
    for change in ["state", "turn", "pid", "shutdown"] {
        let app = self_change_app();
        let waiting = app.clone();
        let thread = std::thread::spawn(move || waiting.wait_updates(1, 10));
        wait_registered(&app, 1);
        {
            let mut st = app.lock();
            match change {
                "state" => st
                    .db
                    .execute("UPDATE agents SET state='paused' WHERE id=1", [])
                    .unwrap(),
                "turn" => st
                    .db
                    .execute("UPDATE agents SET turns=turns+1 WHERE id=1", [])
                    .unwrap(),
                "pid" => st
                    .db
                    .execute("UPDATE agents SET pid=123456 WHERE id=1", [])
                    .unwrap(),
                _ => {
                    st.shutting_down = true;
                    0
                }
            };
        }
        app.cv.notify_all();
        assert_eq!(thread.join().unwrap().unwrap_err().0, 409, "{change}");
        assert!(app.lock().waiting_updates.is_empty(), "{change}");
    }
}

#[test]
fn wait_and_hook_consumption_roll_back_when_receipt_or_summary_storage_fails() {
    let app = self_change_app();
    let (thread, _) = app
        .new_thread(0, Some(1), "atomic", &["1".into()], true, &[])
        .unwrap();
    app.post(0, thread, "waiting").unwrap();
    app.lock().notice(1, "do not lose this").unwrap();
    app.lock().db.execute_batch("CREATE TRIGGER fail_wait_receipt BEFORE INSERT ON update_deliveries BEGIN SELECT RAISE(ABORT,'wait storage fixture'); END;").unwrap();
    assert!(app.wait_updates(1, 1).is_err());
    {
        let st = app.lock();
        assert!(st.waiting_updates.is_empty());
        assert!(st.pending_delivery(1).unwrap().is_none());
        assert_eq!(
            st.db
                .query_row("SELECT shown FROM notices WHERE agent_id=1", [], |r| r
                    .get::<_, i64>(0))
                .unwrap(),
            0
        );
        assert_eq!(
            st.db
                .query_row(
                    "SELECT last_notified FROM members WHERE agent_id=1",
                    [],
                    |r| r.get::<_, i64>(0)
                )
                .unwrap(),
            0
        );
        assert_eq!(
            st.db
                .query_row(
                    "SELECT count(*) FROM summary_cursors WHERE agent_id=1",
                    [],
                    |r| r.get::<_, i64>(0)
                )
                .unwrap(),
            0
        );
        st.db.execute_batch("DROP TRIGGER fail_wait_receipt; CREATE TRIGGER fail_hook_summary BEFORE INSERT ON summary_cursors BEGIN SELECT RAISE(ABORT,'hook storage fixture'); END;").unwrap();
    }
    assert!(app.hook(1).is_err());
    assert_eq!(
        app.lock()
            .db
            .query_row("SELECT shown FROM notices WHERE agent_id=1", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
    app.lock()
        .db
        .execute_batch("DROP TRIGGER fail_hook_summary")
        .unwrap();
    let text = app.hook(1).unwrap();
    assert!(text.contains("do not lose this"));
    assert!(text.contains("1 new message"));
    assert!(app.hook(1).unwrap().is_empty());
}

#[test]
fn wait_receipt_survives_restart_and_failed_startup_and_recovery_stays_bounded() {
    let app = self_change_app();
    for _ in 0..35 {
        app.lock().notice(1, &"☃\\\"\n😀".repeat(150)).unwrap();
    }
    let first = app.wait_updates(1, 1).unwrap();
    let delivery = first["delivery_id"].as_i64().unwrap();
    assert!(first.to_string().len() < 16000);
    {
        let mut st = app.lock();
        let failed: R<()> = st.atomic(|st| {
            assert!(
                st.take_updates(1)?
                    .contains(&format!("Recovered delivery #{delivery}"))
            );
            Err(bad("simulate startup rollback"))
        });
        assert!(failed.is_err());
    }
    assert_eq!(app.wait_updates(1, 1).unwrap(), first);
    let home = app.home.clone();
    drop(app);
    let app = App::open(home, "http://127.0.0.1:0".into()).unwrap();
    assert_eq!(app.lock().agent(1).unwrap().state, "paused");
    app.lock()
        .db
        .execute("UPDATE agents SET state='working' WHERE id=1", [])
        .unwrap();
    assert_eq!(app.wait_updates(1, 1).unwrap(), first);
    for _ in 0..25 {
        app.lock().notice(1, &"\\\"".repeat(300)).unwrap();
    }
    let recovered = app
        .lock()
        .atomic(|st| {
            let updates = st.take_updates(1)?;
            let summary = st.coordination_summary(1, true)?;
            Ok(format!("{updates}\n{summary}"))
        })
        .unwrap();
    assert!(recovered.contains(&format!(
        "Recovered delivery #{delivery} (same batch; ignore if already received)"
    )));
    assert!(json!({"text":recovered}).to_string().len() < 16000);
    assert!(app.lock().pending_delivery(1).unwrap().is_none());
    assert!(app.hook(1).unwrap().contains("more notices waiting"));
}

#[test]
fn replacement_keeps_only_current_private_membership_and_message_marks() {
    for removed in [false, true] {
        let app = app_with_two_projects();
        app.lock()
            .db
            .execute_batch("UPDATE agents SET project=1,state='closed'")
            .unwrap();
        let (tid, _) = app
            .create_thread(
                1,
                Some(1),
                ThreadReq {
                    title: "private handoff".into(),
                    members: vec!["1".into()],
                    include_user: false,
                    watch: vec![],
                    private: true,
                    joinable: true,
                },
            )
            .unwrap();
        let message = app.post(0, tid, "authorized task context").unwrap().0;
        app.user_membership(tid, false).unwrap();
        app.set_marks(1, &[message], "handled").unwrap();
        if removed {
            app.remove_members(tid, &["1".into()], 0).unwrap();
        }
        {
            let mut st = app.lock();
            st.atomic(|st| {
                App::inherit_memberships(st, 1, 2)?;
                st.set_state(1, "replaced")
            })
            .unwrap();
        }
        let owner = app.thread_metadata(tid, None).unwrap();
        assert_eq!(owner["owner"], 2);
        assert_eq!(owner["created_by"], 1);
        assert_eq!(owner["private"], true);
        assert_eq!(owner["joinable"], false);
        assert!(!owner["members"].as_array().unwrap().contains(&json!(0)));
        if removed {
            assert_eq!(app.message_for(message, Some(2)).unwrap_err().0, 404);
            assert!(
                app.inbox_page(2, "handled", PageQuery::default()).unwrap()["items"]
                    .as_array()
                    .unwrap()
                    .is_empty()
            );
            app.add_members(tid, &["2".into()], 2).unwrap();
            assert!(app.thread_metadata(tid, Some(2)).is_ok());
        } else {
            assert!(owner["members"].as_array().unwrap().contains(&json!(2)));
            assert_eq!(
                app.message_for(message, Some(2)).unwrap()["mark"],
                "handled"
            );
        }
    }
}

#[test]
fn replacement_inherits_only_pending_wait_delivery_atomically_by_the_same_id() {
    for acknowledged in [false, true] {
        let app = self_change_app();
        app.lock().notice(1, "handoff notification").unwrap();
        let batch = app.wait_updates(1, 1).unwrap();
        let delivery = batch["delivery_id"].as_i64().unwrap();
        if acknowledged {
            app.ack_updates(1, delivery).unwrap();
        }
        {
            let mut st = app.lock();
            st.db.execute("INSERT INTO agents(id,project,name,task,harness,model,effort,state,launched_by,launched_at) VALUES(3,1,'successor','t','codex','gpt-6-sol','medium','working',1,0)", []).unwrap();
            let failed: R<()> = st.atomic(|st| {
                App::inherit_memberships(st, 1, 3)?;
                st.set_state(1, "replaced")?;
                Err(bad("simulate ownership rollback"))
            });
            assert!(failed.is_err());
            assert_eq!(st.agent(1).unwrap().state, "working");
            assert_eq!(st.pending_delivery(1).unwrap().is_some(), !acknowledged);
            assert!(st.pending_delivery(3).unwrap().is_none());
            assert_eq!(
                st.db
                    .query_row(
                        "SELECT agent_id FROM update_deliveries WHERE id=?1",
                        [delivery],
                        |r| r.get::<_, i64>(0)
                    )
                    .unwrap(),
                1
            );
            st.atomic(|st| {
                App::inherit_memberships(st, 1, 3)?;
                st.set_state(1, "replaced")
            })
            .unwrap();
        }
        if acknowledged {
            assert!(app.lock().pending_delivery(3).unwrap().is_none());
            app.ack_updates(1, delivery).unwrap();
            assert_eq!(app.ack_updates(3, delivery).unwrap_err().0, 404);
        } else {
            assert_eq!(app.ack_updates(1, delivery).unwrap_err().0, 404);
            assert_eq!(app.wait_updates(3, 1).unwrap(), batch);
            let recovered = app.lock().atomic(|st| st.take_updates(3)).unwrap();
            assert!(recovered.contains(&format!("Recovered delivery #{delivery}")));
            assert!(recovered.contains("handoff notification"));
            app.ack_updates(3, delivery).unwrap();
        }
    }
}

#[test]
fn compact_receipts_preserve_results_without_replaying_actions() {
    let app = app_with_two_projects();
    let original = json!({"id":42,"warnings":vec!["☃".repeat(1000);100],"queued":true});
    let result = app.compact_receipt(original.clone(), Some(1), None, None);
    assert!(result.to_string().len() < 16000);
    assert_eq!(result["id"], 42);
    assert_eq!(result["counts"]["warnings"], 100);
    let id = result["receipt_event"].as_i64().unwrap();
    assert_eq!(
        app.receipt_view(id, Some(1)).unwrap()["details"]["response"],
        original
    );
    assert_eq!(app.receipt_view(id, Some(2)).unwrap_err().0, 404);
    app.lock().db.execute_batch("CREATE TRIGGER receipt_test_failure BEFORE INSERT ON events WHEN NEW.kind='command.receipt' BEGIN SELECT RAISE(ABORT,'fixture storage failure'); END;").unwrap();
    let failed = app.compact_receipt(original, Some(1), None, None);
    assert!(
        failed["receipt_error"]
            .as_str()
            .unwrap()
            .contains("Action completed")
    );
    assert!(failed["receipt_event"].is_null());
    assert_eq!(failed["id"], 42);
}

#[test]
fn thread_budget_includes_metadata_and_preserves_cursors() {
    let app = app_with_two_projects();
    app.lock()
        .db
        .execute("UPDATE agents SET state='closed'", [])
        .unwrap();
    let (tid, _) = app
        .new_thread(0, Some(1), "paging", &["1".into()], true, &[])
        .unwrap();
    for _ in 0..12 {
        app.post(0, tid, &"🪐\"".repeat(95)).unwrap();
    }
    let mut q = PageQuery {
        after: Some(0),
        max_bytes: 3820,
        ..Default::default()
    };
    let mut seen = vec![];
    loop {
        let page = app.thread_page(tid, Some(1), q.clone()).unwrap();
        assert!(page.to_string().len() <= 3820);
        let m = &page["messages"];
        for item in m["items"].as_array().unwrap() {
            assert!(item["text"].is_string());
            seen.push(item["id"].as_i64().unwrap());
        }
        if m["has_more"] != true {
            break;
        }
        q.after = Some(m["next_after"].as_i64().unwrap());
    }
    assert_eq!(seen, (1..=12).collect::<Vec<_>>());
}

#[test]
fn unread_thread_since_and_inbox_snapshot_do_not_acknowledge_omissions() {
    let app = app_with_two_projects();
    app.lock()
        .db
        .execute("UPDATE agents SET state='closed'", [])
        .unwrap();
    let (tid, _) = app
        .new_thread(0, Some(1), "paging", &["1".into()], true, &[])
        .unwrap();
    app.post(1, tid, "unread user message").unwrap();
    let initial = app.thread_page(tid, None, PageQuery::default()).unwrap();
    let same = app
        .thread_page(
            tid,
            None,
            PageQuery {
                since: initial["messages"]["revision"].as_str().map(str::to_string),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(same["messages"]["unchanged"], true);
    assert_eq!(same["unread"], 1);
    for text in ["first", "second"] {
        app.post(0, tid, text).unwrap();
    }
    let inbox = app
        .inbox_page(
            1,
            "new",
            PageQuery {
                limit: 1,
                ..Default::default()
            },
        )
        .unwrap();
    let continuation = PageQuery {
        after: inbox["next_after"].as_i64(),
        through: inbox["through"].as_i64(),
        revision: inbox["revision"].as_str().map(str::to_string),
        limit: 1,
        ..Default::default()
    };
    assert_eq!(
        app.inbox_page(1, "new", continuation.clone()).unwrap()["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let mid = inbox["items"][0]["id"].as_i64().unwrap();
    app.lock()
        .db
        .execute("INSERT INTO marks VALUES(1,?1,'handled')", [mid])
        .unwrap();
    assert_eq!(app.inbox_page(1, "new", continuation).unwrap_err().0, 409);
}

#[test]
fn oversized_message_details_preserve_default_user_membership_context() {
    let app = app_with_two_projects();
    app.lock()
        .db
        .execute("UPDATE agents SET state='closed'", [])
        .unwrap();
    let (tid, _) = app
        .new_thread(0, Some(1), "catch-up", &["1".into()], true, &[])
        .unwrap();
    app.user_membership(tid, false).unwrap();
    let (outside, _) = app.post(1, tid, &"☃".repeat(2000)).unwrap();
    app.user_membership(tid, true).unwrap();
    let (inside, _) = app.post(1, tid, "new unread message").unwrap();
    let page = app
        .messages_page(
            tid,
            None,
            PageQuery {
                after: Some(0),
                max_bytes: 512,
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(page["items"][0]["truncated"], true);
    assert_eq!(
        app.message_for(outside, None).unwrap()["outside_membership"],
        true
    );
    assert_eq!(
        app.message_for(inside, None).unwrap()["outside_membership"],
        false
    );
    assert_eq!(app.thread_metadata(tid, None).unwrap()["unread"], 1);
}

#[test]
fn close_reserves_locks_until_owned_background_tools_have_stopped() {
    use std::os::unix::process::CommandExt;

    struct Worker(std::process::Child);
    impl Drop for Worker {
        fn drop(&mut self) {
            if self.0.try_wait().ok().flatten().is_none() {
                run::kill_group(self.0.id(), libc::SIGKILL);
                let _ = self.0.wait();
            }
        }
    }

    let app = app_with_two_projects();
    let ready = app.home.join("close-ready");
    let stopping = app.home.join("close-stopping");
    let finish = app.home.join("close-finish");
    let mut worker = Worker(
            std::process::Command::new("/bin/sh")
                .args([
                    "-c",
                    "trap 'printf stopping > \"$2\"; while [ ! -e \"$3\" ]; do :; done; exit' TERM; printf ready > \"$1\"; while :; do :; done",
                    "close-worker",
                ])
                .arg(&ready)
                .arg(&stopping)
                .arg(&finish)
                .env("ACOM_ID", "1")
                .env("ACOM_URL", &app.url)
                .env("ACOM_HOME", &app.home)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .process_group(0)
                .spawn()
                .unwrap(),
        );
    let deadline = Instant::now() + Duration::from_secs(3);
    while !ready.exists() {
        assert!(Instant::now() < deadline, "worker did not become ready");
        std::thread::sleep(Duration::from_millis(5));
    }
    {
        let st = app.lock();
        st.db
            .execute_batch("UPDATE agents SET project=1,state='working'")
            .unwrap();
        hold(&st, "guarded", 1, Some(now() + 60));
    }

    app.close(1, "user").unwrap();
    assert_eq!(app.agent_view(1).unwrap()["state"], "closed");
    assert_eq!(lock(&app.lock(), "guarded").0, Some(1));
    assert_eq!(app.agent_view(1).unwrap()["stopping"], true);
    assert_eq!(app.acquire(2, "guarded", 0, Some(60)).unwrap_err().0, 409);
    assert_eq!(app.free(1, "guarded", "user").unwrap_err().0, 409);
    while !stopping.exists() {
        assert!(Instant::now() < deadline, "close did not stop owned tools");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(worker.0.try_wait().unwrap().is_none());
    {
        let mut st = app.lock();
        st.db
            .execute("UPDATE locks SET expires_at=?1", [now() - 1])
            .unwrap();
        assert!(!st.expire_locks().unwrap());
        assert_eq!(lock(&st, "guarded").0, Some(1));
    }
    std::fs::write(&finish, "finish").unwrap();
    drop(app.wait_stopped(app.lock(), &[1]));
    assert!(worker.0.try_wait().unwrap().is_some());
    assert_eq!(lock(&app.lock(), "guarded").0, None);
    assert_eq!(app.agent_view(1).unwrap()["stopping"], false);
    assert!(app.acquire(2, "guarded", 0, Some(60)).is_ok());
    let st = app.lock();
    let notice: String = st
            .db
            .query_row("SELECT text FROM notices WHERE agent_id=1 AND text LIKE 'You no longer hold lock `guarded`:%'", [], |r| r.get(0))
            .unwrap();
    assert!(notice.contains("you were closed"));
}

#[test]
fn stopping_locks_cannot_expire_or_be_freed_before_cleanup() {
    let app = app_with_two_projects();
    {
        let mut st = app.lock();
        st.db.execute_batch("UPDATE agents SET project=1; UPDATE agents SET state='paused' WHERE id=1; UPDATE agents SET state='working' WHERE id=2;").unwrap();
        hold(&st, "guarded", 1, Some(now() - 1));
        st.stopping_agents.insert(1);
        assert!(!st.expire_locks().unwrap());
        assert_eq!(app.prepare_resume(&mut st, 1, "user").unwrap_err().0, 409);
    }
    assert_eq!(app.acquire(2, "guarded", 0, Some(60)).unwrap_err().0, 409);
    assert_eq!(app.free(1, "guarded", "user").unwrap_err().0, 409);
    assert_eq!(app.release(1, "guarded").unwrap_err().0, 409);
    assert_eq!(app.close(1, "user").unwrap_err().0, 409);
    assert_eq!(app.agent_view(1).unwrap()["stopping"], true);
    {
        let mut st = app.lock();
        st.atomic(|st| st.release_all(1, "you were paused"))
            .unwrap();
        st.stopping_agents.remove(&1);
    }
    assert!(
        app.acquire(2, "guarded", 0, Some(60))
            .unwrap()
            .contains("acquired")
    );
    assert_eq!(lock(&app.lock(), "guarded").0, Some(2));
}

#[test]
fn pause_release_save_failure_keeps_reservation_until_atomic_retry() {
    let app = app_with_two_projects();
    {
        let st = app.lock();
        st.db
            .execute_batch(
                "UPDATE agents SET project=1; UPDATE agents SET state='working' WHERE id=2;",
            )
            .unwrap();
        hold(&st, "guarded", 1, Some(now() - 1));
        st.db.execute_batch("CREATE TRIGGER refuse_release BEFORE UPDATE OF holder ON locks WHEN NEW.holder IS NULL BEGIN SELECT RAISE(ABORT,'release save failed'); END;").unwrap();
    }
    app.pause(1, "user").unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let st = app.lock();
        let failed: bool = st.db.query_row("SELECT EXISTS(SELECT 1 FROM activity WHERE what LIKE 'agent 1: pause cleanup incomplete%')",[],|r|r.get(0)).unwrap();
        if failed {
            assert!(st.stopping_agents.contains(&1));
            assert_eq!(lock(&st, "guarded").0, Some(1));
            break;
        }
        drop(st);
        assert!(
            Instant::now() < deadline,
            "release failure was not reported"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(app.acquire(2, "guarded", 0, Some(60)).unwrap_err().0, 409);
    assert_eq!(app.free(1, "guarded", "user").unwrap_err().0, 409);
    app.lock()
        .db
        .execute_batch("DROP TRIGGER refuse_release")
        .unwrap();
    drop(app.wait_stopped(app.lock(), &[1]));
    let st = app.lock();
    assert!(!st.stopping_agents.contains(&1));
    assert_eq!(lock(&st, "guarded"), (None, None));
    let count: i64 = st.db.query_row("SELECT count(*) FROM notices WHERE agent_id=1 AND text LIKE 'You no longer hold lock `guarded`:%'",[],|r|r.get(0)).unwrap();
    assert_eq!(
        count, 1,
        "failed release must not commit a duplicate notice"
    );
}

#[test]
fn failed_pause_save_still_guards_expiry_and_queued_acquires() {
    let app = app_with_two_projects();
    {
        let st = app.lock();
        st.db
            .execute_batch("UPDATE agents SET project=1,state='working'")
            .unwrap();
        hold(&st, "guarded", 1, Some(now() + 60));
    }
    let waiting_app = app.clone();
    let waiter = std::thread::spawn(move || waiting_app.acquire(2, "guarded", 5, Some(60)));
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let mut st = app.lock();
        if st
            .queues
            .get(&(1, "guarded".into()))
            .is_some_and(|q| q.contains(&2))
        {
            // A failed shutdown transaction leaves the persisted state working.
            st.shutting_down = true;
            st.stopping_agents.insert(1);
            st.db
                .execute("UPDATE locks SET expires_at=?1", [now() - 1])
                .unwrap();
            assert!(!st.expire_locks().unwrap());
            assert_eq!(lock(&st, "guarded").0, Some(1));
            app.cv.notify_all();
            break;
        }
        drop(st);
        assert!(Instant::now() < deadline, "waiter did not queue");
        std::thread::sleep(Duration::from_millis(5));
    }
    let error = waiter.join().unwrap().unwrap_err();
    assert_eq!(error.0, 409);
    assert!(error.1.contains("stopping"));
    assert!(app.lock().queues[&(1, "guarded".into())].is_empty());
    assert_eq!(lock(&app.lock(), "guarded").0, Some(1));
    app.lock().shutting_down = false;
    assert_eq!(app.acquire(1, "guarded", 0, Some(60)).unwrap_err().0, 409);
    assert_eq!(lock(&app.lock(), "guarded").0, Some(1));
}

#[test]
fn default_is_binary_only_and_startup_preserves_named_settings() {
    let app = app_with_two_projects();
    let original = serde_json::to_value(Settings::default()).unwrap();
    assert_eq!(
        app.lock()
            .db
            .query_row("SELECT count(*) FROM global.configs", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
    assert_eq!(app.projects().unwrap()[0]["config_name"], "Default");
    assert_eq!(app.configs().unwrap()[0]["projects"], json!([1, 2]));
    let mut mine = Settings {
        max_lock_ttl_secs: 42,
        ..Settings::default()
    };
    mine.crash_retries.insert(
        "claude-opus-5-5".into(),
        RetryRule {
            harness: "claude".into(),
            model: "claude-opus-5".into(),
            same_model_retries: 1,
        },
    );
    let id = app.add_config("Mine", mine.clone(), "user").unwrap();
    assert_eq!(id, 2);
    assert_eq!(
        app.add_config(" Default ", mine.clone(), "user")
            .unwrap_err()
            .0,
        409
    );
    assert_eq!(
        app.put_config(id, Some(" Default "), mine.clone(), "user")
            .unwrap_err()
            .0,
        409
    );
    for name in [None, Some("Changed")] {
        assert_eq!(
            app.put_config(1, name, mine.clone(), "user").unwrap_err().0,
            409
        );
    }
    assert_eq!(app.remove_config(1, "user").unwrap_err().0, 409);
    assert_eq!(app.configs().unwrap()[0]["settings"], original);
    app.set_project_config(1, Some(id), None, "user").unwrap();
    let expected = serde_json::to_value(&mine).unwrap();
    let home = app.home.clone();
    drop(app);
    let app = App::open(home, "http://127.0.0.1:0".into()).unwrap();
    assert_eq!(app.configs().unwrap()[0]["settings"], original);
    assert_eq!(app.configs().unwrap()[1]["settings"], expected);
    assert_eq!(
        serde_json::to_value(app.settings(Some(1))).unwrap(),
        expected
    );
    app.set_project_config(1, Some(1), None, "user").unwrap();
    assert_eq!(app.projects().unwrap()[0]["config_name"], "Default");
    assert_eq!(app.configs().unwrap()[0]["projects"], json!([1, 2]));
    assert_eq!(
        serde_json::to_value(app.settings(Some(1))).unwrap(),
        original
    );
    app.set_project_config(1, None, Some(mine.clone()), "user")
        .unwrap();
    assert_eq!(
        serde_json::to_value(app.settings(Some(1))).unwrap(),
        expected
    );
    app.put_config(id, Some("Mine"), mine, "user").unwrap();
    {
        let st = app.lock();
        let saved: (i64, String) = st
            .db
            .query_row("SELECT id,name FROM global.configs", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!(saved, (id, "Mine".into()));
        assert_eq!(
            st.db
                .query_row("SELECT count(*) FROM global.configs", [], |r| r
                    .get::<_, i64>(0))
                .unwrap(),
            1
        );
    }
    app.remove_config(id, "user").unwrap();
    assert!(app.add_config("Next", Settings::default(), "user").unwrap() > id);
}

#[test]
fn replaced_agents_stay_inspectable_and_cannot_be_reactivated_or_configured() {
    let app = app_with_two_projects();
    {
        let st = app.lock();
        st.set_state(1, "replaced").unwrap();
        st.db
            .execute(
                "UPDATE agents SET problem='original failure' WHERE id=1",
                [],
            )
            .unwrap();
        st.db.execute("INSERT INTO agent_retries(agent_id,source,effort,tried,handled,replacement) VALUES(1,'m','e','[]',1,2)", []).unwrap();
    }
    for result in [
        app.resume(1, "user").map(|_| ()),
        app.reopen(1, "user"),
        app.pause(1, "user"),
        app.close(1, "user"),
        app.configure_agent(1, 0, None, Some("medium"), None, false),
        app.set_group(1, "new"),
        app.set_status(1, "new"),
        app.mark_done(1),
    ] {
        assert_eq!(result.unwrap_err().0, 409);
    }
    app.turn_ended(1, 0, false, Some("late callback")).unwrap();
    app.tick().unwrap();
    assert_eq!(app.resume_all(None, "user").unwrap()["ids"], json!([]));
    let view = app.agent_view(1).unwrap();
    assert_eq!(view["state"], "replaced");
    assert_eq!(view["problem"], "original failure");
    assert_eq!(view["retry"]["replacement"], 2);
    assert!(app.lock().procs.is_empty());
}

fn custom(app: &App, project: i64, change: impl Fn(&mut Settings)) {
    let mut s = Settings::default();
    change(&mut s);
    let st = app.lock();
    st.db
        .execute(
            "UPDATE projects SET config=NULL, custom=?2 WHERE id=?1",
            params![project, serde_json::to_string(&s).unwrap()],
        )
        .unwrap();
}

fn record_test_crash(app: &App, id: i64) {
    let st = app.lock();
    st.remember_crash(id, &st.agent(id).unwrap()).unwrap();
    st.db
        .execute("UPDATE agents SET state='crashed' WHERE id=?1", [id])
        .unwrap();
    st.db
        .execute(
            "UPDATE agent_retries SET eligible_at=0 WHERE agent_id=?1",
            [id],
        )
        .unwrap();
}

#[test]
fn user_reads_are_scoped_monotonic_and_persistent() {
    let app = app_with_two_projects();
    {
        let st = app.lock();
        st.db.execute_batch(
                "INSERT INTO threads(id,project,title,created_by,created_at) VALUES
                   (1,1,'mine',0,0),(2,1,'agents',1,0),(3,2,'other project',0,0);
                 INSERT INTO members(thread_id,agent_id) VALUES (1,0),(1,1),(2,1),(3,0),(3,2);
                 INSERT INTO messages(id,thread_id,sender,text,at) VALUES
                   (1,1,1,'first',0),(2,1,0,'own message',0),(3,2,1,'agent only',0),(4,3,2,'other project',0);",
            ).unwrap();
    }
    assert_eq!(app.thread(1).unwrap()["unread"], 1);
    assert_eq!(app.thread(1).unwrap()["last_read"], 0);
    assert_eq!(
        app.threads(Some(1), None)
            .unwrap()
            .iter()
            .find(|t| t["id"] == 2)
            .unwrap()["unread"],
        0
    );
    assert_eq!(
        app.projects()
            .unwrap()
            .iter()
            .map(|p| p["unread"].as_i64().unwrap())
            .collect::<Vec<_>>(),
        vec![1, 1]
    );
    // A later message is not cleared by an acknowledgement of the old snapshot.
    app.lock()
        .db
        .execute("INSERT INTO messages VALUES(5,1,1,'arrived later',0)", [])
        .unwrap();
    assert_eq!(app.read_thread(1, 2).unwrap()["unread"], 1);
    assert_eq!(app.read_thread(1, 1).unwrap()["last_read"], 2);
    assert_eq!(app.read_thread(1, 0).unwrap()["last_read"], 2);
    for invalid in [-1, 3, 4, 999] {
        assert_eq!(app.read_thread(1, invalid).unwrap_err().0, 400);
    }
    assert_eq!(app.read_thread(999, 0).unwrap_err().0, 404);
    assert_eq!(app.thread(3).unwrap()["unread"], 1);
    app.user_membership(1, false).unwrap();
    assert_eq!(app.thread(1).unwrap()["unread"], 0);
    app.user_membership(1, true).unwrap();
    assert_eq!(app.thread(1).unwrap()["last_read"], 2);
    assert_eq!(app.thread(1).unwrap()["unread"], 1);
    let home = app.home.clone();
    drop(app);
    let reopened = App::open(home, "http://127.0.0.1:0".into()).unwrap();
    assert_eq!(reopened.thread(1).unwrap()["last_read"], 2);
    assert_eq!(reopened.read_thread(1, 5).unwrap()["unread"], 0);
    assert_eq!(reopened.thread(3).unwrap()["unread"], 1);
}

fn state(app: &App, id: i64) -> (String, Option<String>) {
    let st = app.lock();
    st.db
        .query_row(
            "SELECT state, pause_reason FROM agents WHERE id=?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap()
}

fn set_usage(app: &App, pct: f64) {
    let st = app.lock();
    st.db
            .execute(
                "INSERT OR REPLACE INTO global.usage(provider,win,used_pct,resets_at,at) VALUES('claude','five_hour',?1,?2,0)",
                params![pct, now() + 3600],
            )
            .unwrap();
}

#[test]
fn usage_thresholds_act_per_project() {
    let app = app_with_two_projects();
    // Project 2 stops at 50%; project 1 keeps the Default 95%.
    custom(&app, 2, |s| {
        s.limits.usage.insert(
            "claude_five_hour".into(),
            Limit {
                soft: None,
                hard: Some(50.0),
            },
        );
    });
    set_usage(&app, 60.0);
    app.tick().unwrap();
    assert_eq!(state(&app, 1), ("idle".into(), None));
    assert_eq!(state(&app, 2), ("paused".into(), Some("limit".into())));
}

#[test]
fn full_usage_without_a_hard_limit_does_not_block_or_pause() {
    let app = app_with_two_projects();
    custom(&app, 1, |s| {
        for limit in s.limits.usage.values_mut() {
            limit.hard = None;
        }
    });
    app.lock()
        .db
        .execute("UPDATE agents SET model='claude-fable-5-1' WHERE id=1", [])
        .unwrap();
    for window in ["five_hour", "seven_day", "seven_day_fable"] {
        app.record_usage("claude", window, 100.0, None).unwrap();
    }
    app.record_usage("codex", "codex primary", 100.0, None)
        .unwrap();
    {
        let st = app.lock();
        let limits = &st.settings_for(Some(1)).limits;
        for (provider, model) in [("claude", "claude-fable-5-1"), ("codex", "gpt-6-sol")] {
            let checks = st.usage_checks(limits, provider, Some(model)).unwrap();
            assert!(!checks.is_empty());
            assert!(checks.iter().all(|check| !check.over(check.lim.hard)));
            assert!(st.model_no_room(1, provider, model).unwrap().is_none());
        }
    }
    app.tick().unwrap();
    assert_eq!(state(&app, 1).0, "idle");
    assert_eq!(state(&app, 2).0, "paused");
}

#[test]
fn an_unconfigured_usage_limit_does_not_synthesize_percentage_cutoffs() {
    let app = app_with_two_projects();
    app.record_usage("claude", "five_hour", 100.0, None)
        .unwrap();
    app.record_usage("claude", "seven_day_fable", 100.0, None)
        .unwrap();
    app.record_usage("codex", "codex primary", 100.0, None)
        .unwrap();
    let mut limits = Settings::default().limits;
    limits.usage.clear();
    let st = app.lock();
    assert!(st.usage_checks(&limits, "codex", None).unwrap().is_empty());
    assert!(
        st.usage_checks(&limits, "claude", Some("claude-fable-5-1"))
            .unwrap()
            .is_empty()
    );
}

fn usage_notice_count(app: &App, agent: i64, prefix: &str) -> usize {
    rows(
        &app.lock().db,
        "SELECT text FROM notices WHERE agent_id=?1 AND text LIKE ?2",
        params![agent, format!("{prefix}%")],
    )
    .unwrap()
    .len()
}

#[test]
fn soft_usage_warning_clears_once_survives_restart_and_rearms() {
    let app = app_with_two_projects();
    custom(&app, 1, |s| {
        s.limits.usage.insert(
            "claude_five_hour".into(),
            Limit {
                soft: Some(80.0),
                hard: None,
            },
        );
    });
    app.record_usage("claude", "five_hour", 85.0, None).unwrap();
    app.tick().unwrap();
    app.tick().unwrap();
    assert_eq!(usage_notice_count(&app, 1, "Soft limit reached"), 1);
    let home = app.home.clone();
    drop(app);
    let app = App::open(home, "http://127.0.0.1:0".into()).unwrap();
    app.tick().unwrap();
    assert_eq!(usage_notice_count(&app, 1, "Soft limit reached"), 1);
    // Samples can change within the same timestamp second.
    app.record_usage("claude", "five_hour", 80.0, None).unwrap();
    app.tick().unwrap();
    assert_eq!(
        usage_notice_count(&app, 1, "Previous soft warning cleared"),
        0
    );
    app.record_usage("claude", "five_hour", 79.0, None).unwrap();
    app.tick().unwrap();
    app.tick().unwrap();
    assert_eq!(
        usage_notice_count(&app, 1, "Previous soft warning cleared"),
        1
    );
    assert_eq!(state(&app, 1).0, "idle");
    assert!(
        app.lock().procs.is_empty(),
        "a notice alone must not wake an idle agent"
    );
    app.record_usage("claude", "five_hour", 90.0, None).unwrap();
    app.tick().unwrap();
    assert_eq!(usage_notice_count(&app, 1, "Soft limit reached"), 2);
}

#[test]
fn soft_usage_windows_clear_independently_without_inventing_recovery() {
    let app = app_with_two_projects();
    custom(&app, 1, |s| {
        for name in ["claude_five_hour", "claude_seven_day"] {
            s.limits.usage.insert(
                name.into(),
                Limit {
                    soft: Some(80.0),
                    hard: None,
                },
            );
        }
    });
    app.record_usage("claude", "five_hour", 85.0, Some(now() - 1))
        .unwrap();
    app.record_usage("claude", "seven_day", 90.0, None).unwrap();
    app.tick().unwrap();
    assert_eq!(usage_notice_count(&app, 1, "Soft limit reached"), 2);
    crate::usage::finish(&app, "claude", Err("unavailable".into())).unwrap();
    app.lock()
        .db
        .execute(
            "DELETE FROM global.usage WHERE provider='claude' AND win='seven_day'",
            [],
        )
        .unwrap();
    app.tick().unwrap();
    assert_eq!(
        usage_notice_count(&app, 1, "Previous soft warning cleared"),
        0
    );
    app.record_usage("claude", "five_hour", 10.0, None).unwrap();
    app.tick().unwrap();
    let notices = rows(
        &app.lock().db,
        "SELECT text FROM notices WHERE agent_id=1 AND text LIKE 'Previous soft warning cleared%'",
        [],
    )
    .unwrap();
    assert_eq!(notices.len(), 1);
    assert!(notices[0]["text"].as_str().unwrap().contains("five-hour"));
    assert_eq!(
        app.lock()
            .db
            .query_row(
                "SELECT count(*) FROM usage_soft_warnings WHERE agent_id=1",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        1
    );
    app.record_usage("claude", "seven_day", 20.0, None).unwrap();
    app.tick().unwrap();
    assert_eq!(
        usage_notice_count(&app, 1, "Previous soft warning cleared"),
        2
    );
}

#[test]
fn soft_usage_codex_scope_retains_missing_and_later_offending_windows() {
    let app = app_with_two_projects();
    app.lock()
        .db
        .execute(
            "UPDATE agents SET harness='codex',model='gpt-6-sol' WHERE id=1",
            [],
        )
        .unwrap();
    custom(&app, 1, |s| {
        s.limits.usage.insert(
            "codex".into(),
            Limit {
                soft: Some(80.0),
                hard: None,
            },
        );
    });
    app.record_usage("codex", "primary", 85.0, None).unwrap();
    app.record_usage("codex", "secondary", 10.0, None).unwrap();
    app.tick().unwrap();
    app.record_usage("codex", "secondary", 90.0, None).unwrap();
    app.tick().unwrap();
    assert_eq!(usage_notice_count(&app, 1, "Soft limit reached"), 1);
    app.record_usage("codex", "primary", 5.0, None).unwrap();
    app.lock()
        .db
        .execute(
            "DELETE FROM global.usage WHERE provider='codex' AND win='secondary'",
            [],
        )
        .unwrap();
    app.tick().unwrap();
    assert_eq!(
        usage_notice_count(&app, 1, "Previous soft warning cleared"),
        0
    );
    app.record_usage("codex", "secondary", 15.0, None).unwrap();
    app.tick().unwrap();
    assert_eq!(
        usage_notice_count(&app, 1, "Previous soft warning cleared"),
        1
    );
    let text = rows(
        &app.lock().db,
        "SELECT text FROM notices WHERE agent_id=1 AND text LIKE 'Previous soft warning cleared%'",
        [],
    )
    .unwrap();
    assert!(
        text[0]["text"]
            .as_str()
            .unwrap()
            .contains("codex subscription usage is now 15%")
    );
}

#[test]
fn soft_usage_codex_stream_and_status_share_verified_window_identity() {
    let app = app_with_two_projects();
    app.lock()
        .db
        .execute(
            "UPDATE agents SET harness='codex',model='gpt-6-sol' WHERE id=1",
            [],
        )
        .unwrap();
    custom(&app, 1, |s| {
        s.limits.usage.insert(
            "codex".into(),
            Limit {
                soft: Some(80.0),
                hard: None,
            },
        );
    });
    let stream = |bucket: &str| {
        for event in crate::harness::parse_line(
            "codex",
            &json!({"type":"event_msg","payload":{
                "type":"token_count","rate_limits":{"limit_id":bucket,
                    "primary":{"used_percent":85,"window_minutes":300},
                    "secondary":{"used_percent":95,"window_minutes":10080}}
            }})
            .to_string(),
        ) {
            if let crate::harness::Event::Usage {
                win,
                used_pct,
                resets_at,
            } = event
            {
                app.record_usage("codex", &win, used_pct, resets_at)
                    .unwrap();
            }
        }
    };
    stream("codex");
    app.tick().unwrap();
    assert_eq!(usage_notice_count(&app, 1, "Soft limit reached"), 1);
    crate::usage::finish(
        &app,
        "codex",
        crate::usage::parse(
            "codex",
            &json!({"rateLimits":{
                "primary":{"usedPercent":10},"secondary":{"usedPercent":20}
            }}),
        ),
    )
    .unwrap();
    app.tick().unwrap();
    assert_eq!(
        usage_notice_count(&app, 1, "Previous soft warning cleared"),
        1
    );

    stream("other-model");
    app.tick().unwrap();
    assert_eq!(usage_notice_count(&app, 1, "Soft limit reached"), 2);
    crate::usage::finish(
        &app,
        "codex",
        crate::usage::parse(
            "codex",
            &json!({"rateLimitsByLimitId":{
                "codex":{"primary":{"usedPercent":5},"secondary":{"usedPercent":10}}
            }}),
        ),
    )
    .unwrap();
    app.tick().unwrap();
    assert_eq!(
        usage_notice_count(&app, 1, "Previous soft warning cleared"),
        1,
        "a genuinely omitted bucket is still unknown"
    );
    crate::usage::finish(
        &app,
        "codex",
        crate::usage::parse(
            "codex",
            &json!({"rateLimitsByLimitId":{
                "codex":{"primary":{"usedPercent":5},"secondary":{"usedPercent":10}},
                "other-model":{"primary":{"usedPercent":15},"secondary":{"usedPercent":20}}
            }}),
        ),
    )
    .unwrap();
    app.tick().unwrap();
    assert_eq!(
        usage_notice_count(&app, 1, "Previous soft warning cleared"),
        2
    );
}

#[test]
fn soft_usage_codex_derived_account_windows_clear_only_on_explicit_proof() {
    let app = app_with_two_projects();
    app.lock()
        .db
        .execute(
            "UPDATE agents SET harness='codex',model='gpt-6-sol' WHERE id=1",
            [],
        )
        .unwrap();
    custom(&app, 1, |s| {
        s.limits.usage.insert(
            "codex".into(),
            Limit {
                soft: Some(80.0),
                hard: None,
            },
        );
    });
    let observe = |value: Value| {
        crate::usage::finish(&app, "codex", crate::usage::parse("codex", &value)).unwrap();
        app.tick().unwrap();
    };
    observe(json!({"rateLimits":{"primary":{"usedPercent":10},
            "spendControlReached":true,"rateLimitReachedType":"weekly"},"ordinaryUsageAllowed":false}));
    assert_eq!(usage_notice_count(&app, 1, "Soft limit reached"), 1);
    observe(json!({"rateLimits":{"primary":{"usedPercent":5}}}));
    assert_eq!(
        usage_notice_count(&app, 1, "Previous soft warning cleared"),
        0
    );
    observe(json!({"rateLimits":{"primary":{"usedPercent":5}},"ordinaryUsageAllowed":true}));
    assert_eq!(
        usage_notice_count(&app, 1, "Previous soft warning cleared"),
        0,
        "global availability does not prove the bucket recovered"
    );
    observe(json!({"rateLimits":{"primary":{"usedPercent":5},
            "spendControlReached":false,"rateLimitReachedType":null},"ordinaryUsageAllowed":true}));
    observe(json!({"rateLimits":{"primary":{"usedPercent":5},
            "spendControlReached":false,"rateLimitReachedType":null},"ordinaryUsageAllowed":true}));
    assert_eq!(
        usage_notice_count(&app, 1, "Previous soft warning cleared"),
        1
    );
    observe(
        json!({"rateLimitsByLimitId":{"other-model":{"primary":{"usedPercent":5},
            "spendControlReached":true,"rateLimitReachedType":null}},"ordinaryUsageAllowed":true}),
    );
    observe(
        json!({"rateLimitsByLimitId":{"codex":{"primary":{"usedPercent":5},
            "spendControlReached":false,"rateLimitReachedType":null}},"ordinaryUsageAllowed":true}),
    );
    assert_eq!(
        usage_notice_count(&app, 1, "Previous soft warning cleared"),
        1,
        "missing bucket flags cannot clear its previous warning"
    );
}

#[test]
fn soft_usage_config_edits_do_not_claim_recovery_and_lower_limits_still_apply() {
    let app = app_with_two_projects();
    custom(&app, 1, |s| {
        s.limits.usage.insert(
            "claude_five_hour".into(),
            Limit {
                soft: Some(80.0),
                hard: None,
            },
        );
    });
    app.record_usage("claude", "five_hour", 85.0, None).unwrap();
    app.tick().unwrap();
    custom(&app, 1, |s| {
        s.limits.usage.insert(
            "claude_five_hour".into(),
            Limit {
                soft: Some(90.0),
                hard: None,
            },
        );
    });
    app.tick().unwrap();
    custom(&app, 1, |s| {
        s.limits.usage.clear();
    });
    app.tick().unwrap();
    assert_eq!(
        usage_notice_count(&app, 1, "Previous soft warning cleared"),
        0
    );
    custom(&app, 1, |s| {
        s.limits.usage.insert(
            "claude_five_hour".into(),
            Limit {
                soft: Some(60.0),
                hard: None,
            },
        );
    });
    app.record_usage("claude", "five_hour", 70.0, None).unwrap();
    app.tick().unwrap();
    assert_eq!(
        usage_notice_count(&app, 1, "Previous soft warning cleared"),
        0
    );
    app.record_usage("claude", "five_hour", 50.0, None).unwrap();
    app.tick().unwrap();
    assert_eq!(
        usage_notice_count(&app, 1, "Previous soft warning cleared"),
        1
    );
}

#[test]
fn soft_usage_notice_and_warning_state_commit_together() {
    let app = app_with_two_projects();
    app.record_usage("claude", "five_hour", 85.0, None).unwrap();
    app.lock().db.execute_batch("CREATE TRIGGER reject_soft_notice BEFORE INSERT ON notices WHEN NEW.agent_id=1 BEGIN SELECT RAISE(ABORT,'injected notice failure'); END;").unwrap();
    assert!(app.tick().is_err());
    assert_eq!(
        app.lock()
            .db
            .query_row(
                "SELECT count(*) FROM usage_soft_warnings WHERE agent_id=1",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        0
    );
    app.lock()
        .db
        .execute_batch("DROP TRIGGER reject_soft_notice")
        .unwrap();
    app.tick().unwrap();
    app.record_usage("claude", "five_hour", 10.0, None).unwrap();
    app.lock().db.execute_batch("CREATE TRIGGER reject_clear_notice BEFORE INSERT ON notices WHEN NEW.agent_id=1 BEGIN SELECT RAISE(ABORT,'injected clear failure'); END;").unwrap();
    assert!(app.tick().is_err());
    assert_eq!(
        app.lock()
            .db
            .query_row(
                "SELECT count(*) FROM usage_soft_warnings WHERE agent_id=1",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        1
    );
    app.lock()
        .db
        .execute_batch("DROP TRIGGER reject_clear_notice")
        .unwrap();
    app.tick().unwrap();
    assert_eq!(
        usage_notice_count(&app, 1, "Previous soft warning cleared"),
        1
    );
}

#[test]
fn claude_windows_have_independent_limits_and_both_must_clear() {
    let app = app_with_two_projects();
    custom(&app, 1, |s| {
        s.limits.usage.insert(
            "claude_five_hour".into(),
            Limit {
                soft: Some(30.0),
                hard: Some(90.0),
            },
        );
        s.limits.usage.insert(
            "claude_seven_day".into(),
            Limit {
                soft: Some(40.0),
                hard: Some(70.0),
            },
        );
    });
    app.record_usage("claude", "five_hour", 40.0, Some(now() + 60))
        .unwrap();
    app.record_usage("claude", "seven_day", 80.0, Some(now() + 600))
        .unwrap();
    app.tick().unwrap();
    assert_eq!(state(&app, 1).0, "paused");
    assert_eq!(state(&app, 2).0, "idle");
    drop(app.wait_stopped(app.lock(), &[1]));
    let notices = rows(
        &app.lock().db,
        "SELECT text FROM notices WHERE agent_id=1",
        [],
    )
    .unwrap();
    assert!(
        notices
            .iter()
            .any(|n| n["text"].as_str().unwrap().contains("five-hour"))
    );
    assert!(
        notices
            .iter()
            .any(|n| n["text"].as_str().unwrap().contains("weekly"))
    );
    app.record_usage("claude", "five_hour", 0.0, Some(now() + 60))
        .unwrap();
    app.tick().unwrap();
    assert_eq!(
        state(&app, 1).0,
        "paused",
        "five-hour reset cannot clear the weekly limit"
    );
    let incomplete = crate::usage::parse("claude", &json!({"five_hour":{"utilization":0}}));
    crate::usage::finish(&app, "claude", incomplete).unwrap();
    app.tick().unwrap();
    assert_eq!(
        state(&app, 1).0,
        "paused",
        "incomplete status cannot clear a weekly limit"
    );
    app.record_usage("claude", "seven_day", 0.0, Some(now() + 600))
        .unwrap();
    app.tick().unwrap();
    assert_eq!(state(&app, 1).0, "idle");
    app.record_usage("claude", "five_hour", 92.0, None).unwrap();
    app.tick().unwrap();
    assert_eq!(
        state(&app, 1).0,
        "paused",
        "five-hour threshold acts independently"
    );
    assert_eq!(state(&app, 2).0, "idle");
    assert!(app.lock().limits_text(Some(1)).unwrap().contains("weekly"));
}

#[test]
fn named_followup_rechecks_work_and_permission_at_finish() {
    for condition in ["pending", "fetched", "handled", "revoked", "crashed"] {
        let app = app_with_two_projects();
        {
            let mut st = app.lock();
            st.starts_held = true;
            st.db.execute_batch("UPDATE agents SET state='working',project=1,done_req=1;
                    INSERT INTO control_grants VALUES(2,'[{\"action\":\"reopen\",\"scope\":\"project\",\"states\":[\"closed\"]}]');").unwrap();
        }
        let (tid, _) = app
            .new_thread(0, Some(1), "notes", &["1".into(), "2".into()], true, &[])
            .unwrap();
        let (mid, _) = app.post_message(2, tid, "follow-up", &[], Some(1)).unwrap();
        {
            let st = app.lock();
            st.mark_notified(1).unwrap();
            match condition {
                "fetched" => {
                    st.db.execute("INSERT INTO message_receipts(message_id,agent_id,fetched_at) VALUES(?1,1,1)",[mid]).unwrap();
                }
                "handled" => {
                    st.db
                        .execute("INSERT INTO marks VALUES(1,?1,'handled')", [mid])
                        .unwrap();
                }
                "revoked" => {
                    st.db.execute("DELETE FROM control_grants", []).unwrap();
                }
                _ => {}
            }
        }
        app.turn_ended(1, 100, condition != "crashed", None)
            .unwrap();
        let st = app.lock();
        assert_eq!(
            st.agent(1).unwrap().state,
            match condition {
                "pending" => "done",
                "crashed" => "crashed",
                _ => "closed",
            },
            "{condition}"
        );
        assert_eq!(st.has_pending_messages(1).unwrap(), condition == "pending");
        assert_eq!(
            st.db
                .query_row("SELECT count(*) FROM reopen_requests", [], |r| r
                    .get::<_, i64>(0))
                .unwrap(),
            0
        );
    }
}

#[test]
fn closed_agents_keep_user_and_peer_messages_without_waking() {
    let app = app_with_two_projects();
    {
        let st = app.lock();
        st.db.execute_batch("UPDATE agents SET state='closed' WHERE id=1;
                INSERT INTO agents(id,project,name,task,harness,model,effort,state,launched_by,launched_at)
                VALUES(3,1,'peer','task','claude','m','e','closed',0,0);").unwrap();
    }
    let (tid, _) = app
        .new_thread(0, Some(1), "waiting", &["1".into()], true, &[])
        .unwrap();
    let (_, user) = app.post(0, tid, "user message").unwrap();
    app.add_members(tid, &["3".into()], 3).unwrap();
    let (_, peer) = app.post(3, tid, "peer message").unwrap();
    assert!(
        user.iter()
            .any(|(id, why)| *id == 1 && why == "closed. Messages wait until it is reopened")
    );
    assert!(
        peer.iter()
            .any(|(id, why)| *id == 1 && why == "closed. Messages wait until it is reopened")
    );
    app.add_members(tid, &["1".into()], 0).unwrap();
    // A queue saved by an older server must not restart a closed agent either.
    app.lock()
        .db
        .execute("UPDATE agents SET wake_queued_at=1 WHERE id=1", [])
        .unwrap();
    app.tick().unwrap();
    app.turn_ended(1, 0, true, None).unwrap();
    assert_eq!(state(&app, 1).0, "closed");
    assert!(app.lock().procs.is_empty());
    assert_eq!(app.inbox(1, "new").unwrap().len(), 2);
    assert!(app.agent_view(1).unwrap()["wake_queued_at"].is_null());
}

#[test]
fn usage_settings_validate_explicit_windows_without_legacy_provider_defaults() {
    let mut settings = Settings::default();
    settings.limits.usage.clear();
    assert!(settings.check().is_ok());
    assert!(settings.limits.usage_limit("claude", "five_hour").is_none());
    settings.limits.usage.insert(
        "claude".into(),
        Limit {
            soft: Some(80.0),
            hard: Some(95.0),
        },
    );
    assert!(
        settings
            .check()
            .unwrap_err()
            .1
            .contains("unknown subscription window")
    );
    settings.limits.usage.remove("claude");
    settings.limits.usage.insert(
        "claude_seven_day".into(),
        Limit {
            soft: None,
            hard: Some(60.0),
        },
    );
    assert!(settings.check().is_ok());
    assert!(settings.limits.usage_limit("claude", "five_hour").is_none());
    assert_eq!(
        settings
            .limits
            .usage_limit("claude", "seven_day")
            .unwrap()
            .hard,
        Some(60.0)
    );
    settings
        .limits
        .usage
        .get_mut("claude_seven_day")
        .unwrap()
        .hard = Some(101.0);
    assert!(settings.check().is_err());
}
#[test]
fn codex_usage_stays_aggregated_without_duplicate_warnings() {
    let app = app_with_two_projects();
    app.record_usage("codex", "primary (10080m)", 85.0, None)
        .unwrap();
    app.record_usage("codex", "codex primary", 80.0, None)
        .unwrap();
    let st = app.lock();
    let checks = st
        .usage_checks(&Settings::default().limits, "codex", None)
        .unwrap();
    assert_eq!(checks.len(), 1);
    assert_eq!(checks[0].value, 85.0);
    assert!(checks[0].over(checks[0].lim.soft));
}

#[test]
fn codex_missing_high_windows_do_not_clear_hard_limits_through_checks_or_restart() {
    let app = app_with_two_projects();
    app.lock()
        .db
        .execute(
            "UPDATE agents SET harness='codex',model='gpt-6-sol' WHERE id=1",
            [],
        )
        .unwrap();
    custom(&app, 1, |s| {
        s.limits.usage.insert(
            "codex".into(),
            Limit {
                soft: Some(80.0),
                hard: Some(90.0),
            },
        );
    });
    crate::usage::finish(&app,"codex",crate::usage::parse("codex",&json!({"rateLimitsByLimitId":{
            "codex":{"primary":{"usedPercent":95,"resetsAt":now()-60},"secondary":{"usedPercent":10}}
        }}))).unwrap();
    app.tick().unwrap();
    drop(app.wait_stopped(app.lock(), &[1]));
    assert_eq!(state(&app, 1).0, "paused");
    app.lock()
        .db
        .execute(
            "UPDATE global.usage SET at=?1 WHERE provider='codex' AND win='codex primary'",
            [now() - 600],
        )
        .unwrap();
    let observed = app
        .lock()
        .db
        .query_row(
            "SELECT at FROM global.usage WHERE provider='codex' AND win='codex primary'",
            [],
            |r| r.get::<_, i64>(0),
        )
        .unwrap();
    crate::usage::finish(
        &app,
        "codex",
        crate::usage::parse(
            "codex",
            &json!({"rateLimitsByLimitId":{
                "codex":{"secondary":{"usedPercent":10}}
            }}),
        ),
    )
    .unwrap();
    crate::usage::finish(&app, "codex", Err("usage unavailable".into())).unwrap();
    app.tick().unwrap();
    assert_eq!(
        state(&app, 1).0,
        "paused",
        "missing readings/errors/elapsed resets do not prove recovery"
    );
    assert_eq!(
        app.lock()
            .db
            .query_row(
                "SELECT at FROM global.usage WHERE provider='codex' AND win='codex primary'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        observed
    );
    let home = app.home.clone();
    drop(app);
    let app = App::open(home, "http://127.0.0.1:0".into()).unwrap();
    app.tick().unwrap();
    assert_eq!(state(&app, 1).0, "paused");
    crate::usage::finish(
        &app,
        "codex",
        crate::usage::parse(
            "codex",
            &json!({"rateLimitsByLimitId":{
                "codex":{"primary":{"usedPercent":89},"secondary":{"usedPercent":10}}
            }}),
        ),
    )
    .unwrap();
    app.tick().unwrap();
    assert_eq!(
        state(&app, 1).0,
        "idle",
        "a real below-hard reading clears the limit"
    );
}

#[test]
fn codex_derived_account_limits_need_explicit_clear_for_hard_recovery() {
    let app = app_with_two_projects();
    app.lock()
        .db
        .execute(
            "UPDATE agents SET harness='codex',model='gpt-6-sol' WHERE id=1",
            [],
        )
        .unwrap();
    let observe = |value: Value| {
        crate::usage::finish(&app, "codex", crate::usage::parse("codex", &value)).unwrap();
        app.tick().unwrap();
    };
    observe(json!({"rateLimits":{"primary":{"usedPercent":10},
            "spendControlReached":true,"rateLimitReachedType":"weekly"},"ordinaryUsageAllowed":false}));
    drop(app.wait_stopped(app.lock(), &[1]));
    assert_eq!(state(&app, 1).0, "paused");
    observe(json!({"rateLimits":{"primary":{"usedPercent":10}},"ordinaryUsageAllowed":true}));
    assert_eq!(
        state(&app, 1).0,
        "paused",
        "global availability doesn't clear a missing bucket condition"
    );
    observe(json!({"rateLimits":{"primary":{"usedPercent":10},
            "spendControlReached":false,"rateLimitReachedType":null},"ordinaryUsageAllowed":true}));
    assert_eq!(state(&app, 1).0, "idle");
}

#[test]
fn codex_synthetic_quota_marker_requires_a_post_interruption_status_check() {
    let app = app_with_two_projects();
    custom(&app, 1, |s| s.limits.usage.clear());
    app.lock()
        .db
        .execute(
            "UPDATE agents SET harness='codex',model='gpt-6-sol' WHERE id=1",
            [],
        )
        .unwrap();
    app.record_usage("codex", "codex primary", 10.0, None)
        .unwrap();
    app.limit_hit(1, "actual provider interruption").unwrap();
    drop(app.wait_stopped(app.lock(), &[1]));
    app.lock().db.execute("INSERT INTO global.usage_checks(provider,attempted_at) VALUES('codex',(SELECT at-1 FROM global.usage WHERE provider='codex' AND win='limit'))",[]).unwrap();
    let check = || {
        crate::usage::finish(
            &app,
            "codex",
            crate::usage::parse(
                "codex",
                &json!({"rateLimits":{"primary":{"usedPercent":5}}}),
            ),
        )
        .unwrap()
    };
    check();
    app.tick().unwrap();
    assert_eq!(state(&app, 1).0, "paused");
    app.lock()
        .db
        .execute(
            "UPDATE global.usage SET at=?1 WHERE provider='codex' AND win='limit'",
            [now() - 2],
        )
        .unwrap();
    app.lock()
        .db
        .execute(
            "UPDATE global.usage_checks SET attempted_at=?1 WHERE provider='codex'",
            [now()],
        )
        .unwrap();
    check();
    app.tick().unwrap();
    assert_eq!(state(&app, 1).0, "idle");
    assert!(app.lock().window_pct("codex", "limit").unwrap().is_none());
}

#[test]
fn startup_hold_preserves_limit_pauses_and_honors_keep_paused_after_release() {
    let app = app_with_two_projects();
    {
        let mut st = app.lock();
        st.starts_held = true;
        st.db.execute_batch("UPDATE agents SET state='paused',pause_reason='limit',pause_from='idle',paused_at=1").unwrap();
    }
    set_usage(&app, 10.0);
    app.tick().unwrap();
    assert_eq!(state(&app, 1), ("paused".into(), Some("limit".into())));
    assert_eq!(app.resume(1, "user").unwrap_err().0, 409);
    assert_eq!(app.resume_all(None, "user").unwrap_err().0, 409);
    app.keep_paused(1, "user").unwrap();
    app.lock().starts_held = false;
    app.tick().unwrap();
    assert_eq!(state(&app, 1), ("paused".into(), Some("user".into())));
    assert_eq!(state(&app, 2), ("idle".into(), None));
}

#[test]
fn startup_hold_commits_message_wakes_durably_and_reports_failed_starts_once() {
    let app = app_with_two_projects();
    let (tid, _) = app
        .new_thread(0, Some(1), "coordination", &["1".into()], true, &[])
        .unwrap();
    app.lock().starts_held = true;
    let (mid, skips) = app.post(0, tid, "queued work").unwrap();
    assert_eq!(
        skips,
        vec![(1, "automatic starts are held for this project".into())]
    );
    app.tick().unwrap();
    let home = app.home.clone();
    drop(app);
    let app = App::open(home, "http://127.0.0.1:0".into()).unwrap();
    {
        let mut st = app.lock();
        assert_eq!(st.pending(1).unwrap(), vec![(mid, 0)]);
        assert!(
            st.db
                .query_row(
                    "SELECT wake_queued_at IS NOT NULL FROM agents WHERE id=1",
                    [],
                    |r| r.get::<_, bool>(0)
                )
                .unwrap()
        );
        st.stopping_agents.insert(1);
    }
    app.tick().unwrap();
    assert_eq!(state(&app, 1).0, "idle");
    app.lock().stopping_agents.remove(&1);
    // Unit runs have no provider binary. Release attempts startup once.
    assert!(app.tick().unwrap_err().1.contains("can't start claude"));
    app.tick().unwrap();
    let st = app.lock();
    assert_eq!(st.agent(1).unwrap().state, "crashed");
    assert_eq!(st.pending(1).unwrap(), vec![(mid, 0)]);
    assert_eq!(
        st.db
            .query_row(
                "SELECT count(*) FROM events WHERE kind='agent.failed' AND agent=1",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        1
    );
}

#[test]
fn startup_hold_defers_replacement_start_and_explicit_launch_and_reopen() {
    let (app, successor) = waiting_replacement_app();
    app.lock().starts_held = true;
    custom(&app, 1, |s| {
        s.harnesses.get_mut("codex").unwrap().enabled = true
    });
    app.tick().unwrap();
    assert_eq!(app.agent_view(successor).unwrap()["state"], "done");
    assert!(App::has_start(&app.lock(), successor).unwrap());
    assert_eq!(
        app.launch(0, None, Some(1), replacement_request())
            .unwrap_err()
            .0,
        409
    );
    app.close(successor, "user").unwrap();
    assert_eq!(app.reopen(successor, "user").unwrap_err().0, 409);
    assert_eq!(app.agent_view(successor).unwrap()["state"], "closed");
}

#[test]
fn agents_see_both_project_recovery_policies_in_limits_and_the_briefing() {
    let app = app_with_two_projects();
    custom(&app, 1, |s| s.auto_resume = false);
    let disabled = app.limits(Some(1)).unwrap();
    let enabled = app.limits(Some(2)).unwrap();
    assert_eq!(disabled["auto_resume"], false);
    assert_eq!(enabled["auto_resume"], true);
    assert_eq!(enabled["crash_retries"], json!({}));
    for (id, limits, label) in [
        (1, disabled, "Auto-resume is off"),
        (2, enabled, "Auto-resume is on"),
    ] {
        let text = limits["text"].as_str().unwrap();
        assert!(text.contains(label));
        assert!(text.contains("Other crashes: automatic recovery is off"));
        assert!(app.briefing(&app.lock(), id).unwrap().contains(text));
    }
}

#[test]
fn auto_resume_follows_each_projects_setting() {
    let app = app_with_two_projects();
    custom(&app, 1, |s| s.auto_resume = false);
    {
        let st = app.lock();
        st.db
                .execute(
                    "UPDATE agents SET state='paused', pause_reason='limit', pause_from='idle', paused_at=?1",
                    [now() - 60],
                )
                .unwrap();
    }
    set_usage(&app, 10.0);
    app.tick().unwrap();
    assert_eq!(state(&app, 1), ("paused".into(), Some("limit".into())));
    assert_eq!(state(&app, 2), ("idle".into(), None));
}

#[test]
fn subscription_stops_without_hard_limits_need_fresh_confirmed_usage() {
    let app = app_with_two_projects();
    custom(&app, 1, |s| s.limits.usage.clear());
    app.limit_hit(1, "subscription exhausted").unwrap();
    drop(app.wait_stopped(app.lock(), &[1]));
    {
        let st = app.lock();
        st.db
            .execute("UPDATE global.usage SET resets_at=?1", [now() - 10])
            .unwrap();
    }
    app.tick().unwrap();
    assert_eq!(state(&app, 1).0, "paused");
    crate::usage::finish(&app, "claude", Err("status unavailable".into())).unwrap();
    app.tick().unwrap();
    assert_eq!(state(&app, 1).0, "paused");
    app.lock()
        .db
        .execute(
            "INSERT INTO global.usage_checks(provider,attempted_at) VALUES('claude',?1)",
            [now() - 1],
        )
        .unwrap();
    // A check that started before the interruption must not clear its marker.
    crate::usage::finish(
        &app,
        "claude",
        Ok(vec![crate::usage::Window {
            name: "five_hour".into(),
            used: 0.0,
            reset: Some(now() + 60),
        }]),
    )
    .unwrap();
    app.tick().unwrap();
    assert_eq!(state(&app, 1).0, "paused");
    {
        let st = app.lock();
        st.db
            .execute(
                "UPDATE global.usage SET at=?1 WHERE win='limit'",
                [now() - 1],
            )
            .unwrap();
        st.db
            .execute(
                "UPDATE global.usage_checks SET attempted_at=?1 WHERE provider='claude'",
                [now()],
            )
            .unwrap();
    }
    crate::usage::finish(
        &app,
        "claude",
        Ok(vec![crate::usage::Window {
            name: "five_hour".into(),
            used: 0.0,
            reset: Some(now() + 60),
        }]),
    )
    .unwrap();
    app.tick().unwrap();
    assert_eq!(state(&app, 1).0, "idle");
}

#[test]
fn automatic_recovery_waits_for_an_active_slot() {
    let app = app_with_two_projects();
    custom(&app, 1, |s| s.limits.active.hard = Some(1.0));
    {
        let st = app.lock();
        st.db.execute("UPDATE agents SET project=1,state='paused',pause_reason='limit',pause_from='idle',paused_at=?1", [now()-60]).unwrap();
    }
    set_usage(&app, 0.0);
    app.tick().unwrap();
    assert_eq!(state(&app, 1).0, "idle");
    assert_eq!(state(&app, 2).0, "paused");
    app.tick().unwrap();
    assert_eq!(state(&app, 2).0, "paused");
    app.lock()
        .db
        .execute("UPDATE agents SET state='closed' WHERE id=1", [])
        .unwrap();
    app.tick().unwrap();
    assert_eq!(state(&app, 2).0, "idle");
}

#[test]
fn guidance_is_literal_and_cannot_remove_the_generated_briefing() {
    let app = app_with_two_projects();
    custom(&app, 1, |s| {
        s.prompts.launch = "Literal {task} {updates} <tag>".into()
    });
    let text = app.briefing(&app.lock(), 1).unwrap();
    assert!(text.contains("Literal {task} {updates} <tag>"));
    assert!(
        text.contains("## Your task")
            && text.contains("## Limits and rules right now")
            && text.contains(GUIDE)
    );
    assert!(
        GlobalSettings {
            usage_poll_secs: 0,
            ..GlobalSettings::default()
        }
        .check()
        .is_err()
    );
}

#[test]
fn shared_guidance_applies_once_on_a_fresh_resume() {
    let app = app_with_two_projects();
    let version = app.prompt_rules(1).unwrap();
    let apply = |values: Value| {
        app.set_prompt_rules(1,version["version"].as_str().unwrap(),serde_json::from_value(json!([{"occasions":values,"audience":{"type":"agents","ids":[1]},"text":"shared instruction"}])).unwrap())
    };
    assert!(apply(json!([])).is_err());
    assert!(apply(json!(["resume", "resume"])).is_err());
    apply(json!(["launch", "wake", "resume", "compact"])).unwrap();
    let st = app.lock();
    let launch = app.briefing(&st, 1).unwrap();
    for event in [Occasion::Wake, Occasion::Resume] {
        let extra = guidance::compose(&st, 1, event, String::new()).unwrap();
        assert_eq!(
            format!("{launch}{extra}")
                .matches("shared instruction")
                .count(),
            1
        );
    }
    st.db
        .execute(
            "UPDATE agents SET session_started=1,session_id='existing' WHERE id=1",
            [],
        )
        .unwrap();
    for event in [Occasion::Wake, Occasion::Resume, Occasion::Compact] {
        assert_eq!(
            guidance::compose(&st, 1, event, String::new())
                .unwrap()
                .matches("shared instruction")
                .count(),
            1
        );
    }
}

#[test]
fn fresh_wake_and_resume_previews_include_the_launch_briefing_once() {
    let app = app_with_two_projects();
    let current = app.prompt_rules(1).unwrap();
    app.set_prompt_rules(
        1,
        current["version"].as_str().unwrap(),
        serde_json::from_value(json!([{"occasions":["launch","wake","resume"],
                "audience":{"type":"agents","ids":[1]},"text":"One shared note"}]))
        .unwrap(),
    )
    .unwrap();
    for occasion in [Occasion::Wake, Occasion::Resume] {
        let fresh = app.guidance_preview(1, Some(1), occasion).unwrap();
        assert!(fresh["builtin"].as_str().unwrap().contains("## Your task"));
        assert_eq!(
            fresh["additions"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|v| v["text"] == "One shared note")
                .count(),
            1
        );
    }
    app.lock()
        .db
        .execute(
            "UPDATE agents SET session_started=1,session_id='existing' WHERE id=1",
            [],
        )
        .unwrap();
    for occasion in [Occasion::Wake, Occasion::Resume] {
        let continued = app.guidance_preview(1, Some(1), occasion).unwrap();
        assert!(
            !continued["builtin"]
                .as_str()
                .unwrap()
                .contains("## Your task")
        );
        assert_eq!(
            continued["additions"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|v| v["text"] == "One shared note")
                .count(),
            1
        );
    }
}

#[test]
fn scoped_guidance_tracks_current_group_and_true_replacement_lineage() {
    let app = app_with_two_projects();
    let pid = 1;
    {
        let st = app.lock();
        st.db.execute_batch("UPDATE agents SET grp='team' WHERE id=1;
                INSERT INTO agents(id,project,name,task,harness,model,effort,state,launched_by,launched_at)
                VALUES(3,1,'helper','t','claude','m','e','idle',1,0),
                      (4,1,'successor','t','codex','m','e','idle',0,0);").unwrap();
    }
    let empty = app.prompt_rules(pid).unwrap();
    let version = empty["version"].as_str().unwrap();
    let rule = |audience: Value, text: &str| json!({"audience":audience,"text":text,"occasions":["compact"]});
    let rules = json!([
        rule(json!({"type":"agents","ids":[1,4]}), "one selected rule"),
        rule(json!({"type":"group","name":"team"}), "group rule")
    ]);
    app.set_prompt_rules(pid, version, serde_json::from_value(rules.clone()).unwrap())
        .unwrap();
    assert_eq!(
        app.set_prompt_rules(pid, version, vec![]).unwrap_err().0,
        409
    );
    custom(&app, pid, |s| s.prompts.compact = "config rule".into());
    let result = app.compaction_guidance(1).unwrap();
    assert!(result.starts_with(guidance::COMPACT));
    assert!(result.contains("config rule\n\ngroup rule\n\none selected rule"));
    assert!(
        !app.compaction_guidance(3)
            .unwrap()
            .contains("one selected rule")
    );
    assert!(!app.compaction_guidance(2).unwrap().contains("config rule"));
    app.set_group(1, "other").unwrap();
    assert!(!app.compaction_guidance(1).unwrap().contains("group rule"));
    {
        let st = app.lock();
        controls::inherit(&st, 1, 4).unwrap();
    }
    assert_eq!(
        app.compaction_guidance(4)
            .unwrap()
            .matches("one selected rule")
            .count(),
        1
    );
    {
        let st = app.lock();
        st.db
            .execute("UPDATE agents SET state='replaced' WHERE id=1", [])
            .unwrap();
        st.db
            .execute("UPDATE agents SET state='closed' WHERE id=4", [])
            .unwrap();
    }
    let data = app.prompt_rules(pid).unwrap();
    assert_eq!(data["successors"]["1"], json!([4]));
    assert_eq!(data["rule_count"], 2);
    assert_eq!(data["rule_limit"], 128);
    assert_eq!(data["agent_states"]["1"], "replaced");
    assert_eq!(data["agent_states"]["4"], "closed");
    assert!(data["agent_states"].get("3").is_none());
    let bad = vec![
        serde_json::from_value(rule(
            json!({"type":"agents","ids":[2]}),
            "different project",
        ))
        .unwrap(),
    ];
    assert!(
        app.set_prompt_rules(pid, data["version"].as_str().unwrap(), bad)
            .is_err()
    );
    let preview = app
        .guidance_preview(pid, Some(4), Occasion::Compact)
        .unwrap();
    assert_eq!(preview["builtin"], guidance::COMPACT);
    assert_eq!(preview["additions"][1]["text"], "one selected rule");
    assert_eq!(app.prompt_rules(pid).unwrap()["rules"], rules);
    app.set_prompt_rules(pid, data["version"].as_str().unwrap(), vec![])
        .unwrap();
    assert_eq!(app.prompt_rules(pid).unwrap()["rule_count"], 0);
    assert!(
        !app.compaction_guidance(4)
            .unwrap()
            .contains("one selected rule")
    );
}

#[test]
fn compaction_guidance_budget_follows_one_logical_worker_and_one_current_group() {
    let app = app_with_two_projects();
    let group = |name: &str| json!({"type":"group","name":name});
    let selected = |ids: &[i64]| json!({"type":"agents","ids":ids});
    let rule = |audience: Value, size| json!({"audience":audience,"text":"x".repeat(size),"occasions":["compact"]});
    {
        let st = app.lock();
        st.db.execute_batch("INSERT INTO agents(id,project,name,task,harness,model,effort,state,launched_by,launched_at) VALUES(3,1,'B','t','codex','m','e','idle',0,0),(4,1,'A2','t','codex','m','e','idle',0,0);").unwrap();
        controls::inherit(&st, 1, 4).unwrap();
    }
    let apply = |rules: Value| {
        let version = app.prompt_rules(1).unwrap()["version"]
            .as_str()
            .unwrap()
            .to_string();
        app.set_prompt_rules(1, &version, serde_json::from_value(rules).unwrap())
    };
    let rules = json!([
        rule(group("left"), 2800),
        rule(group("right"), 2800),
        rule(selected(&[1, 4]), 2500),
        rule(selected(&[3]), 2500)
    ]);
    apply(rules.clone()).unwrap();
    app.set_group(4, "right").unwrap();
    custom(&app, 1, |s| s.prompts.compact = "y".repeat(4000));
    let compact = app.compaction_guidance(4).unwrap();
    assert!(compact.contains(&"y".repeat(4000)));
    assert!(compact.len() > 9300 && compact.len() < 10_000);
    let mut overlapping = rules;
    overlapping
        .as_array_mut()
        .unwrap()
        .push(rule(selected(&[4]), 300));
    assert!(apply(overlapping).unwrap_err().1.contains("5500"));
}

#[test]
fn launch_guidance_reaches_the_first_worker_prompt() {
    let app = waiting_client_app();
    let capture = app.home.join("captured-guidance");
    std::fs::write(
        app.home.join("bin/codex"),
        format!(
            "#!/bin/sh\n/bin/cat > '{0}.tmp' && /bin/mv '{0}.tmp' '{0}'\n",
            capture.display()
        ),
    )
    .unwrap();
    let (id, _) = app
        .launch_with_guidance(
            0,
            None,
            Some(1),
            replacement_request(),
            LaunchOptions {
                launch_guidance: Some("Unique launch-only instruction.".into()),
                ..Default::default()
            },
        )
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !capture.exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "worker did not capture its prompt"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let text = std::fs::read_to_string(capture).unwrap();
    assert!(text.contains("## Your task"));
    assert_eq!(text.matches("Unique launch-only instruction.").count(), 1);
    let rules = app.prompt_rules(1).unwrap();
    assert_eq!(rules["rules"][0]["audience"]["ids"], json!([id]));
}

#[test]
fn empty_guidance_leaves_only_acom_instructions_and_launch_additions_are_atomic() {
    let app = app_with_two_projects();
    assert_eq!(app.compaction_guidance(1).unwrap(), guidance::COMPACT);
    let st = app.lock();
    assert!(!app.briefing(&st, 1).unwrap().contains("## Guidance"));
    drop(st);
    let before = app.prompt_rules(1).unwrap();
    let result = app.launch_with_guidance(
        1,
        None,
        None,
        replacement_request(),
        LaunchOptions {
            launch_guidance: Some("not owner".into()),
            ..Default::default()
        },
    );
    assert_eq!(result.unwrap_err().0, 403);
    let result = app.launch_with_guidance(
        0,
        None,
        Some(1),
        replacement_request(),
        LaunchOptions {
            launch_guidance: Some(" ".into()),
            ..Default::default()
        },
    );
    assert_eq!(result.unwrap_err().0, 400);
    let st = app.lock();
    assert_eq!(
        st.db
            .query_row("SELECT count(*) FROM agents", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        2
    );
    guidance::at_launch(&st, 1, "initial instructions".into()).unwrap();
    assert!(
        app.briefing(&st, 1)
            .unwrap()
            .ends_with("## Guidance\n\ninitial instructions")
    );
    drop(st);
    assert_ne!(app.prompt_rules(1).unwrap(), before);
}

#[test]
fn a_full_project_leaves_room_in_another() {
    // The wake line asks no_room for the agent's own project.
    let app = app_with_two_projects();
    custom(&app, 1, |s| {
        s.limits.active = Limit {
            soft: None,
            hard: Some(1.0),
        }
    });
    custom(&app, 2, |s| {
        s.limits.active = Limit {
            soft: None,
            hard: Some(1.0),
        }
    });
    let st = app.lock();
    assert!(st.no_room(1, "claude").unwrap().is_some());
    st.db
        .execute("UPDATE agents SET state='done' WHERE id=2", [])
        .unwrap();
    assert_eq!(st.no_room(2, "claude").unwrap(), None);
}

#[test]
fn thread_membership_filters_validate_agent_identity_and_scope() {
    let app = app_with_two_projects();
    for (agent, code) in [(-1, 400), (999, 404), (2, 400)] {
        assert_eq!(
            app.threads_page(Some(1), Some(agent), None, PageQuery::default())
                .unwrap_err()
                .0,
            code
        );
    }
    assert!(
        app.threads_page(Some(1), Some(0), None, PageQuery::default())
            .is_ok()
    );
    assert!(
        app.threads_page(Some(1), Some(1), None, PageQuery::default())
            .is_ok()
    );
    assert!(
        app.threads_page(None, Some(2), None, PageQuery::default())
            .is_ok()
    );
}

#[test]
fn members_and_selectors_stay_within_the_project() {
    let st = st();
    let p1 = App::resolve(&st, 1, &["active".into()]).unwrap();
    assert_eq!(p1, [1, 2, 3]);
    assert_eq!(App::resolve(&st, 2, &["working".into()]).unwrap(), [4]);
    let err = App::resolve(&st, 1, &["2,4".into()]).unwrap_err();
    assert_eq!(err.1, "agent 4 is in another project");
    for selector in ["", "1,", ",1", "1,,2", "group:", "group: ", "-1"] {
        assert_eq!(App::resolve(&st, 1, &[selector.into()]).unwrap_err().0, 400);
    }
    assert_eq!(App::resolve(&st, 1, &["0,1".into()]).unwrap(), [0, 1]);
    assert!(App::resolve(&st, 1, &[]).unwrap().is_empty());
}

#[test]
fn the_same_lock_name_is_separate_in_each_project() {
    let mut st = st();
    hold(&st, "build", 1, None);
    st.db
        .execute(
            "INSERT INTO locks(project,name,about,created_at,holder) VALUES(2,'build','x',0,4)",
            [],
        )
        .unwrap();
    st.release_all(1, "test").unwrap();
    let holders: Vec<Option<i64>> = rows(
        &st.db,
        "SELECT holder FROM locks WHERE name='build' ORDER BY project",
        [],
    )
    .unwrap()
    .iter()
    .map(|r| r["holder"].as_i64())
    .collect();
    assert_eq!(holders, [None, Some(4)]);
}

#[test]
fn defaults_skip_permissions_close_on_done_and_allow_the_catalog() {
    let s = Settings::default();
    assert!(s.done_closes);
    let claude = &s.harnesses["claude"];
    assert_eq!(claude.flags, ["--dangerously-skip-permissions"]);
    assert_eq!(claude.model, "claude-opus-5-5");
    assert!(claude.models.contains(&"claude-mythos-5-1".to_string()));
    for harness in crate::harness::KNOWN {
        for model in crate::harness::catalog(harness) {
            assert!(s.harnesses[harness].models.contains(&model.id.to_string()));
            for effort in model.efforts {
                assert!(check_choice(harness, model.id, effort).is_ok());
            }
        }
    }
    assert!(s.check().is_ok());
    let st = st();
    assert!(
        st.limits_text(Some(1))
            .unwrap()
            .ends_with("Running `acom done` closes the agent. Messages wait until it is reopened.")
    );
}

#[test]
fn settings_reject_soft_above_hard() {
    let mut s = Settings::default();
    assert!(s.check().is_ok());
    s.limits.context = Limit {
        soft: Some(10.0),
        hard: Some(5.0),
    };
    assert!(s.check().is_err());
    let mut s = Settings::default();
    let codex = s.harnesses.get_mut("codex").unwrap();
    codex.model = "gpt-6-luna".into();
    codex.effort = "ultra".into();
    assert!(
        s.check()
            .unwrap_err()
            .1
            .contains("doesn't support effort ultra")
    );
    let mut s = Settings::default();
    s.limits.usage.insert(
        "<img src=x onerror=alert(1)>".into(),
        Limit {
            soft: None,
            hard: None,
        },
    );
    assert!(s.check().is_err());
}

#[test]
fn recent_catalog_choices_reject_wrong_providers_and_unsupported_efforts() {
    for model in [
        "claude-fable-5-2",
        "claude-mythos-5-2",
        "claude-mythos-5",
        "claude-opus-4-6",
    ] {
        assert!(check_choice("claude", model, "max").is_ok());
        assert!(check_choice("claude", model, "ultra").is_err());
        assert!(check_choice("codex", model, "medium").is_err());
    }
    for model in [
        "gpt-6.3-astra",
        "gpt-6.2-sol",
        "gpt-6.2-astra",
        "gpt-6.1-terra",
    ] {
        assert!(check_choice("codex", model, "ultra").is_ok());
        assert!(check_choice("codex", model, "none").is_err());
        assert!(check_choice("claude", model, "medium").is_err());
    }
    assert!(check_choice("codex", "gpt-6.3-astra", "persistent").is_ok());
    assert!(check_choice("codex", "gpt-6.2-astra", "persistent").is_err());
    assert!(check_choice("claude", "claude-opus-4-6", "xhigh").is_err());
    assert!(check_choice("claude", "claude-sonnet-4-6", "xhigh").is_err());
    assert!(check_choice("claude", "claude-sonnet-4-6", "max").is_ok());
}

#[test]
fn self_changes_are_independent_opt_ins_and_validate_before_writing() {
    let app = app_with_two_projects();
    app.lock()
        .db
        .execute(
            "UPDATE agents SET state='working',model='claude-opus-5-5',effort='medium' WHERE id=1",
            [],
        )
        .unwrap();
    assert!(
        app.configure_agent(1, 1, None, Some("high"), None, false)
            .is_err()
    );
    assert!(
        app.configure_agent(1, 1, Some("claude-sonnet-5-5"), None, None, false)
            .is_err()
    );
    custom(&app, 1, |s| s.allow_agent_effort_change = true);
    app.configure_agent(1, 1, None, Some("high"), None, false)
        .unwrap();
    assert!(
        app.configure_agent(1, 1, Some("claude-sonnet-5-5"), None, None, false)
            .is_err()
    );
    assert!(
        app.configure_agent(1, 2, None, Some("low"), None, false)
            .is_err()
    );
    assert!(
        app.configure_agent(1, 1, Some("gpt-6-sol"), None, None, false)
            .is_err()
    );
    custom(&app, 1, |s| {
        s.allow_agent_effort_change = true;
        s.allow_agent_model_change = true;
    });
    assert!(
        app.configure_agent(1, 1, Some("unallowed-model"), None, None, false)
            .is_err()
    );
    app.configure_agent(1, 1, Some("claude-sonnet-5-5"), Some("medium"), None, false)
        .unwrap();
    assert_eq!(app.lock().agent(1).unwrap().model, "claude-sonnet-5-5");
    assert_eq!(app.lock().agent(1).unwrap().state, "working");
    // A current-turn event is checked against its launch snapshot, not the queued model.
    app.check_model(1, "claude-opus-5-5", "claude-opus-5-5")
        .unwrap();
    assert_eq!(app.lock().agent(1).unwrap().state, "working");
    app.configure_agent(1, 0, Some("custom-model"), Some("high"), None, false)
        .unwrap();
    assert!(
        app.limits(Some(1)).unwrap()["text"]
            .as_str()
            .unwrap()
            .contains("model allowed; effort allowed")
    );
}

fn self_change_app() -> Arc<App> {
    let app = app_with_two_projects();
    app.lock()
        .db
        .execute(
            "UPDATE agents SET state='working',model='claude-opus-5-5',effort='medium' WHERE id=1",
            [],
        )
        .unwrap();
    custom(&app, 1, |s| {
        s.allow_agent_model_change = true;
        s.allow_agent_effort_change = true;
    });
    app
}

#[test]
fn continuation_is_single_slot_and_configuration_is_atomic() {
    let app = self_change_app();
    app.configure_agent(1, 1, None, Some("high"), Some("first instruction"), false)
        .unwrap();
    app.configure_agent(1, 1, None, Some("max"), Some("latest instruction"), false)
        .unwrap();
    app.configure_agent(1, 1, Some("claude-opus-5"), None, None, false)
        .unwrap();
    let before = app.agent_view(1).unwrap();
    assert_eq!(before["continuation"]["text"], "latest instruction");
    app.lock().db.execute_batch("CREATE TRIGGER reject_config_notice BEFORE INSERT ON notices BEGIN SELECT RAISE(ABORT,'failed notice'); END;").unwrap();
    assert!(
        app.configure_agent(1, 1, None, Some("low"), Some("must roll back"), false)
            .is_err()
    );
    let after = app.agent_view(1).unwrap();
    assert_eq!(after["model"], before["model"]);
    assert_eq!(after["effort"], before["effort"]);
    assert_eq!(after["continuation"], before["continuation"]);
}

#[test]
fn followup_queued_after_parent_reap_cleans_remaining_tools_only_after_commit() {
    use std::os::unix::process::CommandExt;
    for replacement in [false, true] {
        let app = self_change_app();
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .env("ACOM_ID", "1")
            .env("ACOM_URL", &app.url)
            .env("ACOM_HOME", &app.home)
            .process_group(0)
            .spawn()
            .unwrap();
        {
            let mut st = app.lock();
            st.procs.insert(
                1,
                Proc {
                    pid: child.id(),
                    stopping: false,
                    model: "claude-opus-5-5".into(),
                    effort: "medium".into(),
                    failure: None,
                    diagnostic: None,
                    completed: false,
                },
            );
            st.reaped.insert(1);
            st.db.execute_batch("CREATE TRIGGER reject_followup_notice BEFORE INSERT ON notices BEGIN SELECT RAISE(ABORT,'failed notice'); END;").unwrap();
        }
        let queue = || {
            if replacement {
                app.queue_replacement(1, replacement_request()).map(|_| ())
            } else {
                app.configure_agent(1, 1, None, Some("high"), Some("continue"), false)
            }
        };
        assert!(queue().is_err());
        assert!(child.try_wait().unwrap().is_none());
        app.lock()
            .db
            .execute_batch("DROP TRIGGER reject_followup_notice")
            .unwrap();
        queue().unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                assert!(!status.success());
                break;
            }
            if Instant::now() >= deadline {
                child.kill().unwrap();
                child.wait().unwrap();
                panic!("committed followup did not clean the reaped worker's group");
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let mut st = app.lock();
        while st.stopping_agents.contains(&1) {
            st = app.cv.wait(st).unwrap();
        }
    }
}

#[test]
fn restart_on_a_new_port_stops_only_the_previous_servers_owned_client() {
    use std::os::unix::process::CommandExt;
    let app = self_change_app();
    std::fs::write(app.home.join("server-url"), "http://127.0.0.1:45678").unwrap();
    let spawn = |url: &str| {
        std::process::Command::new("sleep")
            .arg("30")
            .env("ACOM_ID", "1")
            .env("ACOM_URL", url)
            .env("ACOM_HOME", &app.home)
            .process_group(0)
            .spawn()
            .unwrap()
    };
    let mut owned = spawn("http://127.0.0.1:45678");
    let mut unrelated = spawn("http://127.0.0.1:45679");
    app.lock()
        .db
        .execute("UPDATE agents SET pid=?1 WHERE id=1", [owned.id()])
        .unwrap();
    let home = app.home.clone();
    drop(app);
    let reopened = App::open(home, "http://127.0.0.1:45679".into()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    let stopped = loop {
        if let Some(status) = owned.try_wait().unwrap() {
            break !status.success();
        }
        if Instant::now() >= deadline {
            break false;
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    let unrelated_alive = unrelated.try_wait().unwrap().is_none();
    let _ = owned.kill();
    let _ = owned.wait();
    let _ = unrelated.kill();
    let _ = unrelated.wait();
    assert!(stopped, "restart left its old-port client running");
    assert!(
        unrelated_alive,
        "restart killed a different server's client"
    );
    assert_eq!(reopened.agent_view(1).unwrap()["state"], "paused");
}

#[test]
fn restart_stops_workers_already_paused_or_closed_without_changing_their_state() {
    use std::os::unix::process::CommandExt;
    struct OwnedGroup(std::process::Child);
    impl Drop for OwnedGroup {
        fn drop(&mut self) {
            run::kill_group(self.0.id(), libc::SIGKILL);
            let _ = self.0.wait();
        }
    }
    for state in ["paused", "closed"] {
        let app = self_change_app();
        std::fs::write(app.home.join("server-url"), "http://127.0.0.1:45678").unwrap();
        let ready = app.home.join("resists-term");
        let mut child = OwnedGroup(
            std::process::Command::new("/bin/sh")
                .arg("-c")
                .arg("trap '' TERM; : > \"$1\"; while :; do /bin/sleep 1; done")
                .arg("audit-client")
                .arg(&ready)
                .env("ACOM_ID", "1")
                .env("ACOM_URL", "http://127.0.0.1:45678")
                .env("ACOM_HOME", &app.home)
                .process_group(0)
                .spawn()
                .unwrap(),
        );
        let mut foreign = OwnedGroup(
            std::process::Command::new("sleep")
                .arg("30")
                .env("ACOM_ID", "2")
                .env("ACOM_URL", "http://127.0.0.1:45680")
                .env("ACOM_HOME", &app.home)
                .process_group(0)
                .spawn()
                .unwrap(),
        );
        let ready_deadline = Instant::now() + Duration::from_secs(3);
        while !ready.exists() && Instant::now() < ready_deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(ready.exists(), "fake worker did not become ready");
        {
            let st = app.lock();
            st.db.execute(
                    "UPDATE agents SET state=?1,pid=?2,pause_reason='user',pause_from='working',paused_at=123 WHERE id=1",
                    params![state,child.0.id()],
                ).unwrap();
            st.db
                .execute(
                    "UPDATE agents SET state=?1,pid=?2 WHERE id=2",
                    params![state, foreign.0.id()],
                )
                .unwrap();
        }
        run::kill_group(child.0.id(), libc::SIGTERM);
        assert!(child.0.try_wait().unwrap().is_none());
        let home = app.home.clone();
        drop(app);
        let reopened = App::open(home, "http://127.0.0.1:45679".into()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        let stopped = loop {
            if let Some(status) = child.0.try_wait().unwrap() {
                break !status.success();
            }
            if Instant::now() >= deadline {
                break false;
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        assert!(stopped, "restart left the {state} worker running");
        assert!(
            foreign.0.try_wait().unwrap().is_none(),
            "restart killed a different server's {state} worker"
        );
        let st = reopened.lock();
        let retained: (
            String,
            Option<u32>,
            Option<String>,
            Option<String>,
            Option<i64>,
        ) = st
            .db
            .query_row(
                "SELECT state,pid,pause_reason,pause_from,paused_at FROM agents WHERE id=1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .unwrap();
        assert_eq!(
            retained,
            (
                state.into(),
                None,
                Some("user".into()),
                Some("working".into()),
                Some(123)
            )
        );
    }
}

#[test]
fn startup_ownership_preflight_preserves_unmarked_workers_and_saved_data() {
    use std::os::unix::process::CommandExt;
    struct Worker(std::process::Child);
    impl Drop for Worker {
        fn drop(&mut self) {
            run::kill_group(self.0.id(), libc::SIGKILL);
            let _ = self.0.wait();
        }
    }
    let port = 49152 + std::process::id() % 16000;
    let url = format!("http://127.0.0.1:{port}");
    for identity in ["unmarked", "idle-unmarked", "foreign-home", "owned"] {
        let app = self_change_app();
        std::fs::write(
            app.home.join("server-url"),
            format!("http://127.0.0.1:{port}"),
        )
        .unwrap();
        let ready = app.home.join("preflight-ready");
        let mut command = std::process::Command::new("/bin/sh");
        command
            .args([
                "-c",
                "printf ready > \"$1\"; while :; do /bin/sleep 30; done",
                "preflight-worker",
            ])
            .arg(&ready)
            .env("ACOM_ID", "1")
            .env("ACOM_URL", &url)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .process_group(0);
        match identity {
            "owned" => {
                command.env("ACOM_HOME", &app.home);
            }
            "foreign-home" => {
                command.env("ACOM_HOME", app.home.join("another-server"));
            }
            _ => {
                command.env_remove("ACOM_HOME");
            }
        }
        let mut worker = Worker(command.spawn().unwrap());
        let deadline = Instant::now() + Duration::from_secs(3);
        while !ready.exists() {
            assert!(
                Instant::now() < deadline,
                "preflight fixture did not become ready"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        {
            let st = app.lock();
            st.notice(1, "pending notification").unwrap();
            hold(&st, "preflight-held", 1, Some(now() + 120));
            st.db
                .execute("UPDATE agents SET pid=?1 WHERE id=1", [worker.0.id()])
                .unwrap();
            st.db.execute_batch("INSERT INTO agent_continuations(agent_id,text) VALUES(1,'pending continuation');
                    INSERT INTO summary_cursors(agent_id,event_id) VALUES(1,0);
                    INSERT INTO global.usage_checks(provider,in_flight) VALUES('claude',1);").unwrap();
            if identity == "idle-unmarked" {
                st.db
                    .execute("UPDATE agents SET state='idle',pid=NULL WHERE id=1", [])
                    .unwrap();
            }
        }
        let home = app.home.clone();
        let saved = std::fs::read(home.join("acom.db")).unwrap();
        drop(app);
        let reopened = App::open(home.clone(), "http://127.0.0.1:1".into());
        if identity.ends_with("unmarked") {
            let error = reopened
                .err()
                .expect("unmarked live ownership must refuse startup");
            assert_eq!(error.0, 409);
            assert!(error.1.contains(&format!("PID {}", worker.0.id())));
            assert!(error.1.contains("ACOM_HOME is missing"));
            assert!(worker.0.try_wait().unwrap().is_none());
            // Entire persisted database is untouched: schema/revisions,
            // usage flags, PID/state, locks, notices and followups alike.
            assert_eq!(std::fs::read(home.join("acom.db")).unwrap(), saved);
        } else {
            let reopened = reopened.unwrap();
            assert_eq!(reopened.lock().agent(1).unwrap().state, "paused");
            if identity == "foreign-home" {
                assert!(
                    worker.0.try_wait().unwrap().is_none(),
                    "foreign home was signalled"
                );
            } else {
                let deadline = Instant::now() + Duration::from_secs(3);
                loop {
                    if let Some(status) = worker.0.try_wait().unwrap() {
                        assert!(!status.success());
                        break;
                    }
                    assert!(Instant::now() < deadline, "owned worker survived cleanup");
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
        }
    }
}

#[test]
fn restart_cleans_owned_descendant_after_its_worker_leader_was_reaped() {
    use std::os::unix::process::CommandExt;
    struct OwnedGroup(std::process::Child);
    impl Drop for OwnedGroup {
        fn drop(&mut self) {
            run::kill_group(self.0.id(), libc::SIGKILL);
            let _ = self.0.wait();
        }
    }
    for url in ["http://127.0.0.1:45678", "http://127.0.0.1:45680"] {
        let owned = url.ends_with(":45678");
        let app = self_change_app();
        std::fs::write(app.home.join("server-url"), "http://127.0.0.1:45678").unwrap();
        let child_pid = app.home.join("descendant-pid");
        let mut worker = OwnedGroup(
                std::process::Command::new("/bin/sh")
                    .args([
                        "-c",
                        "/bin/sh -c 'printf \"%s\" \"$$\" > \"$1\"; while :; do /bin/sleep 30; done' audit-descendant \"$1\" &",
                        "audit-worker",
                    ])
                    .arg(&child_pid)
                    .env("ACOM_ID", "1")
                    .env("ACOM_URL", url)
                    .env("ACOM_HOME", &app.home)
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .process_group(0)
                    .spawn()
                    .unwrap(),
            );
        let group = worker.0.id();
        assert!(worker.0.wait().unwrap().success());
        // The surviving shell writes readiness after exec and stays alive.
        // A parent's child PID can otherwise precede an exec/environment gap.
        let deadline = Instant::now() + Duration::from_secs(3);
        let descendant: u32 = loop {
            if let Some(pid) = std::fs::read_to_string(&child_pid)
                .ok()
                .and_then(|text| text.parse().ok())
            {
                break pid;
            }
            assert!(Instant::now() < deadline, "descendant did not become ready");
            std::thread::sleep(Duration::from_millis(5));
        };
        assert!(!run::is_our_agent(group, 1, url));
        assert!(run::is_our_agent(descendant, 1, url));
        // Matching environment in a different group must not authorize
        // killing the foreign descendant's persisted process group.
        let mut matching_elsewhere = if owned {
            None
        } else {
            Some(OwnedGroup(
                std::process::Command::new("/bin/sleep")
                    .arg("30")
                    .env("ACOM_ID", "1")
                    .env("ACOM_URL", "http://127.0.0.1:45678")
                    .env("ACOM_HOME", app.home.join("another-server"))
                    .process_group(0)
                    .spawn()
                    .unwrap(),
            ))
        };
        if let Some(child) = matching_elsewhere.as_ref() {
            let deadline = Instant::now() + Duration::from_secs(3);
            while !run::is_our_agent(child.0.id(), 1, "http://127.0.0.1:45678")
                && Instant::now() < deadline
            {
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(run::is_our_agent(child.0.id(), 1, "http://127.0.0.1:45678"));
            assert_ne!(child.0.id(), group);
        }
        assert_eq!(
            run::is_our_agent_group(group, 1, "http://127.0.0.1:45678"),
            owned
        );
        app.lock()
            .db
            .execute("UPDATE agents SET pid=?1 WHERE id=1", [group])
            .unwrap();
        let home = app.home.clone();
        drop(app);
        let reopened = App::open(home, "http://127.0.0.1:45679".into()).unwrap();
        assert_eq!(reopened.agent_view(1).unwrap()["state"], "paused");
        let running = || {
            std::fs::read_to_string(format!("/proc/{descendant}/stat"))
                .ok()
                .and_then(|s| s.rsplit_once(") ").map(|(_, rest)| !rest.starts_with('Z')))
                .unwrap_or(false)
        };
        let deadline = Instant::now() + Duration::from_secs(3);
        while owned && running() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            running(),
            !owned,
            "restart handled descendant {descendant} of reaped leader {group} incorrectly"
        );
        if let Some(child) = matching_elsewhere.as_mut() {
            assert!(
                child.0.try_wait().unwrap().is_none(),
                "restart killed matching environment in a different process group"
            );
        }
    }
}

#[test]
fn continuation_requires_permission_valid_instruction_and_unfinished_turn() {
    let app = self_change_app();
    for instruction in ["", "   "] {
        assert!(
            app.configure_agent(1, 1, None, Some("high"), Some(instruction), false)
                .is_err()
        );
    }
    assert!(
        app.configure_agent(1, 1, None, Some("high"), Some(&"x".repeat(16001)), false)
            .is_err()
    );
    custom(&app, 1, |s| {
        s.allow_agent_model_change = false;
        s.allow_agent_effort_change = false;
    });
    assert!(
        app.configure_agent(1, 1, None, Some("medium"), Some("continue"), false)
            .is_err()
    );
    custom(&app, 1, |s| s.allow_agent_effort_change = true);
    app.configure_agent(1, 1, None, Some("high"), Some("continue"), false)
        .unwrap();
    app.mark_done(1).unwrap();
    assert!(app.agent_view(1).unwrap()["continuation"].is_null());
    assert!(
        app.configure_agent(1, 1, None, Some("high"), Some("continue"), false)
            .is_err()
    );
    app.lock()
        .db
        .execute("UPDATE agents SET state='idle',done_req=0 WHERE id=1", [])
        .unwrap();
    assert!(
        app.configure_agent(1, 0, None, Some("high"), Some("continue"), false)
            .is_err()
    );
}

#[test]
fn blocked_continuation_persists_but_restart_during_work_cancels() {
    let app = self_change_app();
    app.configure_agent(1, 1, None, Some("high"), Some("continue"), false)
        .unwrap();
    custom(&app, 1, |s| {
        s.harnesses.get_mut("claude").unwrap().enabled = false
    });
    app.turn_ended(1, 0, true, None).unwrap();
    let view = app.agent_view(1).unwrap();
    assert_eq!(view["state"], "idle");
    assert!(
        view["continuation"]["blocked"]
            .as_str()
            .unwrap()
            .contains("no longer allowed")
    );
    let home = app.home.clone();
    drop(app);
    let app = App::open(home, "http://127.0.0.1:0".into()).unwrap();
    app.tick().unwrap();
    assert_eq!(
        app.agent_view(1).unwrap()["continuation"]["text"],
        "continue"
    );
    app.lock()
        .db
        .execute("UPDATE agents SET state='working' WHERE id=1", [])
        .unwrap();
    let home = app.home.clone();
    drop(app);
    let app = App::open(home, "http://127.0.0.1:0".into()).unwrap();
    assert_eq!(app.agent_view(1).unwrap()["state"], "paused");
    assert!(app.agent_view(1).unwrap()["continuation"].is_null());
}

fn assert_start_issue(app: &App, agent: i64, phase: &str, occurrences: i64) {
    let page = app
        .issues
        .list(Default::default(), "open", Default::default())
        .unwrap();
    let issue = page["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["code"] == "agent.start" && item["agent"] == agent)
        .unwrap_or_else(|| panic!("no startup issue for {agent} in {page}"));
    assert_eq!(issue["details"]["phase"], phase);
    assert_eq!(issue["occurrences"], occurrences);
    assert!(!issue.to_string().contains("can't start"));
}

#[test]
fn failed_continuation_start_cancels_instead_of_spinning() {
    let app = self_change_app();
    app.lock()
        .db
        .execute(
            "UPDATE agents SET session_started=1,session_id='test-session' WHERE id=1",
            [],
        )
        .unwrap();
    app.configure_agent(1, 1, None, Some("high"), Some("continue"), false)
        .unwrap();
    app.turn_ended(1, 0, true, None).unwrap();
    let view = app.agent_view(1).unwrap();
    assert_eq!(view["state"], "idle");
    assert!(view["continuation"].is_null());
    assert!(view["problem"].as_str().unwrap().contains("can't start"));
    app.tick().unwrap();
    assert!(app.lock().procs.is_empty());
    assert_start_issue(&app, 1, "continuation", 1);
}

#[test]
fn continuation_never_silently_loses_a_missing_native_session() {
    let app = self_change_app();
    app.configure_agent(1, 1, None, Some("high"), Some("continue"), false)
        .unwrap();
    app.turn_ended(1, 0, true, None).unwrap();
    let view = app.agent_view(1).unwrap();
    assert_eq!(view["state"], "idle");
    assert!(view["continuation"].is_null());
    assert!(
        view["problem"]
            .as_str()
            .unwrap()
            .contains("did not record a native session")
    );
    assert!(app.lock().procs.is_empty());
}

#[test]
fn between_turn_usage_pause_preserves_pending_continuation_until_explicit_close() {
    let app = self_change_app();
    app.configure_agent(1, 1, None, Some("high"), Some("continue"), false)
        .unwrap();
    custom(&app, 1, |s| {
        s.harnesses.get_mut("claude").unwrap().enabled = false
    });
    app.turn_ended(1, 0, true, None).unwrap();
    set_usage(&app, 100.0);
    app.tick().unwrap();
    let view = app.agent_view(1).unwrap();
    assert_eq!(view["state"], "paused");
    assert_eq!(view["continuation"]["text"], "continue");
    drop(app.wait_stopped(app.lock(), &[1]));
    app.close(1, "user").unwrap();
    assert!(app.agent_view(1).unwrap()["continuation"].is_null());
}

#[test]
fn failed_followup_cleanup_rolls_back_request_state_and_history_together() {
    let app = self_change_app();
    app.configure_agent(1, 1, None, Some("high"), Some("continue"), false)
        .unwrap();
    let mut st = app.lock();
    st.set_state(1, "idle").unwrap();
    st.db
        .execute(
            "UPDATE agent_continuations SET attempted=1 WHERE agent_id=1",
            [],
        )
        .unwrap();
    let before = rows(&st.db, "SELECT * FROM events ORDER BY id", []).unwrap();
    st.db.execute_batch("CREATE TRIGGER reject_failure_notice BEFORE INSERT ON notices BEGIN SELECT RAISE(ABORT,'failed notice'); END;").unwrap();
    assert!(
        app.failed_continuation(&mut st, 1, "missing client", None)
            .is_err()
    );
    assert_eq!(st.agent(1).unwrap().state, "idle");
    assert_eq!(
        rows(
            &st.db,
            "SELECT * FROM agent_continuations WHERE agent_id=1",
            []
        )
        .unwrap()
        .len(),
        1
    );
    assert!(st.agent(1).unwrap().problem.is_none());
    assert_eq!(
        rows(&st.db, "SELECT * FROM events ORDER BY id", []).unwrap(),
        before
    );
    assert_eq!(
        st.db
            .query_row(
                "SELECT attempted FROM agent_continuations WHERE agent_id=1",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        1
    );
    drop(st);
    let home = app.home.clone();
    drop(app);
    let app = App::open(home, "http://127.0.0.1:0".into()).unwrap();
    // No client is needed for this retry: only cancellation persistence runs.
    assert!(app.tick().unwrap_err().1.contains("failed notice"));
    assert_eq!(app.issues.counts(Default::default()).unwrap()["all"], 0);
    let mut st = app.lock();
    assert_eq!(
        rows(&st.db, "SELECT * FROM events ORDER BY id", []).unwrap(),
        before
    );
    st.db
        .execute_batch("DROP TRIGGER reject_failure_notice")
        .unwrap();
    app.failed_continuation(&mut st, 1, "missing client", None)
        .unwrap();
    assert!(
        rows(
            &st.db,
            "SELECT * FROM agent_continuations WHERE agent_id=1",
            []
        )
        .unwrap()
        .is_empty()
    );
    assert_eq!(st.agent(1).unwrap().state, "idle");
}

#[test]
fn crash_guard_uses_actual_running_model_and_retained_own_history() {
    let app = self_change_app();
    {
        let mut st = app.lock();
        st.db
            .execute(
                "UPDATE agents SET model='claude-opus-5',effort='low' WHERE id=1",
                [],
            )
            .unwrap();
        st.procs.insert(
            1,
            Proc {
                pid: 0,
                stopping: false,
                model: "claude-opus-5-5".into(),
                effort: "high".into(),
                failure: Some("network failure".into()),
                diagnostic: None,
                completed: false,
            },
        );
    }
    app.turn_ended(1, 0, true, None).unwrap();
    app.lock()
        .db
        .execute(
            "UPDATE agents SET state='working',model='claude-opus-5',effort='medium' WHERE id=1",
            [],
        )
        .unwrap();
    app.lock()
        .db
        .execute("DELETE FROM agent_retries", [])
        .unwrap();
    let before = rows(&app.lock().db, "SELECT * FROM events ORDER BY id", []).unwrap();
    let error = app
        .configure_agent(1, 1, Some("claude-opus-5-5"), None, Some("continue"), false)
        .unwrap_err();
    assert_eq!(error.0, 409);
    assert!(
        error
            .1
            .starts_with("Previous crashes for claude/claude-opus-5-5")
    );
    assert!(error.1.contains("network failure"));
    assert_eq!(
        rows(&app.lock().db, "SELECT * FROM events ORDER BY id", []).unwrap(),
        before
    );
    assert!(
        app.check_previous_crashes(&app.lock(), 2, "claude", "claude-opus-5-5")
            .is_ok()
    );
    assert!(
        app.check_previous_crashes(&app.lock(), 1, "codex", "claude-opus-5-5")
            .is_ok()
    );
    assert!(
        app.check_previous_crashes(&app.lock(), 1, "claude", "claude-opus-5")
            .is_ok()
    );
    app.configure_agent(1, 1, Some("claude-opus-5-5"), None, Some("continue"), true)
        .unwrap();
    // Staying on the actual running model is not selecting a different model.
    app.configure_agent(1, 1, None, Some("max"), None, false)
        .unwrap();
}

#[test]
fn unrelated_agents_and_new_helpers_do_not_inherit_crash_warnings() {
    let app = self_change_app();
    {
        let st = app.lock();
        st.db
            .execute(
                "UPDATE agents SET project=1,state='working',model='claude-opus-5',effort='medium'",
                [],
            )
            .unwrap();
        st.event(
            1,
            Some(1),
            None,
            "agent.failed",
            "acom",
            json!({"harness":"claude","model":"claude-opus-5-5","reason":"agent one's crash"}),
        )
        .unwrap();
    }
    app.configure_agent(2, 2, Some("claude-opus-5-5"), None, None, false)
        .unwrap();
    let error = app
        .configure_agent(1, 1, Some("claude-opus-5-5"), None, None, false)
        .unwrap_err();
    assert!(error.1.contains("agent one's crash"));
    let mut st = app.lock();
    for done in [false, true] {
        let mut req = replacement_request();
        req.harness = Some("claude".into());
        req.model = Some("claude-opus-5-5".into());
        req.done = done;
        st.db.execute_batch("SAVEPOINT independent_launch").unwrap();
        let result = app.prepare_launch(&mut st, 1, None, None, req, LaunchMode::Now);
        st.db
            .execute_batch("ROLLBACK TO independent_launch; RELEASE independent_launch")
            .unwrap();
        assert!(
            result.is_ok(),
            "new independent launch must not inherit caller crashes: {result:?}"
        );
    }
}

#[test]
fn crash_history_follows_only_committed_replacement_ancestors_and_survives_restart() {
    let app = self_change_app();
    {
        let st = app.lock();
        st.db.execute_batch("UPDATE agents SET project=1 WHERE id=2;
                INSERT INTO agents(id,project,name,task,harness,model,effort,state,launched_by,launched_at) VALUES
                (3,1,'successor','t','codex','gpt-6-sol','medium','working',1,0),
                (4,1,'next successor','t','claude','claude-opus-5','medium','working',3,0),
                (5,1,'independent helper','t','claude','claude-opus-5','medium','working',1,0);").unwrap();
        st.event(
            1,
            Some(1),
            None,
            "agent.failed",
            "acom",
            json!({"harness":"claude","model":"claude-opus-5-5","reason":"own ancestor crash"}),
        )
        .unwrap();
        st.event(
            1,
            Some(2),
            None,
            "agent.failed",
            "acom",
            json!({"harness":"claude","model":"claude-opus-5-5","reason":"unrelated crash"}),
        )
        .unwrap();
        st.event(
            1,
            Some(3),
            None,
            "agent.replacement",
            "acom",
            json!({"predecessor":1}),
        )
        .unwrap();
        st.event(
            1,
            Some(4),
            None,
            "agent.replacement",
            "acom",
            json!({"predecessor":3}),
        )
        .unwrap();
        st.event(
            1,
            Some(4),
            None,
            "agent.failed",
            "acom",
            json!({"harness":"codex","model":"gpt-6-sol","reason":"descendant crash"}),
        )
        .unwrap();
        // Created/queued metadata is not evidence of a completed replacement.
        st.event(
            1,
            Some(5),
            None,
            "agent.created",
            "agent 1",
            json!({"predecessor":1}),
        )
        .unwrap();
        st.event(
            1,
            Some(5),
            None,
            "agent.replacement-queued",
            "agent 5",
            json!({"predecessor":1}),
        )
        .unwrap();
        assert!(
            app.check_previous_crashes(&st, 5, "claude", "claude-opus-5-5")
                .is_ok()
        );
        assert!(
            app.check_previous_crashes(&st, 1, "codex", "gpt-6-sol")
                .is_ok()
        );
    }
    let mut req = replacement_request();
    req.harness = Some("claude".into());
    req.model = Some("claude-opus-5-5".into());
    let before = rows(&app.lock().db, "SELECT * FROM events ORDER BY id", []).unwrap();
    let error = app.queue_replacement(3, req.clone()).unwrap_err();
    assert_eq!(error.0, 409);
    assert!(error.1.contains("own ancestor crash"));
    assert!(!error.1.contains("unrelated crash"));
    assert_eq!(
        rows(&app.lock().db, "SELECT * FROM events ORDER BY id", []).unwrap(),
        before
    );
    assert_eq!(
        app.lock()
            .db
            .query_row("SELECT count(*) FROM agents", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        5
    );
    assert!(!app.lock().agent(3).unwrap().done_req);
    req.ack_crashes = true;
    app.queue_replacement(3, req).unwrap();
    let error = app
        .configure_agent(4, 4, Some("claude-opus-5-5"), None, None, false)
        .unwrap_err();
    assert!(error.1.contains("own ancestor crash"));
    assert!(!error.1.contains("unrelated crash"));
    let home = app.home.clone();
    drop(app);
    let app = App::open(home, "http://127.0.0.1:0".into()).unwrap();
    let error = app
        .check_previous_crashes(&app.lock(), 4, "claude", "claude-opus-5-5")
        .unwrap_err();
    assert!(error.1.contains("own ancestor crash"));
    assert!(!error.1.contains("unrelated crash"));
}

fn replacement_request() -> LaunchReq {
    LaunchReq {
        task: "remaining work".into(),
        harness: Some("codex".into()),
        model: Some("gpt-6-sol".into()),
        effort: Some("high".into()),
        name: None,
        group: None,
        force: false,
        done: false,
        ack_crashes: false,
    }
}

#[test]
fn replacement_is_staged_without_identity_or_slot_release_and_can_be_cancelled() {
    let app = self_change_app();
    app.configure_agent(1, 1, None, Some("high"), Some("continue"), false)
        .unwrap();
    app.queue_replacement(1, replacement_request()).unwrap();
    let view = app.agent_view(1).unwrap();
    assert_eq!(view["state"], "working");
    assert_eq!(view["done_req"], 0);
    assert!(view["continuation"].is_null());
    assert_eq!(view["replacement_request"]["model"], "gpt-6-sol");
    assert_eq!(app.agents(None, None).unwrap().len(), 2);
    assert!(app.queue_replacement(1, replacement_request()).is_err());
    assert!(
        app.configure_agent(1, 1, None, Some("max"), None, false)
            .is_err()
    );
    app.mark_done(1).unwrap();
    assert!(app.agent_view(1).unwrap()["replacement_request"].is_null());
}

#[test]
fn failed_replacement_start_is_owned_by_durable_successor() {
    let app = self_change_app();
    app.queue_replacement(1, replacement_request()).unwrap();
    app.turn_ended(1, 0, true, None).unwrap();
    let view = app.agent_view(1).unwrap();
    assert_eq!(view["state"], "replaced");
    let new = view["replacement"].as_i64().unwrap();
    assert!(view["replacement_request"].is_null());
    assert!(view["retry"].is_null());
    let successor = app.agent_view(new).unwrap();
    assert_eq!(successor["state"], "crashed");
    assert_eq!(view["launch_count"], 1);
    assert_eq!(successor["predecessor"], 1);
    assert_eq!(successor["retry"]["source"], "gpt-6-sol");
    assert_eq!(successor["retry"]["effort"], "high");
    assert_eq!(successor["retry"]["handled"], 0);
    assert!(successor["replacement_start"].is_null());
    assert!(
        successor["problem"]
            .as_str()
            .unwrap()
            .contains("can't start")
    );
    assert_eq!(app.agents(None, None).unwrap().len(), 3);
    assert_eq!(
        rows(
            &app.lock().db,
            "SELECT * FROM events WHERE kind='agent.replaced'",
            []
        )
        .unwrap()
        .len(),
        1
    );
    assert!(app.resume(1, "user").is_err());
    assert!(app.reopen(1, "user").is_err());
    app.tick().unwrap();
    assert_eq!(app.agent_view(new).unwrap()["state"], "crashed");
}

#[test]
fn explicit_and_crash_replacements_inherit_current_ownership_not_old_creation() {
    for crash in [false, true] {
        let app = self_change_app();
        app.lock()
            .db
            .execute("UPDATE agents SET project=1 WHERE id=2", [])
            .unwrap();
        let (owned, _) = app.new_thread(1, None, "owned", &[], false, &[]).unwrap();
        let (assigned, _) = app
            .new_thread(0, Some(1), "assigned", &[], true, &[])
            .unwrap();
        let (transferred, _) = app
            .new_thread(1, None, "transferred away", &[], false, &[])
            .unwrap();
        app.transfer_thread_owner(assigned, 1, 0).unwrap();
        app.transfer_thread_owner(transferred, 2, 1).unwrap();
        app.remove_members(owned, &["1".into()], 1).unwrap();
        if crash {
            custom(&app, 1, |s| {
                s.crash_retries.insert(
                    "claude-opus-5-5".into(),
                    RetryRule {
                        harness: "codex".into(),
                        model: "gpt-6-sol".into(),
                        same_model_retries: 0,
                    },
                );
            });
            record_test_crash(&app, 1);
            app.tick().unwrap();
        } else {
            app.queue_replacement(1, replacement_request()).unwrap();
            app.turn_ended(1, 0, true, None).unwrap();
        }
        let successor = app.agent_view(1).unwrap()["replacement"].as_i64().unwrap();
        assert_eq!(app.agent_view(1).unwrap()["state"], "replaced");
        assert_eq!(app.agent_view(successor).unwrap()["state"], "crashed");
        for tid in [owned, assigned] {
            let view = app.thread_metadata(tid, None).unwrap();
            assert_eq!(view["owner"], successor);
            assert!(
                !view["members"]
                    .as_array()
                    .unwrap()
                    .contains(&json!(successor))
            );
            assert_eq!(app.transfer_thread_owner(tid, 2, 1).unwrap_err().0, 403);
        }
        assert_eq!(app.thread_metadata(transferred, None).unwrap()["owner"], 2);
        let home = app.home.clone();
        drop(app);
        let app = App::open(home, "http://127.0.0.1:0".into()).unwrap();
        assert_eq!(
            app.thread_metadata(owned, None).unwrap()["owner"],
            successor
        );
    }
}

fn waiting_replacement_app() -> (Arc<App>, i64) {
    let app = self_change_app();
    app.queue_replacement(1, replacement_request()).unwrap();
    custom(&app, 1, |s| {
        s.harnesses.get_mut("codex").unwrap().enabled = false
    });
    app.turn_ended(1, 0, true, None).unwrap();
    let new = app.agent_view(1).unwrap()["replacement"].as_i64().unwrap();
    (app, new)
}

#[test]
fn replacement_waiting_owns_work_without_active_slot_or_false_live_joins() {
    let app = self_change_app();
    let (tid, _) = app
        .new_thread(
            0,
            Some(1),
            "active audience",
            &[],
            false,
            &["active".into()],
        )
        .unwrap();
    app.queue_replacement(1, replacement_request()).unwrap();
    custom(&app, 1, |s| {
        s.harnesses.get_mut("codex").unwrap().enabled = false
    });
    app.turn_ended(1, 0, true, None).unwrap();
    let new = app.agent_view(1).unwrap()["replacement"].as_i64().unwrap();
    let view = app.agent_view(new).unwrap();
    assert_eq!(view["state"], "done");
    assert_eq!(view["replacement_start"]["predecessor"], 1);
    assert!(
        view["replacement_start"]["blocked"]
            .as_str()
            .unwrap()
            .contains("disabled")
    );
    let st = app.lock();
    assert_eq!(st.active_counts(Some(1)).unwrap().0, 0);
    assert!(
        rows(
            &st.db,
            "SELECT * FROM member_intervals WHERE thread_id=?1 AND agent_id=?2",
            params![tid, new]
        )
        .unwrap()
        .is_empty()
    );
    assert!(st.procs.is_empty());
}

#[test]
fn waiting_successor_survives_restart_and_user_pause_close_without_waking_source() {
    let (app, new) = waiting_replacement_app();
    app.pause(new, "user").unwrap();
    app.tick().unwrap();
    assert_eq!(app.agent_view(new).unwrap()["state"], "paused");
    assert_eq!(
        app.agent_view(new).unwrap()["replacement_start"]["predecessor"],
        1
    );
    app.resume(new, "user").unwrap();
    assert_eq!(app.agent_view(new).unwrap()["state"], "done");
    app.close(new, "user").unwrap();
    let home = app.home.clone();
    drop(app);
    let app = App::open(home, "http://127.0.0.1:0".into()).unwrap();
    app.tick().unwrap();
    assert_eq!(app.agent_view(new).unwrap()["state"], "closed");
    app.reopen(new, "user").unwrap();
    assert_eq!(app.agent_view(new).unwrap()["state"], "done");
    assert_eq!(app.agent_view(1).unwrap()["state"], "replaced");
    assert_eq!(app.agents(None, None).unwrap().len(), 3);
    assert!(app.lock().procs.is_empty());
}

#[test]
fn ownership_commit_failure_retains_request_and_retries_without_orphans() {
    let app = self_change_app();
    let (tid, _) = app
        .new_thread(1, None, "ownership rollback", &[], false, &[])
        .unwrap();
    app.queue_replacement(1, replacement_request()).unwrap();
    app.lock().db.execute_batch("CREATE TRIGGER reject_ownership BEFORE INSERT ON events WHEN NEW.kind='agent.replaced' BEGIN SELECT RAISE(ABORT,'ownership failed'); END;").unwrap();
    app.turn_ended(1, 0, true, None).unwrap();
    let view = app.agent_view(1).unwrap();
    assert_eq!(view["state"], "done");
    assert!(view["replacement"].is_null());
    assert_eq!(
        view["replacement_request"]["blocked"],
        "database: ownership failed"
    );
    assert_eq!(app.agents(None, None).unwrap().len(), 2);
    assert_eq!(app.thread_metadata(tid, None).unwrap()["owner"], 1);
    assert!(
        app.thread_metadata(tid, None).unwrap()["events"]
            .as_array()
            .unwrap()
            .iter()
            .all(|e| e["kind"] != "thread.owner-changed")
    );
    app.tick().unwrap();
    assert_eq!(app.agents(None, None).unwrap().len(), 2);
    app.lock()
        .db
        .execute_batch("DROP TRIGGER reject_ownership")
        .unwrap();
    app.tick().unwrap();
    assert_eq!(app.agent_view(1).unwrap()["state"], "replaced");
    assert_eq!(app.agents(None, None).unwrap().len(), 3);
    assert_eq!(
        app.thread_metadata(tid, None).unwrap()["owner"],
        app.agent_view(1).unwrap()["replacement"]
    );
}

#[test]
fn startup_failure_persistence_is_atomic_and_restart_never_duplicates_first_attempt() {
    let app = self_change_app();
    app.queue_replacement(1, replacement_request()).unwrap();
    app.lock().db.execute_batch("CREATE TRIGGER reject_start_failure BEFORE DELETE ON agent_starts BEGIN SELECT RAISE(ABORT,'failure persistence'); END;").unwrap();
    app.turn_ended(1, 0, true, None).unwrap();
    let new = app.agent_view(1).unwrap()["replacement"].as_i64().unwrap();
    let view = app.agent_view(new).unwrap();
    assert_eq!(view["state"], "done");
    assert_eq!(view["replacement_start"]["attempted"], 1);
    assert!(view["retry"].is_null());
    let home = app.home.clone();
    drop(app);
    let app = App::open(home, "http://127.0.0.1:0".into()).unwrap();
    assert!(app.tick().is_err());
    assert!(app.lock().procs.is_empty());
    app.lock()
        .db
        .execute_batch("DROP TRIGGER reject_start_failure")
        .unwrap();
    app.tick().unwrap();
    assert_eq!(app.agent_view(new).unwrap()["state"], "crashed");
    assert_eq!(app.agent_view(1).unwrap()["state"], "replaced");
    app.tick().unwrap();
    assert_eq!(
        rows(
            &app.lock().db,
            "SELECT * FROM events WHERE agent=?1 AND kind='agent.failed'",
            [new]
        )
        .unwrap()
        .len(),
        1
    );
}

#[test]
fn disarmed_handoff_becomes_successor_failure_without_implicit_start() {
    let app = self_change_app();
    app.queue_replacement(1, replacement_request()).unwrap();
    {
        let st = app.lock();
        st.set_state(1, "done").unwrap();
        st.db.execute("UPDATE agent_handoffs SET attempted=1,blocked='interrupted startup' WHERE agent_id=1",[]).unwrap();
    }
    app.tick().unwrap();
    let new = app.agent_view(1).unwrap()["replacement"].as_i64().unwrap();
    let view = app.agent_view(new).unwrap();
    assert_eq!(view["state"], "crashed");
    assert_eq!(view["turns"], 0);
    assert_eq!(view["problem"], "interrupted startup");
    assert_eq!(app.agent_view(1).unwrap()["state"], "replaced");
    assert!(app.lock().procs.is_empty());
}

#[test]
fn successor_startup_failure_uses_its_bounded_retry_chain() {
    let app = self_change_app();
    custom(&app, 1, |s| {
        s.allow_agent_model_change = true;
        s.crash_retries.insert(
            "gpt-6-sol".into(),
            RetryRule {
                harness: "claude".into(),
                model: "claude-opus-5".into(),
                same_model_retries: 1,
            },
        );
    });
    app.queue_replacement(1, replacement_request()).unwrap();
    app.turn_ended(1, 0, true, None).unwrap();
    let new = app.agent_view(1).unwrap()["replacement"].as_i64().unwrap();
    assert_start_issue(&app, new, "replacement", 1);
    app.lock()
        .db
        .execute(
            "UPDATE agent_retries SET eligible_at=0 WHERE agent_id=?1",
            [new],
        )
        .unwrap();
    app.tick().unwrap();
    assert_eq!(
        app.agent_view(new).unwrap()["retry"]["same_model_attempts"],
        1
    );
    assert_eq!(app.agent_view(new).unwrap()["state"], "crashed");
    assert_start_issue(&app, new, "recovery", 2);
    app.lock()
        .db
        .execute(
            "UPDATE agent_retries SET eligible_at=0 WHERE agent_id=?1",
            [new],
        )
        .unwrap();
    app.tick().unwrap();
    let later = app.agent_view(new).unwrap()["replacement"]
        .as_i64()
        .unwrap();
    assert_eq!(app.agent_view(new).unwrap()["state"], "replaced");
    assert_eq!(app.agent_view(later).unwrap()["state"], "crashed");
    assert_eq!(
        app.agent_view(later).unwrap()["retry"]["source"],
        "claude-opus-5"
    );
    assert_eq!(app.agent_view(1).unwrap()["replacement"], new);
    assert_eq!(app.agents(None, None).unwrap().len(), 4);
    assert!(app.lock().procs.is_empty());
}

#[test]
fn initial_startup_failure_uses_its_bounded_retry_chain() {
    let mut app = app_with_two_projects();
    let bin = app.home.join("missing-clients");
    std::fs::create_dir(&bin).unwrap();
    Arc::get_mut(&mut app).unwrap().exe = bin.join("acom");
    app.lock()
        .db
        .execute(
            "UPDATE projects SET path=?1 WHERE id=1",
            [app.home.to_string_lossy()],
        )
        .unwrap();
    custom(&app, 1, |s| {
        s.crash_retries.insert(
            "gpt-6-sol".into(),
            RetryRule {
                harness: "codex".into(),
                model: "gpt-6-luna".into(),
                same_model_retries: 1,
            },
        );
    });
    let error = app
        .launch(
            0,
            None,
            Some(1),
            LaunchReq {
                task: "Missing fake clients must never reach a provider".into(),
                harness: Some("codex".into()),
                model: Some("gpt-6-sol".into()),
                effort: Some("high".into()),
                name: None,
                group: None,
                force: false,
                done: false,
                ack_crashes: false,
            },
        )
        .unwrap_err();
    assert!(error.1.contains("can't start codex"));
    let first = app.agent_view(3).unwrap();
    assert_eq!(first["state"], "crashed");
    assert_eq!(first["turns"], 0);
    assert_eq!(first["retry"]["source"], "gpt-6-sol");
    assert_eq!(first["retry"]["effort"], "high");
    assert_eq!(first["retry"]["same_model_attempts"], 0);
    assert_eq!(first["retry"]["handled"], 0);
    assert!(first["retry"]["eligible_at"].as_i64().unwrap() > now());
    for (model, attempts) in [("gpt-6-sol", 1), ("gpt-6-luna", 0)] {
        app.lock()
            .db
            .execute(
                "UPDATE agent_retries SET eligible_at=0 WHERE agent_id=3",
                [],
            )
            .unwrap();
        app.tick().unwrap();
        let retry = app.agent_view(3).unwrap();
        assert_eq!(retry["state"], "crashed");
        assert_eq!(retry["model"], model);
        assert_eq!(retry["effort"], "high");
        assert_eq!(retry["retry"]["source"], model);
        assert_eq!(retry["retry"]["same_model_attempts"], attempts);
        assert_eq!(retry["turns"], 0);
    }
    app.tick().unwrap();
    let st = app.lock();
    assert!(st.procs.is_empty());
    assert!(
        !st.db
            .query_row("SELECT session_started FROM agents WHERE id=3", [], |r| {
                r.get::<_, bool>(0)
            })
            .unwrap()
    );
    assert_eq!(
        rows(
            &st.db,
            "SELECT * FROM events WHERE agent=3 AND kind='agent.failed'",
            []
        )
        .unwrap()
        .len(),
        3
    );
}

#[test]
fn failed_retry_failure_save_stops_visibly_without_repeating_the_invocation() {
    let app = self_change_app();
    custom(&app, 1, |s| {
        s.crash_retries.insert(
            "claude-opus-5-5".into(),
            RetryRule {
                harness: "claude".into(),
                model: "claude-opus-5".into(),
                same_model_retries: 1,
            },
        );
    });
    record_test_crash(&app, 1);
    app.lock().db.execute_batch("CREATE TRIGGER reject_failure_event BEFORE INSERT ON events WHEN NEW.kind='agent.failed' BEGIN SELECT RAISE(ABORT,'failure write rejected'); END;").unwrap();
    app.tick().unwrap();
    let view = app.agent_view(1).unwrap();
    assert_eq!(view["state"], "crashed");
    assert_eq!(view["retry"]["handled"], 1);
    assert_eq!(view["retry"]["same_model_attempts"], 1);
    assert!(
        view["retry"]["blocked"]
            .as_str()
            .unwrap()
            .contains("Could not record crash recovery")
    );
    assert_eq!(view["problem"], view["retry"]["blocked"]);
    app.lock()
        .db
        .execute_batch("DROP TRIGGER reject_failure_event")
        .unwrap();
    app.tick().unwrap();
    assert_eq!(app.agent_view(1).unwrap()["retry"], view["retry"]);
    assert!(app.lock().procs.is_empty());
}

#[test]
fn replacement_queue_and_wait_reason_invalidate_matching_overview_and_agent_pages() {
    let app = self_change_app();
    let before = app
        .agents_page(Some(1), None, PageQuery::default())
        .unwrap();
    app.queue_replacement(1, replacement_request()).unwrap();
    let queued = app
        .agents_page(Some(1), None, PageQuery::default())
        .unwrap();
    assert_ne!(before["revision"], queued["revision"]);
    assert_eq!(
        queued["revision"],
        app.overview(Some(1), None).unwrap()["revisions"]["agents"]
    );
    assert_eq!(queued["items"][0]["replacement_pending"], true);
    custom(&app, 1, |s| {
        s.harnesses.get_mut("codex").unwrap().enabled = false
    });
    app.turn_ended(1, 0, true, None).unwrap();
    let waiting = app
        .agents_page(Some(1), None, PageQuery::default())
        .unwrap();
    assert_eq!(waiting["items"][0]["replacement_start_pending"], true);
    assert_eq!(
        waiting["revision"],
        app.overview(Some(1), None).unwrap()["revisions"]["agents"]
    );
    let new = app.agent_view(1).unwrap()["replacement"].as_i64().unwrap();
    app.lock()
        .db
        .execute(
            "UPDATE agent_starts SET blocked='a changed reason' WHERE agent_id=?1",
            [new],
        )
        .unwrap();
    assert_ne!(
        waiting["revision"],
        app.agents_page(Some(1), None, PageQuery::default())
            .unwrap()["revision"]
    );
}

#[test]
fn failed_turn_cancels_replacement_without_fabricating_success() {
    let app = self_change_app();
    app.queue_replacement(1, replacement_request()).unwrap();
    app.turn_ended(1, 0, false, Some("temporary failure"))
        .unwrap();
    let view = app.agent_view(1).unwrap();
    assert_eq!(view["state"], "crashed");
    assert!(view["replacement_request"].is_null());
    assert!(view["replacement"].is_null());
    assert_eq!(app.agents(None, None).unwrap().len(), 2);
}

#[test]
fn settings_require_explicit_permissions_and_recovery() {
    for key in [
        "prompts",
        "allow_agent_model_change",
        "allow_agent_effort_change",
        "crash_retries",
    ] {
        let mut settings = json!(Settings::default());
        settings.as_object_mut().unwrap().remove(key);
        assert!(serde_json::from_value::<Settings>(settings).is_err());
    }
}

#[test]
fn retry_count_must_be_a_nonnegative_u32() {
    for count in [json!(-1), json!(0.5), json!(4294967296u64)] {
        assert!(
            serde_json::from_value::<RetryRule>(
                json!({"harness":"codex", "model":"gpt-6-luna", "same_model_retries":count})
            )
            .is_err()
        );
    }
}

#[test]
fn recovery_effort_uses_only_documented_conversions() {
    for (harness, model, inherited, expected) in [
        ("codex", "gpt-6-luna", "ultra", "max"),
        ("codex", "gpt-5.6-luna", "ultra", "max"),
        ("claude", "claude-opus-5-5", "ultra", "max"),
        ("claude", "claude-fable-5-2", "ultra", "max"),
        ("claude", "claude-mythos-5-2", "ultra", "max"),
        ("claude", "claude-haiku-4-5", "ultra", "medium"),
        ("claude", "claude-haiku-4-5", "high", "medium"),
        ("claude", "claude-sonnet-5-5", "high", "high"),
        ("codex", "gpt-6-sol", "ultra", "ultra"),
        ("codex", "gpt-6.2-sol", "ultra", "ultra"),
        ("codex", "gpt-6.2-astra", "ultra", "ultra"),
        ("codex", "gpt-6.3-astra", "persistent", "persistent"),
        ("codex", "gpt-6.2-astra", "persistent", "max"),
        ("claude", "claude-mythos-5", "persistent", "max"),
        ("claude", "claude-opus-4-6", "persistent", "max"),
        ("claude", "claude-haiku-4-5", "persistent", "medium"),
        ("codex", "gpt-6.1-terra", "ultra", "ultra"),
        ("codex", "custom-model", "ultra", "ultra"),
        ("codex", "gpt-6-luna", "unknown", "unknown"),
    ] {
        assert_eq!(recovery_effort(harness, model, inherited), expected);
    }
}

#[test]
fn failed_turns_capture_running_choices_and_wait_before_recovery() {
    let app = app_with_two_projects();
    {
        let mut st = app.lock();
        st.db.execute("UPDATE agents SET state='working',harness='codex',model='gpt-6-luna',effort='low',done_req=1 WHERE id=1", []).unwrap();
        st.procs.insert(
            1,
            Proc {
                pid: 0,
                stopping: false,
                model: "gpt-6-sol".into(),
                effort: "ultra".into(),
                failure: None,
                diagnostic: None,
                completed: false,
            },
        );
    }
    app.fail_turn(1, "network failure").unwrap();
    app.fail_turn(1, "duplicate event").unwrap();
    app.tick().unwrap(); // Live process cannot be retried.
    assert!(app.agent_view(1).unwrap()["retry"].is_null());
    app.turn_ended(1, 0, true, None).unwrap(); // Explicit failed turn with successful exit.
    let view = app.agent_view(1).unwrap();
    assert_eq!(view["state"], "crashed");
    assert_eq!(view["problem"], "network failure");
    assert_eq!(view["retry"]["source"], "gpt-6-sol");
    assert_eq!(view["retry"]["effort"], "ultra");
    assert!(view["retry"]["eligible_at"].as_i64().unwrap() > now());
    app.tick().unwrap();
    assert!(app.lock().procs.is_empty()); // No rule, no automatic launch.
}

#[test]
fn turn_outcomes_prioritize_terminal_failures_and_only_unresolved_diagnostics() {
    for (completed, terminal, ok, expected) in [
        (false, false, true, Some("latest diagnostic")),
        (false, false, false, Some("latest diagnostic")),
        (true, false, true, None),
        (true, false, false, Some("native exit failure")),
        (false, true, true, Some("terminal failure")),
        (true, true, true, Some("terminal failure")),
    ] {
        let app = app_with_two_projects();
        {
            let mut st = app.lock();
            st.db.execute("UPDATE agents SET state='working',harness='codex',model='gpt-6-sol',effort='high' WHERE id=1", []).unwrap();
            st.procs.insert(
                1,
                Proc {
                    pid: 0,
                    stopping: false,
                    model: "gpt-6-sol".into(),
                    effort: "high".into(),
                    failure: None,
                    diagnostic: None,
                    completed: false,
                },
            );
        }
        app.diagnose_turn(1, "earlier diagnostic").unwrap();
        app.diagnose_turn(1, "latest diagnostic").unwrap();
        if terminal {
            app.fail_turn(1, "terminal failure").unwrap();
            app.fail_turn(1, "duplicate terminal failure").unwrap();
        }
        if completed {
            app.complete_turn(1).unwrap();
            app.diagnose_turn(1, "delayed duplicate diagnostic")
                .unwrap();
        }
        app.turn_ended(1, 0, ok, Some("native exit failure"))
            .unwrap();
        let view = app.agent_view(1).unwrap();
        assert_eq!(
            view["state"],
            if expected.is_some() {
                "crashed"
            } else {
                "idle"
            }
        );
        assert_eq!(view["problem"].as_str(), expected);
        let events = rows(&app.lock().db, "SELECT json_extract(details,'$.reason') AS reason FROM events WHERE agent=1 AND kind='agent.failed'", []).unwrap();
        assert_eq!(events.len(), usize::from(expected.is_some()));
        if let Some(reason) = expected {
            assert_eq!(events[0]["reason"], reason);
        }
    }
}

#[test]
fn done_request_never_overrides_an_authoritative_failure_or_native_failed_exit() {
    for done_closes in [false, true] {
        for terminal in [false, true] {
            let app = app_with_two_projects();
            custom(&app, 1, |s| s.done_closes = done_closes);
            {
                let mut st = app.lock();
                st.db.execute("UPDATE agents SET state='working',done_req=1,harness='codex',model='gpt-6-sol',effort='high' WHERE id=1", []).unwrap();
                st.procs.insert(
                    1,
                    Proc {
                        pid: 0,
                        stopping: false,
                        model: "gpt-6-sol".into(),
                        effort: "high".into(),
                        failure: None,
                        diagnostic: None,
                        completed: false,
                    },
                );
            }
            app.diagnose_turn(1, "temporary diagnostic").unwrap();
            app.complete_turn(1).unwrap();
            if terminal {
                app.fail_turn(1, "terminal failure").unwrap();
            }
            app.turn_ended(1, 0, terminal, Some("native exit failure"))
                .unwrap();
            let view = app.agent_view(1).unwrap();
            assert_eq!(view["state"], "crashed");
            assert_eq!(
                view["problem"],
                if terminal {
                    "terminal failure"
                } else {
                    "native exit failure"
                }
            );
        }
    }
}

#[test]
fn retry_counters_persist_reset_on_source_change_success_and_manual_resume() {
    let app = app_with_two_projects();
    app.lock()
        .db
        .execute(
            "UPDATE agents SET harness='codex',model='gpt-6-sol',effort='medium' WHERE id=1",
            [],
        )
        .unwrap();
    record_test_crash(&app, 1);
    app.lock()
        .db
        .execute(
            "UPDATE agent_retries SET same_model_attempts=2,handled=1 WHERE agent_id=1",
            [],
        )
        .unwrap();
    record_test_crash(&app, 1);
    assert_eq!(
        app.agent_view(1).unwrap()["retry"]["same_model_attempts"],
        2
    );
    let home = app.home.clone();
    drop(app);
    let app = App::open(home, "http://127.0.0.1:0".into()).unwrap();
    assert_eq!(
        app.agent_view(1).unwrap()["retry"]["same_model_attempts"],
        2
    );
    app.lock()
        .db
        .execute("UPDATE agents SET model='gpt-6-luna' WHERE id=1", [])
        .unwrap();
    record_test_crash(&app, 1);
    assert_eq!(
        app.agent_view(1).unwrap()["retry"]["same_model_attempts"],
        0
    );
    app.lock()
        .db
        .execute("UPDATE agents SET state='working' WHERE id=1", [])
        .unwrap();
    app.turn_ended(1, 0, true, None).unwrap();
    assert!(app.agent_view(1).unwrap()["retry"].is_null());
    record_test_crash(&app, 1);
    app.prepare_resume(&mut app.lock(), 1, "user").unwrap();
    assert!(app.agent_view(1).unwrap()["retry"].is_null());
    assert!(app.lock().procs.is_empty());
}

#[test]
fn fable_exhaustion_is_scoped_and_omission_or_old_checks_do_not_clear_it() {
    let app = app_with_two_projects();
    app.lock().db.execute("UPDATE agents SET model=CASE id WHEN 1 THEN 'claude-fable-5-1' ELSE 'claude-opus-5-5' END,effort='medium'", []).unwrap();
    set_usage(&app, 0.0);
    app.window_limit_hit(1, "seven_day_fable", "Fable weekly exhausted")
        .unwrap();
    app.tick().unwrap();
    assert_eq!(state(&app, 1).0, "paused");
    assert_eq!(state(&app, 2).0, "idle");
    assert_eq!(app.lock().used_pct("claude").unwrap(), Some(0.0));
    drop(app.wait_stopped(app.lock(), &[1]));
    let refresh = |fable: Option<f64>| {
        let mut windows = vec![
            crate::usage::Window {
                name: "five_hour".into(),
                used: 0.0,
                reset: None,
            },
            crate::usage::Window {
                name: "seven_day".into(),
                used: 0.0,
                reset: None,
            },
        ];
        if let Some(used) = fable {
            windows.push(crate::usage::Window {
                name: "seven_day_fable".into(),
                used,
                reset: None,
            });
        }
        crate::usage::finish(&app, "claude", Ok(windows)).unwrap();
    };
    refresh(None); // omitted optional is not zero
    assert_eq!(
        app.lock().window_pct("claude", "seven_day_fable").unwrap(),
        Some(100.0)
    );
    app.lock().db.execute("UPDATE global.usage_checks SET attempted_at=(SELECT at-1 FROM global.usage WHERE provider='claude' AND win='seven_day_fable') WHERE provider='claude'", []).unwrap();
    refresh(Some(0.0)); // begun before exhaustion: still not recovery
    assert_eq!(
        app.lock().window_pct("claude", "seven_day_fable").unwrap(),
        Some(100.0)
    );
    {
        let st = app.lock();
        st.db
            .execute(
                "UPDATE global.usage SET at=?1 WHERE win='seven_day_fable'",
                [now() - 1],
            )
            .unwrap();
        st.db.execute("INSERT OR REPLACE INTO global.usage_checks(provider,attempted_at) VALUES('claude',?1)", [now()]).unwrap();
    }
    refresh(Some(0.0));
    app.tick().unwrap();
    assert_eq!(state(&app, 1).0, "idle");
}

#[test]
fn quota_evidence_is_scoped_durable_and_not_an_implicit_percentage_cap() {
    let app = app_with_two_projects();
    for project in [1, 2] {
        custom(&app, project, |s| s.limits.usage.clear());
    }
    app.lock()
        .db
        .execute(
            "UPDATE agents SET model='claude-fable-5-1',effort='medium' WHERE id=1",
            [],
        )
        .unwrap();
    app.record_usage("claude", "five_hour", 100.0, None)
        .unwrap();
    app.window_limit_hit(1, "seven_day_fable", "scoped quota rejected")
        .unwrap();
    drop(app.wait_stopped(app.lock(), &[1]));
    let home = app.home.clone();
    drop(app);
    let app = App::open(home, "http://127.0.0.1:0".into()).unwrap();
    app.tick().unwrap();
    assert_eq!(state(&app, 1).0, "paused");
    assert_eq!(
        state(&app, 2).0,
        "idle",
        "raw 100% must not pause another uncapped agent"
    );
    app.record_usage("claude", "seven_day_fable", 0.0, None)
        .unwrap();
    app.tick().unwrap();
    assert_eq!(
        state(&app, 1).0,
        "idle",
        "the rejected window recovered; another uncapped reading is not a new hard cap"
    );
    assert_eq!(
        app.lock()
            .db
            .query_row("SELECT count(*) FROM agent_quota_blocks", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[test]
fn quota_recovery_follows_the_next_turn_models_window_scope() {
    let app = app_with_two_projects();
    custom(&app, 1, |s| s.limits.usage.clear());
    app.lock()
        .db
        .execute(
            "UPDATE agents SET model='claude-fable-5-1',effort='medium' WHERE id=1",
            [],
        )
        .unwrap();
    app.record_usage("claude", "five_hour", 10.0, None).unwrap();
    app.window_limit_hit(1, "seven_day_fable", "Fable rejected")
        .unwrap();
    drop(app.wait_stopped(app.lock(), &[1]));
    assert!(!app.lock().quota_ready(1).unwrap());
    app.lock()
        .db
        .execute(
            "DELETE FROM global.usage WHERE provider='claude' AND win='five_hour'",
            [],
        )
        .unwrap();
    app.lock()
        .db
        .execute("UPDATE agents SET model='claude-opus-5-5' WHERE id=1", [])
        .unwrap();
    assert!(
        !app.lock().quota_ready(1).unwrap(),
        "switching models does not turn an unknown reading into recovery"
    );
    app.record_usage("claude", "five_hour", 10.0, None).unwrap();
    custom(&app, 1, |s| {
        s.limits.usage.insert(
            "claude_five_hour".into(),
            Limit {
                soft: None,
                hard: Some(5.0),
            },
        );
    });
    app.tick().unwrap();
    assert_eq!(
        state(&app, 1).0,
        "paused",
        "a configured general hard limit still applies"
    );
    custom(&app, 1, |s| s.limits.usage.clear());
    app.tick().unwrap();
    assert_eq!(
        state(&app, 1).0,
        "idle",
        "Fable-only exhaustion must not hold an Opus turn"
    );
    assert_eq!(
        app.lock().window_pct("claude", "seven_day_fable").unwrap(),
        Some(100.0)
    );
}

#[test]
fn quota_evidence_survives_failed_pause_and_prevents_crash_retries_at_exit() {
    let app = app_with_two_projects();
    custom(&app, 1, |s| s.limits.usage.clear());
    app.lock().db.execute_batch("UPDATE agents SET state='working' WHERE id=1;
            CREATE TRIGGER reject_quota_pause BEFORE UPDATE OF state ON agents WHEN NEW.id=1 AND NEW.state='paused'
            BEGIN SELECT RAISE(ABORT,'quota pause storage failure'); END;").unwrap();
    assert!(
        app.limit_hit(1, "explicit quota rejection")
            .unwrap_err()
            .1
            .contains("quota pause storage failure")
    );
    assert_eq!(state(&app, 1).0, "working");
    app.lock()
        .db
        .execute_batch("DROP TRIGGER reject_quota_pause")
        .unwrap();
    app.turn_ended(1, 0, false, Some("unsuccessful provider exit"))
        .unwrap();
    assert_eq!(state(&app, 1).0, "paused");
    assert_eq!(
        app.agent_view(1).unwrap()["problem"],
        "explicit quota rejection"
    );
    assert!(app.agent_view(1).unwrap()["retry"].is_null());
    drop(app.wait_stopped(app.lock(), &[1]));
}

#[test]
fn quota_manual_override_clears_evidence_only_after_resume_commits() {
    let app = app_with_two_projects();
    custom(&app, 1, |s| s.limits.usage.clear());
    app.limit_hit(1, "quota rejected").unwrap();
    drop(app.wait_stopped(app.lock(), &[1]));
    app.lock().db.execute_batch("CREATE TRIGGER reject_quota_resume BEFORE UPDATE OF state ON agents WHEN NEW.id=1 AND NEW.state='idle'
            BEGIN SELECT RAISE(ABORT,'quota resume storage failure'); END;").unwrap();
    assert!(
        app.resume(1, "user")
            .unwrap_err()
            .1
            .contains("quota resume storage failure")
    );
    assert!(!app.lock().quota_ready(1).unwrap());
    app.lock()
        .db
        .execute_batch("DROP TRIGGER reject_quota_resume")
        .unwrap();
    app.resume(1, "user").unwrap();
    assert_eq!(state(&app, 1).0, "idle");
    assert_eq!(
        app.lock()
            .db
            .query_row(
                "SELECT count(*) FROM agent_quota_blocks WHERE agent_id=1",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        0
    );
}

#[test]
fn quota_rejection_after_hard_pause_is_retained_without_overriding_manual_pause() {
    for manual in [false, true] {
        let app = app_with_two_projects();
        if manual {
            app.pause(1, "user").unwrap();
        } else {
            app.record_usage("claude", "five_hour", 95.0, None).unwrap();
            app.tick().unwrap();
        }
        drop(app.wait_stopped(app.lock(), &[1]));
        app.limit_hit(1, "explicit late quota rejection").unwrap();
        app.limit_hit(1, "duplicate quota frame").unwrap();
        custom(&app, 1, |s| s.limits.usage.clear());
        app.tick().unwrap();
        let view = app.agent_view(1).unwrap();
        assert_eq!(view["state"], "paused");
        assert_eq!(view["pause_reason"], if manual { "user" } else { "limit" });
        if manual {
            assert!(view["problem"].is_null());
        } else {
            assert_eq!(view["problem"], "explicit late quota rejection");
            assert!(!app.lock().quota_ready(1).unwrap());
        }
    }
}

#[test]
fn quota_close_discards_recovery_hold_without_erasing_the_old_problem() {
    let app = app_with_two_projects();
    custom(&app, 1, |s| s.limits.usage.clear());
    app.limit_hit(1, "old quota rejection").unwrap();
    drop(app.wait_stopped(app.lock(), &[1]));
    app.lock().db.execute_batch("CREATE TRIGGER reject_quota_close BEFORE UPDATE OF state ON agents WHEN NEW.id=1 AND NEW.state='closed'
            BEGIN SELECT RAISE(ABORT,'quota close storage failure'); END;").unwrap();
    assert!(app.close(1, "user").is_err());
    assert!(!app.lock().quota_ready(1).unwrap());
    app.lock()
        .db
        .execute_batch("DROP TRIGGER reject_quota_close")
        .unwrap();
    app.close(1, "user").unwrap();
    drop(app.wait_stopped(app.lock(), &[1]));
    assert_eq!(app.agent_view(1).unwrap()["problem"], "old quota rejection");
    app.limit_hit(1, "late quota frame from the closed turn")
        .unwrap();
    assert_eq!(app.agent_view(1).unwrap()["problem"], "old quota rejection");
    app.reopen(1, "user").unwrap();
    app.lock()
        .db
        .execute("UPDATE agents SET state='working' WHERE id=1", [])
        .unwrap();
    app.turn_ended(1, 0, true, None).unwrap();
    assert_eq!(
        state(&app, 1).0,
        "idle",
        "a reopened successful turn must not inherit the old rejection hold"
    );
}

#[test]
fn unknown_failure_at_one_hundred_percent_remains_a_crash() {
    for harness in ["claude", "codex"] {
        let app = app_with_two_projects();
        custom(&app, 1, |s| s.limits.usage.clear());
        app.lock()
            .db
            .execute(
                "UPDATE agents SET harness=?1,state='working' WHERE id=1",
                [harness],
            )
            .unwrap();
        app.record_usage(harness, "five_hour", 100.0, None).unwrap();
        app.tick().unwrap();
        assert_eq!(state(&app, 1).0, "working");
        app.turn_ended(1, 0, false, Some("unexplained process exit"))
            .unwrap();
        let view = app.agent_view(1).unwrap();
        assert_eq!(view["state"], "crashed");
        assert_eq!(view["problem"], "unexplained process exit");
        assert!(view["retry"].is_object());
    }
}

#[test]
fn failed_events_do_not_override_quota_pause() {
    let app = app_with_two_projects();
    app.limit_hit(1, "quota").unwrap();
    app.fail_turn(1, "failure").unwrap();
    app.fail_turn(1, "duplicate failure").unwrap();
    app.tick().unwrap();
    let st = app.lock();
    assert_eq!(st.agent(1).unwrap().problem.as_deref(), Some("quota"));
    assert_eq!(
        st.db
            .query_row(
                "SELECT count(*) FROM agent_retries WHERE agent_id=1",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        0
    );
    assert!(st.procs.is_empty());
    assert_eq!(st.agent(1).unwrap().state, "paused");
}

#[test]
fn retry_rules_default_to_zero_and_require_a_different_valid_target() {
    let rule: RetryRule = serde_json::from_value(json!({
        "harness": "codex", "model": "gpt-6-luna"
    }))
    .unwrap();
    assert_eq!(
        serde_json::to_value(&rule).unwrap(),
        json!({
            "harness": "codex", "model": "gpt-6-luna", "same_model_retries": 0
        })
    );
    let mut s = Settings::default();
    s.crash_retries.insert("gpt-6-sol".into(), rule);
    assert!(s.check().is_ok());
    s.crash_retries.get_mut("gpt-6-sol").unwrap().model = "gpt-6-sol".into();
    assert!(s.check().unwrap_err().1.contains("different target model"));
    s.crash_retries.get_mut("gpt-6-sol").unwrap().model = "gpt-6-luna".into();
    s.crash_retries.get_mut("gpt-6-sol").unwrap().harness = "claude".into();
    assert!(s.check().unwrap_err().1.contains("belongs to codex"));
}

#[test]
fn retry_keeps_running_effort_snapshot_and_waits_for_allowed_effort() {
    let app = app_with_two_projects();
    custom(&app, 1, |s| {
        s.crash_retries.insert(
            "gpt-6-sol".into(),
            RetryRule {
                harness: "codex".into(),
                model: "gpt-6-luna".into(),
                same_model_retries: 0,
            },
        );
        s.harnesses.get_mut("codex").unwrap().efforts = vec!["medium".into()];
    });
    {
        let mut st = app.lock();
        st.db.execute("UPDATE agents SET harness='codex',model='gpt-6-luna',effort='medium',state='crashed' WHERE id=1", []).unwrap();
        st.procs.insert(
            1,
            Proc {
                pid: 0,
                stopping: false,
                model: "gpt-6-sol".into(),
                effort: "high".into(),
                failure: None,
                diagnostic: None,
                completed: false,
            },
        );
        st.remember_crash(1, &st.agent(1).unwrap()).unwrap();
        st.db
            .execute("UPDATE agent_retries SET eligible_at=0", [])
            .unwrap();
        st.procs.remove(&1); // No child was started or signalled.
    }
    let home = app.home.clone();
    drop(app);
    let app = App::open(home, "http://127.0.0.1:0".into()).unwrap();
    app.tick().unwrap();
    let st = app.lock();
    let record: (String, String, bool, String) = st
        .db
        .query_row(
            "SELECT source,effort,handled,blocked FROM agent_retries WHERE agent_id=1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .unwrap();
    assert_eq!(
        record,
        (
            "gpt-6-sol".into(),
            "high".into(),
            false,
            "recovery effort high (from high) isn't allowed for codex".into()
        )
    );
    assert_eq!(st.agent(1).unwrap().effort, "medium");
    assert!(st.procs.is_empty());
}

#[test]
fn retry_mapping_still_obeys_allowed_efforts_and_missing_snapshot_stops() {
    let app = app_with_two_projects();
    custom(&app, 1, |s| {
        s.crash_retries.insert(
            "gpt-6-sol".into(),
            RetryRule {
                harness: "codex".into(),
                model: "gpt-6-luna".into(),
                same_model_retries: 0,
            },
        );
        s.harnesses.get_mut("codex").unwrap().efforts = vec!["medium".into()];
    });
    app.lock()
        .db
        .execute(
            "UPDATE agents SET harness='codex',model='gpt-6-sol',effort='ultra' WHERE id=1",
            [],
        )
        .unwrap();
    record_test_crash(&app, 1);
    app.tick().unwrap();
    assert!(
        app.agent_view(1).unwrap()["retry"]["blocked"]
            .as_str()
            .unwrap()
            .contains("recovery effort max (from ultra) isn't allowed")
    );
    assert_eq!(app.lock().agent(1).unwrap().effort, "ultra");
    app.lock()
        .db
        .execute(
            "UPDATE agent_retries SET handled=0,effort=NULL WHERE agent_id=1",
            [],
        )
        .unwrap();
    app.tick().unwrap();
    assert!(
        app.agent_view(1).unwrap()["retry"]["blocked"]
            .as_str()
            .unwrap()
            .contains("effort wasn't recorded")
    );
    assert!(app.lock().procs.is_empty());
}

#[test]
fn retry_cycles_stop_and_db_setup_failure_cannot_spawn_a_replacement() {
    let app = app_with_two_projects();
    app.lock()
        .db
        .execute(
            "UPDATE agents SET model='claude-fable-5-1',effort='medium' WHERE id=1",
            [],
        )
        .unwrap();
    custom(&app, 1, |s| {
        s.crash_retries.insert(
            "claude-fable-5-1".into(),
            RetryRule {
                harness: "codex".into(),
                model: "gpt-6-sol".into(),
                same_model_retries: 0,
            },
        );
    });
    let (thread, _) = app
        .new_thread(0, Some(1), "handoff", &["1".into()], true, &[])
        .unwrap();
    record_test_crash(&app, 1);
    {
        let st = app.lock();
        st.db.execute_batch("CREATE TRIGGER fail_handoff BEFORE INSERT ON members WHEN NEW.agent_id>2 BEGIN SELECT RAISE(ABORT,'injected handoff failure'); END").unwrap();
    }
    app.tick().unwrap();
    assert!(app.lock().procs.is_empty());
    assert_eq!(app.agents(None, None).unwrap().len(), 2);
    assert!(
        app.agent_view(1).unwrap()["retry"]["blocked"]
            .as_str()
            .unwrap()
            .contains("injected handoff failure")
    );
    assert!(app.thread(thread).unwrap()["members"].is_array());
    {
        let st = app.lock();
        st.db.execute("UPDATE agent_retries SET tried='[\"claude:claude-fable-5-1\",\"codex:gpt-6-sol\"]',handled=0 WHERE agent_id=1", []).unwrap();
    }
    app.tick().unwrap();
    assert!(
        app.agent_view(1).unwrap()["retry"]["blocked"]
            .as_str()
            .unwrap()
            .contains("cycle")
    );
    assert!(app.lock().procs.is_empty());
}

#[test]
fn preparing_retry_clears_old_finish_request_without_starting_a_process() {
    let app = app_with_two_projects();
    app.lock()
        .db
        .execute(
            "UPDATE agents SET state='crashed',done_req=1,rest='done' WHERE id=1",
            [],
        )
        .unwrap();
    let mut st = app.lock();
    let prompt = app.prepare_resume(&mut st, 1, "acom").unwrap().unwrap();
    assert!(prompt.contains("Previous turn interrupted"));
    assert!(!st.agent(1).unwrap().done_req);
    assert_eq!(st.agent(1).unwrap().rest, "idle");
    assert!(st.procs.is_empty());
}

#[test]
fn running_model_not_next_turn_model_controls_fable_warnings() {
    let app = app_with_two_projects();
    {
        let mut st = app.lock();
        st.db.execute("UPDATE agents SET state='working',model=CASE id WHEN 1 THEN 'claude-opus-5-5' ELSE 'claude-fable-5-1' END", []).unwrap();
        // Only a soft crossing; these placeholder PIDs are never signalled.
        st.procs.insert(
            1,
            Proc {
                pid: 0,
                stopping: false,
                model: "claude-fable-5-1".into(),
                effort: "medium".into(),
                failure: None,
                diagnostic: None,
                completed: false,
            },
        );
        st.procs.insert(
            2,
            Proc {
                pid: 0,
                stopping: false,
                model: "claude-opus-5-5".into(),
                effort: "medium".into(),
                failure: None,
                diagnostic: None,
                completed: false,
            },
        );
    }
    app.record_usage("claude", "seven_day_fable", 85.0, None)
        .unwrap();
    app.tick().unwrap();
    let st = app.lock();
    let first = rows(&st.db, "SELECT text FROM notices WHERE agent_id=1", []).unwrap();
    let second = rows(&st.db, "SELECT text FROM notices WHERE agent_id=2", []).unwrap();
    assert!(
        first
            .iter()
            .any(|r| r["text"].as_str().unwrap().contains("weekly Fable"))
    );
    assert!(second.is_empty());
}

#[test]
fn failed_state_write_after_spawn_reaps_child_before_sending_the_task() {
    use std::os::unix::fs::PermissionsExt;
    let mut app = app_with_two_projects();
    let bin = app.home.join("bin");
    std::fs::create_dir(&bin).unwrap();
    let client = bin.join("codex");
    // Reads stdin before recording anything: supervisor must not feed the
    // task until state is saved. This test cannot reach a real provider.
    std::fs::write(&client, "#!/bin/sh\nread -r task\nexit 0\n").unwrap();
    std::fs::set_permissions(&client, std::fs::Permissions::from_mode(0o755)).unwrap();
    Arc::get_mut(&mut app).unwrap().exe = bin.join("acom");
    let mut st = app.lock();
    st.db
        .execute(
            "UPDATE projects SET path=?1 WHERE id=1",
            [app.home.to_string_lossy()],
        )
        .unwrap();
    st.db
        .execute(
            "UPDATE agents SET harness='codex',model='gpt-6-sol',effort='medium' WHERE id=1",
            [],
        )
        .unwrap();
    st.db.execute_batch("CREATE TRIGGER fail_worker BEFORE UPDATE OF state ON agents WHEN NEW.state='working' BEGIN SELECT RAISE(ABORT,'injected worker state failure'); END").unwrap();
    let error = run::start_turn(&app, &mut st, 1, "must not execute", None).unwrap_err();
    assert!(error.1.contains("injected worker state failure"));
    assert!(st.procs.is_empty());
    assert_eq!(st.agent(1).unwrap().state, "idle");
    assert_eq!(
        st.db
            .query_row("SELECT turns FROM agents WHERE id=1", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
    st.db.execute_batch("DROP TRIGGER fail_worker; UPDATE agents SET state='crashed' WHERE id=2;
            CREATE TRIGGER fail_replaced BEFORE UPDATE OF state ON agents WHEN NEW.state='replaced' BEGIN SELECT RAISE(ABORT,'injected predecessor state failure'); END").unwrap();
    let error = run::start_turn(&app, &mut st, 1, "must not execute", Some(2)).unwrap_err();
    assert!(error.1.contains("injected predecessor state failure"));
    assert!(st.procs.is_empty());
    assert_eq!(st.agent(1).unwrap().state, "idle");
    assert_eq!(st.agent(2).unwrap().state, "crashed");
    assert_eq!(
        st.db
            .query_row("SELECT turns FROM agents WHERE id=1", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
}

/// A fake, stdin-gated client: even commit-failure tests cannot reach a provider.
fn waiting_client_app() -> Arc<App> {
    use std::os::unix::fs::PermissionsExt;
    let mut app = app_with_two_projects();
    let bin = app.home.join("bin");
    std::fs::create_dir(&bin).unwrap();
    let client = bin.join("codex");
    std::fs::write(&client,format!("#!/bin/sh\nIFS= read -r task || exit 0\nprintf '%s' \"$task\" > '{}/prompt-delivered'\n",app.home.display())).unwrap();
    std::fs::set_permissions(&client, std::fs::Permissions::from_mode(0o755)).unwrap();
    Arc::get_mut(&mut app).unwrap().exe = bin.join("acom");
    let st = app.lock();
    st.db
        .execute(
            "UPDATE projects SET path=?1 WHERE id=1",
            [app.home.to_string_lossy()],
        )
        .unwrap();
    st.db
        .execute(
            "UPDATE agents SET harness='codex',model='gpt-6-sol',effort='medium' WHERE id=1",
            [],
        )
        .unwrap();
    drop(st);
    app
}

#[test]
fn done_handoff_cleanup_failure_never_activates_a_child_or_erases_continuation() {
    let app = waiting_client_app();
    app.lock()
        .db
        .execute("UPDATE agents SET state='working' WHERE id=1", [])
        .unwrap();
    custom(&app, 1, |s| s.allow_agent_effort_change = true);
    app.configure_agent(1, 1, None, Some("high"), Some("must survive"), false)
        .unwrap();
    app.lock().db.execute_batch("CREATE TRIGGER reject_continuation_delete BEFORE DELETE ON agent_continuations BEGIN SELECT RAISE(ABORT,'cleanup failed'); END;").unwrap();
    let mut req = replacement_request();
    req.done = true;
    let error = app.launch(1, None, None, req).unwrap_err();
    assert!(error.1.contains("cleanup failed"));
    let view = app.agent_view(1).unwrap();
    assert_eq!(view["state"], "working");
    assert_eq!(view["done_req"], 0);
    assert_eq!(view["continuation"]["text"], "must survive");
    assert!(app.lock().procs.is_empty());
    assert!(!app.home.join("prompt-delivered").exists());
    assert_eq!(app.agent_view(3).unwrap()["state"], "crashed");
}

#[test]
fn launch_grants_are_committed_before_starting_and_invalid_rules_roll_back() {
    let app = waiting_client_app();
    let rule = controls::LifecycleGrant {
        action: "close".into(),
        scope: "launched".into(),
        agents: None,
        limits: None,
        states: vec!["idle".into()],
    };
    let snapshot = || {
        let st = app.lock();
        ["agents", "events", "notices", "activity", "control_grants"].map(|table| {
            rows(&st.db, &format!("SELECT * FROM {table} ORDER BY rowid"), []).unwrap()
        })
    };
    let before = snapshot();
    for (by, via) in [(1, None), (0, Some(1))] {
        let error = app
            .launch_with_grants(by, via, Some(1), replacement_request(), Some(vec![]))
            .unwrap_err();
        assert_eq!(error.0, 403);
        assert_eq!(snapshot(), before);
    }
    let mut invalid_state = rule.clone();
    invalid_state.states = vec!["replaced".into()];
    let invalid_targets = [2, 3, 999].map(|target| controls::LifecycleGrant {
        scope: "selected".into(),
        agents: Some(vec![target]),
        ..rule.clone()
    });
    for invalid in std::iter::once(invalid_state).chain(invalid_targets) {
        assert!(
            app.launch_with_grants(
                0,
                None,
                Some(1),
                replacement_request(),
                Some(vec![PermissionGrant::Lifecycle(invalid)])
            )
            .is_err()
        );
        assert_eq!(snapshot(), before);
    }
    assert!(!app.home.join("prompt-delivered").exists());
    // Preparation writes the PID before the worker can receive its task.
    app.lock().db.execute_batch("CREATE TRIGGER require_launch_grants BEFORE UPDATE OF pid ON agents
          WHEN NEW.id > 2 AND NEW.pid IS NOT NULL AND NOT EXISTS(SELECT 1 FROM control_grants WHERE agent=NEW.id)
          BEGIN SELECT RAISE(ABORT,'permissions missing before worker start'); END;").unwrap();
    let (id, _) = app
        .launch_with_grants(
            0,
            None,
            Some(1),
            replacement_request(),
            Some(vec![PermissionGrant::Lifecycle(rule.clone())]),
        )
        .unwrap();
    assert_eq!(app.permissions(id, None).unwrap()["grants"], json!([rule]));
    assert_eq!(rows(&app.lock().db,
            "SELECT shown FROM notices WHERE agent_id=?1 AND text LIKE '%delegated controls at launch%'", [id]
        ).unwrap(), vec![json!({"shown":1})]);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !app.home.join("prompt-delivered").exists() {
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

fn defer_commit_failure(st: &St) {
    st.db.execute_batch("PRAGMA foreign_keys=ON;
            CREATE TABLE commit_parent(id INTEGER PRIMARY KEY);
            CREATE TABLE commit_gate(parent INTEGER REFERENCES commit_parent(id) DEFERRABLE INITIALLY DEFERRED);
            CREATE TRIGGER fail_commit AFTER UPDATE OF pid ON agents WHEN NEW.pid IS NOT NULL
            BEGIN INSERT INTO commit_gate VALUES(1); END;").unwrap();
}

#[test]
fn failed_launch_identity_commit_rolls_back_without_retaining_a_transaction() {
    let app = waiting_client_app();
    let before = app.agents(None, None).unwrap();
    app.lock().db.execute_batch("PRAGMA foreign_keys=ON;
            CREATE TABLE commit_parent(id INTEGER PRIMARY KEY);
            CREATE TABLE commit_gate(parent INTEGER REFERENCES commit_parent(id) DEFERRABLE INITIALLY DEFERRED);
            CREATE TRIGGER fail_commit AFTER INSERT ON agents
            BEGIN INSERT INTO commit_gate VALUES(1); END;").unwrap();
    let error = app
        .launch(
            0,
            None,
            Some(1),
            LaunchReq {
                task: "must not execute".into(),
                harness: Some("codex".into()),
                model: Some("gpt-6-sol".into()),
                effort: Some("medium".into()),
                name: None,
                group: None,
                force: false,
                done: false,
                ack_crashes: false,
            },
        )
        .unwrap_err();
    assert!(error.1.contains("FOREIGN KEY"));
    assert!(app.lock().db.is_autocommit());
    assert_eq!(app.agents(None, None).unwrap(), before);
    assert!(app.lock().procs.is_empty());
    assert!(!app.home.join("prompt-delivered").exists());
    app.lock()
        .db
        .execute_batch("DROP TRIGGER fail_commit")
        .unwrap();
    let (thread, _) = app
        .new_thread(
            0,
            Some(1),
            "later request commits",
            &["1".into()],
            false,
            &[],
        )
        .unwrap();
    let db = Connection::open(app.home.join("acom.db")).unwrap();
    assert_eq!(
        db.query_row("SELECT title FROM threads WHERE id=?1", [thread], |r| {
            r.get::<_, String>(0)
        })
        .unwrap(),
        "later request commits"
    );
}

#[test]
fn failed_first_start_failure_save_is_reconciled_after_restart_without_relaunch() {
    let app = waiting_client_app();
    app.lock()
        .db
        .execute_batch(
            "UPDATE agents SET state='working' WHERE id=1;
                 CREATE TRIGGER reject_first_failure BEFORE INSERT ON agent_failures
                 BEGIN SELECT RAISE(ABORT,'failure save unavailable'); END;",
        )
        .unwrap();
    std::fs::remove_file(app.home.join("bin/codex")).unwrap();
    let mut request = replacement_request();
    request.done = true;
    let error = app.launch(1, None, None, request).unwrap_err();
    assert!(error.1.contains("failure save unavailable"));
    let created = app.agent_view(3).unwrap();
    assert_eq!(created["state"], "idle");
    assert_eq!(created["turns"], 0);
    assert_eq!(app.agent_view(1).unwrap()["done_req"], 0);
    let start: (i64, i64) = app
        .lock()
        .db
        .query_row(
            "SELECT predecessor,attempted FROM agent_starts WHERE agent_id=3",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(start, (0, 1));
    assert_eq!(created["initial_start_pending"], true);
    assert_eq!(created["initial_start"]["attempted"], 1);
    assert!(created["replacement_start"].is_null());
    let home = app.home.clone();
    drop(app);
    let app = App::open(home, "http://127.0.0.1:0".into()).unwrap();
    assert!(app.tick().is_err());
    assert_eq!(app.agent_view(3).unwrap()["state"], "idle");
    app.lock()
        .db
        .execute_batch("DROP TRIGGER reject_first_failure")
        .unwrap();
    app.tick().unwrap();
    assert_eq!(app.agent_view(3).unwrap()["state"], "crashed");
    assert_eq!(app.agent_view(3).unwrap()["turns"], 0);
    assert_eq!(app.agent_view(1).unwrap()["done_req"], 0);
    assert!(app.lock().procs.is_empty());
}

#[test]
fn launch_attempt_and_identity_commit_together_or_neither_survives() {
    let app = waiting_client_app();
    app.lock()
        .db
        .execute_batch(
            "CREATE TRIGGER reject_initial_intent BEFORE INSERT ON agent_starts
             WHEN NEW.attempted=1 BEGIN SELECT RAISE(ABORT,'intent save unavailable'); END;
             CREATE TRIGGER reject_late_intent BEFORE UPDATE OF attempted ON agent_starts
             BEGIN SELECT RAISE(ABORT,'intent save unavailable'); END;",
        )
        .unwrap();
    let error = app
        .launch(0, None, Some(1), replacement_request())
        .unwrap_err();
    assert!(error.1.contains("intent save unavailable"));
    assert!(app.agent_view(3).is_err());
    assert!(app.lock().procs.is_empty());
}

#[test]
fn direct_idle_message_start_failure_becomes_crash_with_message_pending() {
    let app = waiting_client_app();
    let (thread, _) = app
        .new_thread(0, Some(1), "wake failure", &["1".into()], true, &[])
        .unwrap();
    std::fs::remove_file(app.home.join("bin/codex")).unwrap();
    let (message, not_woken) = app.post(0, thread, "one pending message").unwrap();
    assert!(
        not_woken
            .iter()
            .any(|(id, reason)| *id == 1 && reason.contains("message saved"))
    );
    assert_eq!(app.agent_view(1).unwrap()["state"], "crashed");
    assert!(app.lock().has_pending_messages(1).unwrap());
    app.tick().unwrap();
    assert_eq!(app.agent_view(1).unwrap()["state"], "crashed");
    assert_eq!(app.agent_view(1).unwrap()["turns"], 0);
    assert_eq!(app.inbox(1, "new").unwrap()[0]["id"], message);
}

#[test]
fn failed_recovery_preparation_commit_rolls_back_before_disarming_retry() {
    for harness in ["codex", "claude"] {
        let app = waiting_client_app();
        custom(&app, 1, |s| {
            s.crash_retries.insert(
                "gpt-6-sol".into(),
                RetryRule {
                    harness: harness.into(),
                    model: if harness == "codex" {
                        "gpt-6-luna"
                    } else {
                        "claude-opus-5-5"
                    }
                    .into(),
                    same_model_retries: 0,
                },
            );
        });
        record_test_crash(&app, 1);
        let before = app.agents(None, None).unwrap();
        {
            let st = app.lock();
            st.db.execute_batch("PRAGMA foreign_keys=ON;
                    CREATE TABLE commit_parent(id INTEGER PRIMARY KEY);
                    CREATE TABLE commit_gate(parent INTEGER REFERENCES commit_parent(id) DEFERRABLE INITIALLY DEFERRED);").unwrap();
            // Same-provider recovery updates configuration; a cross-provider
            // recovery creates an identity. Fail the final commit of each.
            let trigger = if harness == "codex" {
                "CREATE TRIGGER fail_commit AFTER UPDATE OF model ON agents BEGIN INSERT INTO commit_gate VALUES(1); END;"
            } else {
                "CREATE TRIGGER fail_commit AFTER INSERT ON agents BEGIN INSERT INTO commit_gate VALUES(1); END;"
            };
            st.db.execute_batch(trigger).unwrap();
        }
        app.tick().unwrap();
        assert!(app.lock().db.is_autocommit());
        assert_eq!(app.agents(None, None).unwrap(), before);
        let retry = app.agent_view(1).unwrap()["retry"].clone();
        assert_eq!(retry["handled"], 1);
        assert!(retry["blocked"].as_str().unwrap().contains("FOREIGN KEY"));
        assert!(app.lock().procs.is_empty());
        assert!(!app.home.join("prompt-delivered").exists());
    }
}

#[test]
fn message_notification_requires_a_successful_prompt_write() {
    for accepts_input in [true, false] {
        let app = waiting_client_app();
        let client = app.home.join("bin/codex");
        let script = if accepts_input {
            "#!/bin/sh\n/bin/cat >/dev/null\n"
        } else {
            "#!/bin/sh\nexit 1\n"
        };
        std::fs::write(client, script).unwrap();
        // Exceed the pipe capacity so a child that never reads cannot
        // accidentally accept the complete prompt into a kernel buffer.
        let (thread, _) = app
            .new_thread(0, Some(1), "prompt evidence", &["1".into()], true, &[])
            .unwrap();
        {
            let st = app.lock();
            st.db
                .execute(
                    "UPDATE agents SET task=?1 WHERE id=1",
                    ["x".repeat(2 * 1024 * 1024)],
                )
                .unwrap();
        }
        let (message, _) = app.post(0, thread, "trigger").unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let st = app.lock();
            let recorded:bool=st.db.query_row("SELECT EXISTS(SELECT 1 FROM message_receipts WHERE message_id=?1 AND agent_id=1 AND notified_at IS NOT NULL)",[message],|row|row.get(0)).unwrap();
            if accepts_input && recorded {
                break;
            }
            if !st.procs.contains_key(&1) && !accepts_input {
                assert!(!recorded);
                assert!(
                    st.has_pending_messages(1).unwrap(),
                    "failed write must preserve the pending notification"
                );
                break;
            }
            drop(st);
            assert!(Instant::now() < deadline, "prompt receipt did not settle");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

#[test]
fn failed_start_commit_reaps_unprompted_child_and_rolls_back_coordination() {
    let app = waiting_client_app();
    let (tid, _) = app
        .new_thread(0, Some(1), "workers", &[], true, &["working".into()])
        .unwrap();
    let mut st = app.lock();
    st.notice(1, "notice survives failed start").unwrap();
    let before = rows(&st.db, "SELECT * FROM events ORDER BY id", []).unwrap();
    defer_commit_failure(&st);
    let error = run::start_turn(&app, &mut st, 1, "must not execute", None).unwrap_err();
    assert!(error.1.contains("FOREIGN KEY"));
    assert!(st.procs.is_empty());
    assert!(st.db.is_autocommit());
    assert_eq!(st.agent(1).unwrap().state, "idle");
    assert!(!app.home.join("prompt-delivered").exists());
    assert_eq!(
        rows(&st.db, "SELECT * FROM events ORDER BY id", []).unwrap(),
        before
    );
    assert_eq!(
        rows(&st.db, "SELECT * FROM summary_cursors", []).unwrap(),
        Vec::<Value>::new()
    );
    assert_eq!(
        rows(&st.db, "SELECT shown FROM notices WHERE agent_id=1", []).unwrap()[0]["shown"],
        0
    );
    assert!(
        rows(
            &st.db,
            "SELECT * FROM member_intervals WHERE thread_id=?1 AND agent_id=1",
            [tid]
        )
        .unwrap()
        .is_empty()
    );
}

#[test]
fn failed_resume_commit_preserves_pause_and_membership_without_restoring_locks() {
    let app = waiting_client_app();
    let (tid, _) = app
        .new_thread(0, Some(1), "paused", &[], true, &["paused".into()])
        .unwrap();
    let mut st = app.lock();
    st.db.execute("UPDATE agents SET state='paused',pause_from='working',pause_reason='user',paused_at=1 WHERE id=1",[]).unwrap();
    st.db
        .execute(
            "INSERT INTO locks(project,name,about,created_at) VALUES(1,'schema','paused work',0)",
            [],
        )
        .unwrap();
    st.notice(1, "still unseen").unwrap();
    let before = rows(&st.db, "SELECT * FROM events ORDER BY id", []).unwrap();
    defer_commit_failure(&st);
    let error = app.resume_locked(&mut st, 1, "user").unwrap_err();
    assert!(error.1.contains("FOREIGN KEY"));
    assert!(st.procs.is_empty());
    assert!(st.db.is_autocommit());
    assert_eq!(st.agent(1).unwrap().state, "paused");
    assert_eq!(st.agent(1).unwrap().pause_from.as_deref(), Some("working"));
    assert_eq!(lock(&st, "schema"), (None, None));
    assert_eq!(
        rows(&st.db, "SELECT * FROM events ORDER BY id", []).unwrap(),
        before
    );
    assert_eq!(
        rows(
            &st.db,
            "SELECT agent_id FROM members WHERE thread_id=?1 AND agent_id=1",
            [tid]
        )
        .unwrap()
        .len(),
        1
    );
    assert_eq!(
        rows(&st.db, "SELECT shown FROM notices WHERE agent_id=1", []).unwrap()[0]["shown"],
        0
    );
    assert!(!app.home.join("prompt-delivered").exists());
}

#[test]
fn failed_pause_rolls_back_lock_release_state_membership_and_history() {
    let app = app_with_two_projects();
    let (tid, _) = app
        .new_thread(0, Some(1), "active", &[], true, &["active".into()])
        .unwrap();
    {
        let st = app.lock();
        hold(&st, "schema", 1, Some(now() + 60));
        st.db
            .execute_batch(
                "CREATE TRIGGER fail_leave BEFORE DELETE ON members WHEN OLD.agent_id=1
                BEGIN SELECT RAISE(ABORT,'injected membership failure'); END;",
            )
            .unwrap();
    }
    let before = app.history(Some(1), None, history_query()).unwrap();
    assert!(
        app.pause(1, "user")
            .unwrap_err()
            .1
            .contains("injected membership failure")
    );
    assert_eq!(app.history(Some(1), None, history_query()).unwrap(), before);
    let st = app.lock();
    assert_eq!(st.agent(1).unwrap().state, "idle");
    assert_eq!(lock(&st, "schema").0, Some(1));
    assert!(
        rows(&st.db, "SELECT * FROM notices", [])
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        rows(
            &st.db,
            "SELECT agent_id FROM members WHERE thread_id=?1 AND agent_id=1",
            [tid]
        )
        .unwrap()
        .len(),
        1
    );
}

#[test]
fn failed_exit_keeps_running_snapshot_until_all_exit_writes_commit() {
    let app = app_with_two_projects();
    let (tid, _) = app
        .new_thread(0, Some(1), "active", &[], true, &["active".into()])
        .unwrap();
    {
        let mut st = app.lock();
        st.set_state(1, "working").unwrap();
        st.db
            .execute(
                "UPDATE agents SET pid=123,model='queued-model' WHERE id=1",
                [],
            )
            .unwrap();
        hold(&st, "schema", 1, Some(now() + 60));
        st.procs.insert(
            1,
            Proc {
                pid: 123,
                stopping: false,
                model: "running-model".into(),
                effort: "high".into(),
                failure: Some("failed turn".into()),
                diagnostic: None,
                completed: false,
            },
        );
        st.db
            .execute_batch(
                "CREATE TRIGGER fail_leave BEFORE DELETE ON members WHEN OLD.agent_id=1
                BEGIN SELECT RAISE(ABORT,'injected membership failure'); END;",
            )
            .unwrap();
    }
    assert!(app.turn_ended(1, 123, false, None).is_err());
    {
        let st = app.lock();
        assert!(st.procs.contains_key(&1));
        assert_eq!(st.agent(1).unwrap().state, "working");
        assert_eq!(lock(&st, "schema").0, Some(1));
        assert!(
            rows(&st.db, "SELECT * FROM agent_retries", [])
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            rows(&st.db, "SELECT pid FROM agents WHERE id=1", []).unwrap()[0]["pid"],
            123
        );
        st.db.execute_batch("DROP TRIGGER fail_leave").unwrap();
    }
    app.turn_ended(1, 123, false, None).unwrap();
    let st = app.lock();
    assert!(st.procs.is_empty());
    assert_eq!(st.agent(1).unwrap().state, "crashed");
    assert_eq!(lock(&st, "schema").0, None);
    let retry = rows(
        &st.db,
        "SELECT source,effort FROM agent_retries WHERE agent_id=1",
        [],
    )
    .unwrap();
    assert_eq!(retry[0]["source"], "running-model");
    assert_eq!(retry[0]["effort"], "high");
    assert!(
        rows(
            &st.db,
            "SELECT agent_id FROM members WHERE thread_id=?1 AND agent_id=1",
            [tid]
        )
        .unwrap()
        .is_empty()
    );
}

fn history_query() -> HistoryQuery {
    HistoryQuery {
        agent: None,
        thread: None,
        lock: None,
        kind: None,
        before: None,
        after: None,
        limit: 50,
        max_bytes: 16000,
    }
}

#[test]
fn saved_message_receipt_survives_a_failed_recipient_spawn_and_log_write() {
    let mut app = app_with_two_projects();
    // An existing directory is not executable, irrespective of inherited PATH.
    let bin = app.home.join("bin");
    std::fs::create_dir(&bin).unwrap();
    std::fs::create_dir(bin.join("claude")).unwrap();
    Arc::get_mut(&mut app).unwrap().exe = bin.join("acom");
    {
        let st = app.lock();
        st.db
            .execute(
                "UPDATE projects SET path=?1 WHERE id=1",
                [app.home.to_string_lossy()],
            )
            .unwrap();
        st.db
            .execute_batch(
                "CREATE TRIGGER fail_activity BEFORE INSERT ON activity
                BEGIN SELECT RAISE(ABORT,'injected logging failure'); END;",
            )
            .unwrap();
    }
    let (tid, _) = app
        .new_thread(0, Some(1), "delivery", &["1".into()], true, &[])
        .unwrap();
    let (mid, not_woken) = app.post(0, tid, "saved exactly once").unwrap();
    assert_eq!(not_woken.len(), 1);
    assert!(not_woken[0].1.contains("couldn't start"));
    assert_eq!(
        app.thread(tid).unwrap()["messages"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        app.message_for(mid, Some(1)).unwrap()["outside_membership"],
        false
    );
    assert_eq!(app.inbox(1, "new").unwrap()[0]["id"], mid);
    assert_eq!(app.lock().agent(1).unwrap().state, "idle");
    assert!(app.lock().procs.is_empty());
}

#[test]
fn a_postcommit_recipient_status_error_cannot_turn_a_saved_send_into_a_failure() {
    let app = app_with_two_projects();
    app.lock()
        .db
        .execute(
            "UPDATE agents SET state='closed',wake_why=x'00' WHERE id=1",
            [],
        )
        .unwrap();
    let (tid, _) = app
        .new_thread(0, Some(1), "delivery", &["1".into()], true, &[])
        .unwrap();
    let (mid, not_woken) = app.post(0, tid, "saved once").unwrap();
    assert!(
        not_woken
            .iter()
            .any(|(id, reason)| *id == 1 && reason.contains("message saved"))
    );
    assert_eq!(
        app.lock()
            .db
            .query_row(
                "SELECT count(*) FROM messages WHERE thread_id=?1",
                [tid],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        1
    );
    assert_eq!(app.message_for(mid, Some(1)).unwrap()["text"], "saved once");
}

#[test]
fn negative_history_agent_filter_is_rejected() {
    let app = app_with_two_projects();
    let mut q = history_query();
    q.agent = Some(-1);
    assert_eq!(app.history(Some(1), None, q).unwrap_err().0, 400);
}

#[test]
fn coordination_is_nonzero_and_survives_removal_of_pending_thread() {
    let app = app_with_two_projects();
    assert_eq!(app.lock().coordination_summary(1, true).unwrap(), "");
    app.lock().set_state(1, "working").unwrap();
    let (tid, _) = app
        .new_thread(0, Some(1), "worker", &[], false, &["working".into()])
        .unwrap();
    let (mid, _) = app.post(0, tid, "pending task").unwrap();
    let first = app.lock().coordination_summary(1, true).unwrap();
    assert!(first.contains("threads 1; joined 1; pending 1"));
    assert!(!first.contains("locks 0"));
    assert_eq!(app.lock().coordination_summary(1, false).unwrap(), "");
    app.lock().set_state(1, "idle").unwrap();
    let second = app.lock().coordination_summary(1, false).unwrap();
    assert!(second.contains("left 1; pending 1"));
    assert!(!second.contains("threads 0"));
    assert_eq!(app.inbox(1, "new").unwrap()[0]["id"], mid);
    app.set_marks(1, &[mid], "handled").unwrap();
    assert!(app.inbox(1, "new").unwrap().is_empty());
    assert_eq!(
        app.message_for(mid, Some(1)).unwrap()["outside_membership"],
        false
    );
}

#[test]
fn history_pages_bound_bytes_without_skipping_large_events_or_changing_marks() {
    let app = app_with_two_projects();
    let text = "☃".repeat(10000);
    app.set_status(1, &text).unwrap();
    let page = app
        .history(
            Some(1),
            None,
            HistoryQuery {
                agent: Some(1),
                max_bytes: 512,
                ..history_query()
            },
        )
        .unwrap();
    assert!(page.to_string().len() <= 512);
    assert_eq!(page["events"][0]["truncated"], true);
    let id = page["events"][0]["id"].as_i64().unwrap();
    assert_eq!(
        app.history_event(Some(1), id, None).unwrap()["details"]["to"],
        text
    );
    assert!(app.history_event(Some(2), id, None).is_err());
    let next = app
        .history(
            Some(1),
            None,
            HistoryQuery {
                agent: Some(1),
                before: Some(id),
                ..history_query()
            },
        )
        .unwrap();
    assert!(
        next["events"]
            .as_array()
            .unwrap()
            .iter()
            .all(|e| e["id"].as_i64().unwrap() < id)
    );
    let unchanged = app
        .history(
            Some(1),
            None,
            HistoryQuery {
                agent: Some(1),
                kind: Some("agent.status".into()),
                ..history_query()
            },
        )
        .unwrap();
    app.set_status(1, &text).unwrap();
    assert_eq!(
        app.history(
            Some(1),
            None,
            HistoryQuery {
                agent: Some(1),
                kind: Some("agent.status".into()),
                ..history_query()
            }
        )
        .unwrap(),
        unchanged
    );
}

#[test]
fn removing_an_agentless_project_removes_its_thread_records_atomically() {
    let app = app_with_two_projects();
    let project = app.add_project(app.home.to_str().unwrap(), "user").unwrap()["id"]
        .as_i64()
        .unwrap();
    let (tid, _) = app
        .new_thread(
            0,
            Some(project),
            "empty team",
            &[],
            true,
            &["active".into()],
        )
        .unwrap();
    app.post(0, tid, "note").unwrap();
    app.lock()
        .db
        .execute(
            "INSERT INTO thread_exclusions(thread_id,agent_id) VALUES(?1,999)",
            [tid],
        )
        .unwrap();
    app.new_lock(project, "schema", "purpose").unwrap();
    app.remove_project(project, "user").unwrap();
    assert!(app.thread(tid).is_err());
    assert!(
        app.history(Some(project), None, history_query()).unwrap()["events"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let st = app.lock();
    for table in [
        "members",
        "member_intervals",
        "user_reads",
        "thread_filters",
        "thread_access",
        "closed_threads",
        "thread_owners",
        "thread_exclusions",
        "messages",
    ] {
        assert!(
            rows(
                &st.db,
                &format!("SELECT * FROM {table} WHERE thread_id=?1"),
                [tid]
            )
            .unwrap()
            .is_empty()
        );
    }
    assert!(
        rows(&st.db, "SELECT * FROM locks WHERE project=?1", [project])
            .unwrap()
            .is_empty()
    );
}

#[test]
fn agent_facets_search_and_pages_share_complete_project_scope() {
    let app = app_with_two_projects();
    let mut seeded = vec![(1, "idle")];
    {
        let mut st = app.lock();
        st.atomic(|st| {
                for id in 3..=102 {
                    let state = STATES[(id % 7) as usize];
                    let task = if id == 37 {format!("{} ÄäDeepNeedle", "x".repeat(900))} else {"regular task".into()};
                    st.db.execute("INSERT INTO agents(id,project,name,task,harness,model,effort,state,launched_by,launched_at) VALUES(?1,1,?2,?3,'codex','gpt-6-sol','medium',?4,0,0)", params![id,format!("Worker {id}"),task,state])?;
                    seeded.push((id, state));
                }
                st.db.execute("INSERT INTO agent_starts(agent_id,predecessor) VALUES(3,1)", [])?;
                st.db.execute("UPDATE agents SET wake_queued_at=1 WHERE id=8", [])?;
                Ok(())
            }).unwrap();
        st.stopping_agents.insert(4);
    }
    let active = |state: &str| matches!(state, "working" | "idle");
    let attention =
        |id: i64, state: &str| matches!(state, "paused" | "crashed") || [3, 4, 8].contains(&id);
    let finished = |state: &str| matches!(state, "done" | "closed" | "replaced");
    let mut expected = json!({"all":101,"active":seeded.iter().filter(|(_,s)| active(s)).count(),"attention":seeded.iter().filter(|(id,s)| attention(*id,s)).count(),"finished":seeded.iter().filter(|(_,s)| finished(s)).count()});
    for state in STATES {
        expected[state] = json!(seeded.iter().filter(|(_, s)| *s == state).count());
    }
    let mut seen = Vec::new();
    let mut q = PageQuery {
        limit: 3,
        max_bytes: 512,
        ..PageQuery::default()
    };
    loop {
        let page = app
            .filtered_agents_page(
                Some(1),
                AgentFilter {
                    category: "attention",
                    ..AgentFilter::default()
                },
                q.clone(),
            )
            .unwrap();
        assert!(page.to_string().len() <= 512);
        assert_eq!(page["counts"], expected);
        assert_eq!(page["project_total"], 101);
        assert_eq!(page["total"], expected["attention"]);
        assert!(page["event_cursor"].as_i64().is_some());
        for item in page["items"].as_array().unwrap() {
            seen.push(item["id"].as_i64().unwrap());
        }
        if page["has_more"] != true {
            break;
        }
        q.before = page["next_before"].as_i64();
        q.through = page["through"].as_i64();
        q.revision = page["revision"].as_str().map(str::to_string);
    }
    let wanted: Vec<_> = seeded
        .iter()
        .rev()
        .filter(|(id, s)| attention(*id, s))
        .map(|(id, _)| *id)
        .collect();
    assert_eq!(seen, wanted);
    let found = app
        .filtered_agents_page(
            Some(1),
            AgentFilter {
                search: "  ÄÄdeepNEEDLE ",
                ..AgentFilter::default()
            },
            PageQuery::default(),
        )
        .unwrap();
    assert_eq!(found["counts"]["all"], 1);
    assert_eq!(found["items"][0]["id"], 37);
    assert!(
        !found["items"][0]["task_preview"]
            .as_str()
            .unwrap()
            .contains("Needle")
    );
    let overview = app.overview(Some(1), None).unwrap();
    assert_eq!(overview["agent_counts"], expected);
    assert_eq!(
        overview["pause_eligible"],
        1 + seeded
            .iter()
            .filter(|(_, s)| active(s) || *s == "done")
            .count()
    );
    assert_eq!(
        overview["resume_eligible"],
        seeded.iter().filter(|(_, s)| *s == "paused").count()
    );
    assert!(
        app.filtered_agents_page(
            Some(1),
            AgentFilter {
                category: "unknown",
                ..AgentFilter::default()
            },
            PageQuery::default()
        )
        .is_err()
    );
    assert!(
        app.filtered_agents_page(
            Some(1),
            AgentFilter {
                search: &"x".repeat(4097),
                ..AgentFilter::default()
            },
            PageQuery::default()
        )
        .is_err()
    );
}

#[test]
fn field_queries_share_exact_filters_counts_and_semantic_cursors() {
    let app = app_with_two_projects();
    {
        let st = app.lock();
        for (id, project, group, harness, model, effort, state, reason, task) in [
            (
                3,
                1,
                Some("Security review"),
                "codex",
                "custom:model",
                "high",
                "paused",
                Some("limit"),
                "reentrancy",
            ),
            (
                4,
                1,
                Some("Security review"),
                "codex",
                "custom:model",
                "high",
                "crashed",
                None,
                "REENTRANCY",
            ),
            (
                5,
                1,
                Some("Security review"),
                "claude",
                "custom:model",
                "high",
                "paused",
                Some("user"),
                "reentrancy",
            ),
            (
                6,
                1,
                Some("other"),
                "codex",
                "custom:model",
                "high",
                "paused",
                Some("limit"),
                "Security review reentrancy",
            ),
            (
                7,
                1,
                Some("Security review"),
                "codex",
                "other",
                "high",
                "paused",
                Some("limit"),
                "reentrancy",
            ),
            (
                8,
                1,
                Some("Security review"),
                "codex",
                "custom:model",
                "low",
                "paused",
                Some("limit"),
                "reentrancy",
            ),
            (
                9,
                2,
                Some("Security review"),
                "codex",
                "custom:model",
                "high",
                "paused",
                Some("limit"),
                "reentrancy",
            ),
            (
                10,
                1,
                None,
                "codex",
                "empty",
                "high",
                "idle",
                None,
                "ungrouped",
            ),
            (
                11,
                1,
                Some(""),
                "codex",
                "empty",
                "high",
                "idle",
                None,
                "ungrouped",
            ),
        ] {
            st.db.execute("INSERT INTO agents(id,project,name,grp,task,harness,model,effort,state,pause_reason,launched_by,launched_at) VALUES(?1,?2,'Worker',?3,?4,?5,?6,?7,?8,?9,0,0)", params![id,project,group,task,harness,model,effort,state,reason]).unwrap();
        }
    }
    let before = app.lock().db.total_changes();
    let filter = AgentFilter {
        search: "group:\"Security review\" provider:codex model:\"custom:model\" effort:high state:paused,crashed reentrancy",
        ..AgentFilter::default()
    };
    let first = app
        .filtered_agents_page(
            Some(1),
            filter,
            PageQuery {
                limit: 1,
                max_bytes: 512,
                ..PageQuery::default()
            },
        )
        .unwrap();
    assert_eq!(first["total"], 2);
    assert_eq!(
        first["counts"],
        json!({"all":2,"active":0,"attention":2,"finished":0,"working":0,"idle":0,"paused":1,"crashed":1,"done":0,"closed":0,"replaced":0})
    );
    assert_eq!(first["items"][0]["id"], 4);
    let next_query = PageQuery {
        before: first["next_before"].as_i64(),
        through: first["through"].as_i64(),
        revision: first["revision"].as_str().map(str::to_owned),
        max_bytes: 512,
        ..PageQuery::default()
    };
    let equivalent = AgentFilter {
        group: Some("Security review"),
        provider: Some("codex"),
        model: Some("custom:model"),
        effort: Some("high"),
        search: "REENTRANCY state:crashed,paused,paused",
        ..AgentFilter::default()
    };
    let second = app
        .filtered_agents_page(Some(1), equivalent, next_query.clone())
        .unwrap();
    assert_eq!(second["items"][0]["id"], 3);
    assert_eq!(second["has_more"], false);
    assert_eq!(
        app.filtered_agents_page(
            Some(1),
            AgentFilter {
                effort: Some("low"),
                ..equivalent
            },
            next_query
        )
        .unwrap_err()
        .0,
        409
    );
    let ungrouped = app
        .filtered_agents_page(
            Some(1),
            AgentFilter {
                search: "group:\"\" model:empty",
                ..AgentFilter::default()
            },
            PageQuery::default(),
        )
        .unwrap();
    assert_eq!(ungrouped["total"], 2);
    let narrowed = app
        .filtered_agents_page(
            Some(1),
            AgentFilter {
                search: "state:crashed,paused pause_reason:limit",
                ..AgentFilter::default()
            },
            PageQuery::default(),
        )
        .unwrap();
    assert!(
        narrowed["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|item| item["state"] == "paused" && item["pause_reason"] == "limit")
    );
    for search in ["group:bad group:other", "state:idle pause_reason:limit"] {
        assert_eq!(
            app.filtered_agents_page(
                Some(1),
                AgentFilter {
                    search,
                    ..AgentFilter::default()
                },
                PageQuery::default()
            )
            .unwrap()["total"],
            0
        );
        assert_eq!(app.lock().db.total_changes(), before);
    }
    for search in ["provider:bad", "unknown_field:x", "group:"] {
        assert_eq!(
            app.filtered_agents_page(
                Some(1),
                AgentFilter {
                    search,
                    ..AgentFilter::default()
                },
                PageQuery::default()
            )
            .unwrap_err()
            .0,
            400
        );
        assert_eq!(app.lock().db.total_changes(), before);
    }
    assert_eq!(
        app.overview(Some(1), None).unwrap()["agent_counts"]["all"],
        9
    );
    assert_eq!(app.lock().db.total_changes(), before);
}

#[test]
fn bare_query_terms_match_individual_metadata_fields_not_effort_or_boundaries() {
    let app = app_with_two_projects();
    app.lock().db.execute("UPDATE agents SET name='Boundary', task='different task', model='custom:model', grp='ÄÄ crew', effort='ultra' WHERE id=1", []).unwrap();
    for (search, total) in [
        ("boundary crew", 1),
        ("ÄÄ DIFFERENT", 1),
        ("ultra", 0),
        ("effort:ultra", 1),
        ("\"Boundary 1\"", 0),
        ("\"custom:model\"", 1),
        ("\"crew different\"", 0),
        ("group:\"ÄÄ crew\"", 1),
        ("group:\"ää crew\"", 0),
    ] {
        let result = app
            .filtered_agents_page(
                Some(1),
                AgentFilter {
                    search,
                    ..AgentFilter::default()
                },
                PageQuery::default(),
            )
            .unwrap();
        assert_eq!(result["total"], total, "{search}");
    }
}

#[test]
fn boolean_agent_queries_handle_null_reasons_contradictions_and_scalar_scope() {
    let app = app_with_two_projects();
    {
        let st = app.lock();
        st.db.execute("UPDATE agents SET state='idle',grp='crew',task='OR (literal)',pause_reason='limit' WHERE id=1", []).unwrap();
        for (id, state, reason, group) in [
            (3, "paused", Some("limit"), Some("crew")),
            (4, "paused", Some("user"), Some("crew")),
            (5, "paused", None, None),
            (6, "crashed", Some("limit"), None),
            (7, "done", None, Some("other")),
        ] {
            st.db.execute("INSERT INTO agents(id,project,name,grp,task,harness,model,effort,state,pause_reason,launched_by,launched_at) VALUES(?1,1,'Worker',?2,'needle','codex','gpt-6-sol','medium',?3,?4,0,0)", params![id, group, state, reason]).unwrap();
        }
    }
    let before = app.lock().db.total_changes();
    for (search, expected) in [
        ("state:idle OR pause_reason:limit", vec![3, 1]),
        ("pause_reason:limit", vec![3]),
        ("NOT pause_reason:limit", vec![7, 6, 5, 4, 1]),
        ("state:paused NOT pause_reason:limit", vec![5, 4]),
        ("NOT group:crew", vec![7, 6, 5]),
        ("state:idle OR state:paused AND group:crew", vec![4, 3, 1]),
        ("(state:idle OR state:paused) NOT group:crew", vec![5]),
        ("state:idle state:paused", vec![]),
        ("group:crew AND group:other", vec![]),
        ("state:idle pause_reason:limit", vec![]),
        ("NOT (state:idle OR state:paused)", vec![7, 6]),
        ("NOT (state:paused OR NOT group:crew)", vec![1]),
        ("group:\"x') OR 1=1 --\"", vec![]),
        ("\"OR\" \"(literal)\"", vec![1]),
    ] {
        let page = app
            .filtered_agents_page(
                Some(1),
                AgentFilter {
                    search,
                    ..AgentFilter::default()
                },
                PageQuery::default(),
            )
            .unwrap();
        let ids: Vec<_> = page["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["id"].as_i64().unwrap())
            .collect();
        assert_eq!(ids, expected, "{search}");
        assert_eq!(page["total"], expected.len(), "{search}");
        assert_eq!(page["counts"]["all"], expected.len(), "{search}");
    }
    let page = app
        .filtered_agents_page(
            Some(1),
            AgentFilter {
                group: Some("crew"),
                search: "state:idle OR state:paused",
                ..AgentFilter::default()
            },
            PageQuery::default(),
        )
        .unwrap();
    assert_eq!(page["total"], 3, "scalar filter ANDs the entire OR");
    let page = app
        .filtered_agents_page(
            Some(1),
            AgentFilter {
                state: Some("idle"),
                pause_reason: Some("limit"),
                ..AgentFilter::default()
            },
            PageQuery::default(),
        )
        .unwrap();
    assert_eq!(
        page["total"], 0,
        "valid scalar contradiction is empty, not rejected"
    );
    for search in [
        format!("{}state:idle", "NOT ".repeat(32)),
        format!("{}state:idle{}", "(".repeat(32), ")".repeat(32)),
    ] {
        assert_eq!(
            app.filtered_agents_page(
                Some(1),
                AgentFilter {
                    search: &search,
                    ..AgentFilter::default()
                },
                PageQuery::default()
            )
            .unwrap()["total"],
            1
        );
    }
    assert_eq!(app.lock().db.total_changes(), before);
}

#[test]
fn structured_agent_filters_share_counts_pages_and_normalized_cursor_scope() {
    let app = app_with_two_projects();
    {
        let st = app.lock();
        for (id, project, state, reason, group, task) in [
            (3, 1, "paused", Some("user"), "crew", "needle"),
            (4, 1, "paused", Some("all"), "crew", "needle"),
            (5, 1, "paused", Some("limit"), "crew", "needle"),
            (6, 1, "paused", Some("restart"), "crew", "needle"),
            (7, 1, "working", None, "crew", "needle"),
            (8, 1, "paused", Some("user"), "other", "needle"),
            (9, 1, "paused", Some("user"), "crew", "different task"),
            (10, 2, "paused", Some("limit"), "crew", "needle"),
        ] {
            st.db.execute("INSERT INTO agents(id,project,name,grp,task,harness,model,effort,state,pause_reason,launched_by,launched_at) VALUES(?1,?2,'Worker',?3,?4,'codex','gpt-6-sol','medium',?5,?6,0,0)", params![id, project, group, task, state, reason]).unwrap();
        }
        for id in 11..=34 {
            let reason = if id % 2 == 0 { "user" } else { "all" };
            st.db.execute("INSERT INTO agents(id,project,name,grp,task,harness,model,effort,state,pause_reason,launched_by,launched_at) VALUES(?1,1,'Worker','crew','needle','codex','gpt-6-sol','medium','paused',?2,0,0)", params![id, reason]).unwrap();
        }
    }
    let before = app.lock().db.total_changes();
    let filter = AgentFilter {
        group: Some("crew"),
        search: " NEEDLE ",
        pause_reason: Some("manual"),
        ..AgentFilter::default()
    };
    let mut query = PageQuery {
        limit: 3,
        max_bytes: 512,
        ..PageQuery::default()
    };
    let first = app
        .filtered_agents_page(Some(1), filter, query.clone())
        .unwrap();
    let explicit = app
        .filtered_agents_page(
            Some(1),
            AgentFilter {
                state: Some("paused"),
                ..filter
            },
            query.clone(),
        )
        .unwrap();
    assert_eq!(
        first, explicit,
        "an implied paused state has the same cursor scope"
    );
    let expected_counts = json!({"all":26,"active":0,"attention":26,"finished":0,"working":0,"idle":0,"paused":26,"crashed":0,"done":0,"closed":0,"replaced":0});
    let mut ids = Vec::new();
    loop {
        let page = app
            .filtered_agents_page(Some(1), filter, query.clone())
            .unwrap();
        assert!(page.to_string().len() <= 512);
        assert_eq!(page["total"], 26);
        assert_eq!(page["counts"], expected_counts);
        assert_eq!(page["project_total"], 32);
        ids.extend(
            page["items"]
                .as_array()
                .unwrap()
                .iter()
                .map(|row| row["id"].as_i64().unwrap()),
        );
        if page["has_more"] != true {
            break;
        }
        query.before = page["next_before"].as_i64();
        query.through = page["through"].as_i64();
        query.revision = page["revision"].as_str().map(str::to_owned);
    }
    let expected: Vec<_> = (11..=34).rev().chain([4, 3]).collect();
    assert_eq!(
        ids, expected,
        "no missing or duplicated matching agents across pages"
    );
    let active = app
        .filtered_agents_page(
            Some(1),
            AgentFilter {
                category: "active",
                ..filter
            },
            PageQuery::default(),
        )
        .unwrap();
    assert_eq!(active["total"], 0);
    assert_eq!(
        active["counts"], expected_counts,
        "category selection does not narrow facet counts"
    );
    let limits = app
        .filtered_agents_page(
            Some(1),
            AgentFilter {
                pause_reason: Some("limit"),
                ..AgentFilter::default()
            },
            PageQuery::default(),
        )
        .unwrap();
    assert_eq!(limits["total"], 1);
    assert_eq!(limits["items"][0]["id"], 5);
    let restart = app
        .filtered_agents_page(
            Some(1),
            AgentFilter {
                pause_reason: Some("restart"),
                ..AgentFilter::default()
            },
            PageQuery::default(),
        )
        .unwrap();
    assert_eq!(restart["items"][0]["id"], 6);
    for changed in [
        AgentFilter {
            pause_reason: Some("limit"),
            ..filter
        },
        AgentFilter {
            pause_reason: None,
            ..filter
        },
        AgentFilter {
            state: Some("idle"),
            pause_reason: None,
            ..filter
        },
    ] {
        assert_eq!(
            app.filtered_agents_page(
                Some(1),
                changed,
                PageQuery {
                    before: first["next_before"].as_i64(),
                    through: first["through"].as_i64(),
                    revision: first["revision"].as_str().map(str::to_owned),
                    ..PageQuery::default()
                }
            )
            .unwrap_err()
            .0,
            409
        );
    }
    let overview = app.overview(Some(1), None).unwrap();
    assert_eq!(overview["agent_counts"]["all"], 32);
    assert_eq!(overview["project_actions"]["resume_eligible"], 30);
    assert_eq!(overview["resume_eligible"], 31);
    assert_eq!(app.lock().db.total_changes(), before);
}

#[test]
fn invalid_structured_agent_filters_reject_without_changes() {
    let app = app_with_two_projects();
    let before = app.lock().db.total_changes();
    for filter in [
        AgentFilter {
            state: Some(""),
            ..AgentFilter::default()
        },
        AgentFilter {
            state: Some("Paused"),
            ..AgentFilter::default()
        },
        AgentFilter {
            state: Some("active"),
            ..AgentFilter::default()
        },
        AgentFilter {
            pause_reason: Some(""),
            ..AgentFilter::default()
        },
        AgentFilter {
            pause_reason: Some("user"),
            ..AgentFilter::default()
        },
        AgentFilter {
            pause_reason: Some("all"),
            ..AgentFilter::default()
        },
        AgentFilter {
            pause_reason: Some(" limit "),
            ..AgentFilter::default()
        },
    ] {
        let error = app
            .filtered_agents_page(Some(1), filter, PageQuery::default())
            .unwrap_err();
        assert_eq!(error.0, 400, "{filter:?}: {error:?}");
        assert!(error.1.contains("must be"), "{error:?}");
        assert_eq!(app.lock().db.total_changes(), before);
    }
}

#[test]
fn agent_filter_cursors_and_runtime_counts_invalidate_without_row_writes() {
    let app = app_with_two_projects();
    app.lock()
        .db
        .execute("UPDATE agents SET state='closed' WHERE id=1", [])
        .unwrap();
    let page = app
        .filtered_agents_page(Some(1), AgentFilter::default(), PageQuery::default())
        .unwrap();
    let revision = page["revision"].as_str().unwrap().to_string();
    for (category, search) in [("active", ""), ("all", "other")] {
        assert_eq!(
            app.filtered_agents_page(
                Some(1),
                AgentFilter {
                    category,
                    search,
                    ..AgentFilter::default()
                },
                PageQuery {
                    revision: Some(revision.clone()),
                    before: Some(2),
                    ..PageQuery::default()
                }
            )
            .unwrap_err()
            .0,
            409
        );
    }
    let old_overview = app.overview(Some(1), None).unwrap();
    app.lock().stopping_agents.insert(1);
    let fresh = app
        .filtered_agents_page(
            Some(1),
            AgentFilter::default(),
            PageQuery {
                since: Some(revision),
                ..PageQuery::default()
            },
        )
        .unwrap();
    assert_ne!(fresh["unchanged"], true);
    assert_eq!(fresh["counts"]["attention"], 1);
    assert_eq!(fresh["items"][0]["stopping"], true);
    let overview = app
        .overview(Some(1), old_overview["revision"].as_str())
        .unwrap();
    assert_ne!(overview["unchanged"], true);
    assert_eq!(overview["agent_counts"]["attention"], 1);
    app.lock()
        .db
        .execute(
            "UPDATE agents SET state='paused',pause_reason='user' WHERE id=2",
            [],
        )
        .unwrap();
    let overview = app.overview(Some(1), None).unwrap();
    assert_eq!(
        overview["resume_eligible"], 1,
        "bulk counts include the other project"
    );
    assert_eq!(overview["agent_counts"]["all"], 1);
}

#[test]
fn current_membership_history_and_config_survive_restart() {
    let app = app_with_two_projects();
    app.lock()
        .db
        .execute("UPDATE agents SET state='paused'", [])
        .unwrap();
    let config = app
        .add_config("Example", Settings::default(), "user")
        .unwrap();
    app.set_project_config(1, Some(config), None, "user")
        .unwrap();
    let (thread, _) = app
        .new_thread(0, Some(1), "Current history", &["1".into()], true, &[])
        .unwrap();
    let (message, _) = app.post(0, thread, "Retained message").unwrap();
    app.set_marks(1, &[message], "handled").unwrap();
    let before = app.message_for(message, Some(1)).unwrap();
    assert_eq!(before["outside_membership"], false);
    assert!(before.get("membership_unknown").is_none());
    let home = app.home.clone();
    drop(app);
    let app = App::open(home, "http://127.0.0.1:0".into()).unwrap();
    assert_eq!(app.message_for(message, Some(1)).unwrap(), before);
    assert_eq!(app.project_view(1).unwrap()["config"], config);
    assert_eq!(app.config_view(config).unwrap()["name"], "Example");
}
