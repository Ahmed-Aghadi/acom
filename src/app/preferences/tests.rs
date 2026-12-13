use super::*;

struct Fixture(Option<Arc<App>>);

impl Fixture {
    fn new() -> Self {
        let home = std::env::temp_dir().join(format!("preferences-{}", crate::harness::new_uuid()));
        let app = App::open(home, "http://127.0.0.1:0".into()).unwrap();
        app.lock().db.execute_batch(
            "INSERT INTO projects(id,path,name,created_at) VALUES
               (1,'/example-a','example a',0),(2,'/example-b','example b',0);
             INSERT INTO agents(id,project,name,task,harness,model,effort,state,launched_by,launched_at) VALUES
               (1,1,'editor','fixture','codex','example','low','working',0,0),
               (2,1,'helper','fixture','codex','example','low','working',1,0),
               (3,1,'peer','fixture','codex','example','low','working',0,0),
               (4,2,'foreign','fixture','codex','example','low','working',0,0);
             INSERT INTO threads VALUES(10,1,'sample',0,0),(11,1,'another',0,0),(12,2,'foreign',0,0);",
        ).unwrap();
        Self(Some(app))
    }

    fn app(&self) -> &App {
        self.0.as_deref().unwrap()
    }

    fn grants(&self, id: i64, grants: Value) {
        self.app()
            .set_permissions(id, serde_json::from_value(grants).unwrap(), "user")
            .unwrap();
    }

    fn update(&self, id: i64, by: i64, patch: Value) -> R<Value> {
        let current = self.app().preferences(id, by)?;
        self.app()
            .set_preferences(id, by, current["version"].as_str().unwrap(), &patch, false)
    }

    fn change_counts(&self) -> (i64, i64) {
        self.app()
            .lock()
            .db
            .query_row(
                "SELECT (SELECT count(*) FROM events WHERE kind='agent.preference'),
                    (SELECT count(*) FROM notices WHERE text LIKE '%changed your preferences%')",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let app = self.0.take().unwrap();
        let home = app.home.clone();
        drop(app);
        std::fs::remove_dir_all(home).unwrap();
    }
}

fn guidance(occasions: &[&str], text: &str) -> Value {
    json!({"occasions":occasions, "text":text})
}

fn status<T>(result: R<T>) -> Option<u16> {
    result.err().map(|Fail(code, _)| code)
}

fn allowed(grants: &[Value], kind: &str, old: Option<Value>, new: Option<Value>) -> bool {
    let old = old.map(|value| Preference::decode(kind, &value).unwrap());
    let new = new.map(|value| Preference::decode(kind, &value).unwrap());
    let grants: Vec<_> = grants.iter().map(|grant| Some(grant.clone())).collect();
    limits::check_change(&grants, old.as_ref(), new.as_ref()).is_ok()
}

#[test]
fn limits_distinguish_omission_null_empty_and_wrong_kind() {
    let fixture = Fixture::new();
    let st = fixture.app().lock();
    for valid in [
        json!({}),
        json!({"occasions":[],"templates":[],"allow_clear":false}),
        json!({"occasions":["wake","compact"],"max_bytes":64,"templates":["Text","text"]}),
    ] {
        validate_limits(&st.db, 1, "self-guidance", &valid).unwrap();
    }
    for invalid in [
        Value::Null,
        json!([]),
        json!({"occasions":null}),
        json!({"occasions":["always"]}),
        json!({"occasions":["launch","launch"]}),
        json!({"max_bytes":0}),
        json!({"max_bytes":1.25}),
        json!({"max_bytes":4294967296u64}),
        json!({"max_bytes":null}),
        json!({"templates":null}),
        json!({"templates":["  "]}),
        json!({"templates":["same","same"]}),
        json!({"allow_clear":null}),
        json!({"allow_clear":"false"}),
        json!({"fields":[]}),
        json!({"other":true}),
    ] {
        assert_eq!(
            status(validate_limits(&st.db, 1, "self-guidance", &invalid)),
            Some(400),
            "{invalid}"
        );
    }

    for valid in [
        json!({"fields":[],"senders":[],"threads":[],"tags":[]}),
        json!({"fields":["senders","threads","tags","untagged"],"senders":[1,2],"threads":[10],"tags":["urgent"]}),
    ] {
        validate_limits(&st.db, 1, "initial-wake", &valid).unwrap();
    }
    for invalid in [
        json!({"fields":null}),
        json!({"fields":["untagged","untagged"]}),
        json!({"fields":["unknown"]}),
        json!({"senders":null}),
        json!({"senders":[0]}),
        json!({"senders":[1,1]}),
        json!({"senders":[4]}),
        json!({"threads":[10,10]}),
        json!({"threads":[12]}),
        json!({"tags":["#invalid"]}),
        json!({"tags":["same","same"]}),
        json!({"max_bytes":20}),
    ] {
        assert_eq!(
            status(validate_limits(&st.db, 1, "edit-wake", &invalid)),
            Some(400),
            "{invalid}"
        );
    }
    assert_eq!(
        status(validate_limits(&st.db, 1, "pause", &json!({}))),
        Some(400)
    );
}

#[test]
fn delegation_coverage_preserves_caps_allowlists_and_clear() {
    let parent = json!({"occasions":["wake","resume"],"max_bytes":30,"templates":["one","two"]});
    let child =
        json!({"occasions":["wake"],"max_bytes":15,"templates":["two"],"allow_clear":false});
    assert!(covers_limits(None, Some(&child)));
    assert!(covers_limits(Some(&json!({"allow_clear":true})), None));
    assert!(!covers_limits(Some(&child), None));
    assert!(covers_limits(Some(&parent), Some(&child)));
    for widening in [
        json!({"occasions":["wake"],"max_bytes":15}),
        json!({"occasions":["wake"],"max_bytes":31,"templates":["two"]}),
        json!({"occasions":["compact"],"max_bytes":15,"templates":["two"]}),
        json!({"occasions":["wake"],"max_bytes":15,"templates":["two"],"allow_clear":true}),
    ] {
        assert!(!covers_limits(Some(&parent), Some(&widening)), "{widening}");
    }

    let parent = json!({"fields":["threads","tags","untagged"],"threads":[10],"tags":["one","two"],"allow_clear":true});
    let narrower = json!({"fields":["threads"],"threads":[],"allow_clear":true});
    assert!(covers_limits(Some(&parent), Some(&narrower)));
    for widening in [
        json!({"fields":["threads"]}),
        json!({"fields":["threads"],"threads":[11]}),
        json!({"fields":["threads","senders"],"threads":[10]}),
        json!({"fields":["tags"]}),
    ] {
        assert!(!covers_limits(Some(&parent), Some(&widening)), "{widening}");
    }
}

#[test]
fn guidance_limits_cover_each_effect_and_require_a_single_grant() {
    let wake = guidance(&["wake"], "loud");
    let both = guidance(&["wake", "resume"], "loud");
    let limits = [
        json!({"occasions":["wake"],"templates":["loud","quiet"],"max_bytes":5,"allow_clear":true}),
    ];
    assert!(allowed(&limits, "guidance", None, Some(wake.clone())));
    assert!(allowed(&limits, "guidance", Some(wake.clone()), None));
    assert!(allowed(
        &limits,
        "guidance",
        Some(wake.clone()),
        Some(guidance(&["wake"], "quiet"))
    ));
    assert!(!allowed(
        &limits,
        "guidance",
        Some(wake.clone()),
        Some(guidance(&["wake"], "Quiet"))
    ));
    assert!(!allowed(
        &limits,
        "guidance",
        Some(both.clone()),
        Some(wake.clone())
    ));
    assert!(!allowed(&limits, "guidance", Some(both.clone()), None));
    assert!(!allowed(&limits, "guidance", None, Some(both.clone())));
    assert!(!allowed(
        &limits,
        "guidance",
        Some(guidance(&["wake"], "protected")),
        Some(wake)
    ));
    assert!(!allowed(
        &[
            limits[0].clone(),
            json!({"occasions":["resume"],"max_bytes":5})
        ],
        "guidance",
        None,
        Some(both),
    ));
    assert!(!allowed(
        &[json!({"max_bytes":3})],
        "guidance",
        None,
        Some(guidance(&["wake"], "éé")),
    ));
}

#[test]
fn wake_limits_protect_wildcards_untagged_defaults_and_existing_fields() {
    let tag_limit = json!({"fields":["tags"],"tags":["ping"]});
    let tagged = json!({"tags":["ping"]});
    let explicitly_untagged = json!({"tags":["ping"],"untagged":true});
    assert!(!allowed(
        std::slice::from_ref(&tag_limit),
        "wake",
        None,
        Some(tagged.clone())
    ));
    assert!(allowed(
        &[json!({"fields":["tags","untagged"],"tags":["ping"]})],
        "wake",
        None,
        Some(tagged.clone()),
    ));
    assert!(!allowed(
        &[json!({"fields":["tags","untagged"],"tags":["ping"],"allow_clear":true})],
        "wake",
        Some(tagged.clone()),
        None,
    ));
    assert!(!allowed(
        &[json!({"fields":["tags","untagged"],"tags":["ping"],"allow_clear":true})],
        "wake",
        Some(tagged.clone()),
        Some(json!({"tags":[]})),
    ));
    assert!(!allowed(
        &[tag_limit.clone(), json!({"fields":["untagged"]})],
        "wake",
        None,
        Some(tagged),
    ));
    assert!(allowed(
        &[tag_limit],
        "wake",
        Some(json!({"untagged":true})),
        Some(explicitly_untagged),
    ));
    let senders = [json!({"fields":["senders"],"senders":[1,2],"allow_clear":true})];
    assert!(allowed(
        &senders,
        "wake",
        None,
        Some(json!({"senders":[2]}))
    ));
    assert!(!allowed(
        &senders,
        "wake",
        Some(json!({"senders":[3],"threads":[10]})),
        Some(json!({"senders":[1],"threads":[10]})),
    ));
    assert!(!allowed(
        &senders,
        "wake",
        Some(json!({"senders":[1],"threads":[10]})),
        Some(json!({"senders":[2]})),
    ));
    assert!(allowed(
        &senders,
        "wake",
        Some(json!({"senders":[1],"threads":[10,11]})),
        Some(json!({"senders":[2],"threads":[11,10]})),
    ));
}

#[test]
fn self_edit_uses_current_grants_and_version_without_notifying() {
    let fixture = Fixture::new();
    let app = fixture.app();
    let patch = json!({"guidance":guidance(&["wake"], "note")});
    assert_eq!(
        app.preferences(2, 2).unwrap()["visible"],
        json!(["wake", "guidance"])
    );
    assert_eq!(status(fixture.update(2, 2, patch.clone())), Some(403));
    fixture.grants(2, json!([
        {"action":"self-guidance","scope":"self","states":["working"],"limits":{"occasions":["wake"]}},
        {"action":"self-wake","scope":"self","states":["working"],"limits":{"fields":["senders"],"senders":[1]}}
    ]));
    let version = app.preferences(2, 2).unwrap()["version"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        status(app.set_preferences(2, 2, &version, &patch, true)),
        Some(403)
    );
    let saved = fixture.update(2, 2, patch.clone()).unwrap();
    assert_eq!(saved["guidance"]["author"], 2);
    assert_eq!(fixture.change_counts(), (1, 0));
    assert_eq!(
        status(app.set_preferences(2, 2, &version, &patch, false)),
        Some(409)
    );
    let both = json!({"guidance":guidance(&["wake"], "changed"),"wake":{"senders":[3]}});
    assert_eq!(status(fixture.update(2, 2, both)), Some(403));
    assert_eq!(app.preferences(2, 2).unwrap(), saved);
    assert_eq!(fixture.change_counts(), (1, 0));
    fixture
        .update(2, 2, json!({"wake":{"senders":[1]}}))
        .unwrap();

    for state in ["idle", "paused", "done", "closed", "crashed", "replaced"] {
        app.lock().set_state(2, state).unwrap();
        assert_eq!(
            status(fixture.update(2, 2, patch.clone())),
            Some(if state == "replaced" { 409 } else { 403 })
        );
    }
    app.lock().set_state(2, "working").unwrap();
    app.lock().stopping_agents.insert(2);
    assert_eq!(status(fixture.update(2, 2, patch.clone())), Some(403));
    app.lock().stopping_agents.remove(&2);
    app.lock()
        .db
        .execute("UPDATE agents SET done_req=1 WHERE id=2", [])
        .unwrap();
    assert_eq!(status(fixture.update(2, 2, patch)), Some(403));
    assert_eq!(fixture.change_counts(), (2, 0));
}

#[test]
fn peer_edits_retain_visibility_and_owner_control() {
    let fixture = Fixture::new();
    let app = fixture.app();
    fixture.grants(1, json!([
        {"action":"initial-guidance","scope":"launched","states":["idle"],"limits":{"templates":["initial"]}},
        {"action":"edit-guidance","scope":"launched","states":["working"]},
        {"action":"edit-wake","scope":"launched","states":["working"]}
    ]));
    fixture.grants(
        2,
        json!([
            {"action":"self-guidance","scope":"self","states":["working"]},
            {"action":"self-wake","scope":"self","states":["working"]}
        ]),
    );
    let initial = json!({"guidance":guidance(&["launch"], "initial")});
    {
        let st = app.lock();
        st.set_state(1, "idle").unwrap();
        st.set_state(2, "idle").unwrap();
        assert_eq!(
            status(apply(&st, 2, 1, &json!({"guidance":null}), true, false)),
            Some(400)
        );
        assert_eq!(status(apply(&st, 2, 3, &initial, true, false)), Some(403));
        assert_eq!(
            status(apply(
                &st,
                2,
                1,
                &json!({"guidance":guidance(&["launch"],"wrong")}),
                true,
                false
            )),
            Some(403)
        );
        apply(&st, 2, 1, &initial, true, false).unwrap();
        assert_eq!(status(snapshot(&st, &st.agent(2).unwrap(), 1)), Some(403));
        st.set_state(1, "working").unwrap();
        st.set_state(2, "working").unwrap();
    }

    assert_eq!(app.preferences(2, 1).unwrap()["guidance"]["author"], 1);
    assert_eq!(status(app.preferences(2, 3)), Some(403));
    assert_eq!(status(app.preferences(4, 1)), Some(403));
    let same = fixture.update(2, 2, initial).unwrap();
    assert_eq!(same["guidance"]["author"], 1);
    let self_patch = json!({"guidance":guidance(&["wake"], "self")});
    let saved = fixture.update(2, 2, self_patch.clone()).unwrap();
    assert_eq!(saved["guidance"]["author"], 2);
    let peer = fixture
        .update(2, 1, json!({"guidance":guidance(&["wake"], "peer")}))
        .unwrap();
    assert_eq!(peer["guidance"]["author"], 1);
    assert_eq!(fixture.change_counts(), (3, 1));
    fixture
        .update(2, 0, json!({"guidance":guidance(&["wake"], "owner")}))
        .unwrap();
    assert_eq!(status(fixture.update(2, 2, self_patch)), Some(403));
    assert_eq!(app.preferences(2, 1).unwrap()["visible"], json!(["wake"]));
    assert_eq!(app.preferences(2, 2).unwrap()["guidance"]["author"], 0);

    let wake = json!({"wake":{"senders":[1]}});
    fixture.update(2, 2, wake.clone()).unwrap();
    let rule = app.wake_rule(1, "", None).unwrap();
    app.wake_rule(
        1,
        "",
        Some((rule["version"].as_str().unwrap(), &json!({"senders":[3]}))),
    )
    .unwrap();
    assert_eq!(status(fixture.update(2, 2, wake.clone())), Some(403));
    assert_eq!(status(fixture.update(2, 1, wake)), Some(403));
    assert_eq!(
        app.preferences(2, 2).unwrap()["effective_wake"]["source"],
        "Project"
    );
    fixture
        .update(2, 0, json!({"wake":{"senders":[2]}}))
        .unwrap();
    assert_eq!(
        app.preferences(2, 2).unwrap()["effective_wake"]["source"],
        "Owner · this agent"
    );
    assert_eq!(
        status(fixture.update(2, 2, json!({"wake":null}))),
        Some(403)
    );
}

#[test]
fn raised_and_removed_policy_caps_validate_independently_of_archive_and_transport() {
    let fixture = Fixture::new();
    let app = fixture.app();
    let patch = json!({"guidance":guidance(&["compact"], &"é".repeat(1100))});
    assert_eq!(status(fixture.update(2, 0, patch.clone())), Some(400));
    let mut settings = Settings::default();
    settings.preference_limits.guidance_bytes = Some(3000);
    settings.preference_limits.compact_bytes = Some(2100);
    let set = |settings: &Settings| {
        app.lock()
            .db
            .execute(
                "UPDATE projects SET custom=?1 WHERE id=1",
                [serde_json::to_string(settings).unwrap()],
            )
            .unwrap();
    };
    set(&settings);
    assert_eq!(status(fixture.update(2, 0, patch.clone())), Some(400));
    settings.preference_limits.compact_bytes = Some(2500);
    set(&settings);
    fixture.update(2, 0, patch.clone()).unwrap();
    set(&Settings::default());
    validate_archive(&app.lock().db).unwrap();
    assert!(
        app.compaction_guidance(2)
            .unwrap()
            .contains(&"é".repeat(1100))
    );
    settings.preference_limits.guidance_bytes = None;
    settings.preference_limits.compact_bytes = None;
    set(&settings);
    fixture
        .update(
            2,
            0,
            json!({"guidance":guidance(&["compact"], &"á".repeat(2000))}),
        )
        .unwrap();
    assert_eq!(
        status(fixture.update(2, 0, json!({"wake":{"untagged":null}}))),
        Some(400)
    );
    assert_eq!(
        status(fixture.update(2, 0, json!({"wake":{"tags":null}}))),
        Some(400)
    );

    let raw = String::from_utf8((0..=127).collect()).unwrap() + "é🧪";
    assert_eq!(
        encoded_text_bytes(&raw),
        serde_json::to_string(&raw).unwrap().len()
    );
    let st = app.lock();
    let above = "\0".repeat(MAX_ENCODED_GUIDANCE_BYTES / 6 + 1);
    let preference = Preference::Guidance(Guidance {
        occasions: vec![Occasion::Compact],
        text: above,
    });
    assert_eq!(status(preference.validate(&st.db, 1)), Some(400));
    st.db
        .execute(
            "UPDATE preferences SET body=?1 WHERE agent=2 AND kind='guidance'",
            [r#"{"occasions":["wake"],"text":"fixture","text":"duplicate"}"#],
        )
        .unwrap();
    assert_eq!(status(validate_archive(&st.db)), Some(400));
}

#[test]
fn wake_thread_visibility_and_legacy_untagged_default() {
    let fixture = Fixture::new();
    let app = fixture.app();
    fixture.grants(
        1,
        json!([
            {"action":"edit-wake","scope":"launched","states":["working"]}
        ]),
    );
    {
        let st = app.lock();
        st.db
            .execute_batch(
                "INSERT INTO thread_access VALUES(10,1,0);
             INSERT INTO members(thread_id,agent_id) VALUES(10,1);",
            )
            .unwrap();
    }
    let scoped = json!({"wake":{"threads":[10]}});
    assert_eq!(status(fixture.update(2, 1, scoped.clone())), Some(404));
    {
        let st = app.lock();
        st.db
            .execute("INSERT INTO members(thread_id,agent_id) VALUES(10,2)", [])
            .unwrap();
    }
    fixture.update(2, 1, scoped).unwrap();
    {
        let st = app.lock();
        st.db
            .execute(
                "UPDATE preferences SET body=?1 WHERE agent=2 AND kind='wake'",
                [r#"{"tags":["ping"],"untagged":null}"#],
            )
            .unwrap();
        validate_archive(&st.db).unwrap();
        route(&st, 10, 1, 1, &[], None).unwrap();
        route(&st, 10, 2, 1, &["ping".into()], None).unwrap();
        route(&st, 10, 3, 0, &[], None).unwrap();
        route(&st, 10, 4, 1, &[], Some(2)).unwrap();
        let quiet = rows(&st.db, "SELECT agent,message FROM quiet_messages", []).unwrap();
        assert_eq!(quiet, vec![json!({"agent":2,"message":1})]);
    }
    assert_eq!(
        status(fixture.update(2, 1, json!({"wake":{"untagged":null}}))),
        Some(400)
    );
    assert_eq!(status(fixture.update(2, 1, json!({"wake":[]}))), Some(400));
    fixture.update(2, 1, json!({"wake":null})).unwrap();
}

#[test]
fn maximum_escaped_preference_fits_compact_reply_with_other_guidance() {
    let fixture = Fixture::new();
    let app = fixture.app();
    let mut settings = Settings::default();
    settings.preference_limits.guidance_bytes = None;
    settings.preference_limits.compact_bytes = None;
    settings.prompts.compact = "\0".repeat(4000);
    app.lock()
        .db
        .execute(
            "UPDATE projects SET custom=?1 WHERE id=1",
            [serde_json::to_string(&settings).unwrap()],
        )
        .unwrap();
    let config = app.prompt_rules(1).unwrap();
    let rule = json!([{
        "occasions":["compact"],
        "audience":{"type":"agents","ids":[2]},
        "text":"\0".repeat(5498)
    }]);
    app.set_prompt_rules(
        1,
        config["version"].as_str().unwrap(),
        serde_json::from_value(rule).unwrap(),
    )
    .unwrap();
    fixture.grants(
        2,
        json!([{"action":"self-guidance","scope":"self","states":["working"]}]),
    );
    let escaped = MAX_ENCODED_GUIDANCE_BYTES - 2;
    let text = "\0".repeat(escaped / 6) + &"x".repeat(escaped % 6);
    let patch = json!({"guidance":guidance(&["compact"], &text)});
    let receipt = fixture.update(2, 2, patch).unwrap();
    assert!(serde_json::to_string(&receipt).unwrap().len() < MAX_GUIDANCE_POLICY_BYTES as usize);
    let composed = app.compaction_guidance(2).unwrap();
    assert!(composed.ends_with(&text));
    assert!(
        serde_json::to_string(&json!({"text":composed}))
            .unwrap()
            .len()
            < MAX_GUIDANCE_POLICY_BYTES as usize
    );
}
