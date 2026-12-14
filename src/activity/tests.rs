use super::*;
use std::fs;

struct Fixture {
    home: PathBuf,
    capture: Capture,
}
impl Fixture {
    fn new() -> Self {
        let home =
            std::env::temp_dir().join(format!("acom-activity-{}", crate::harness::new_uuid()));
        fs::create_dir_all(home.join("logs")).unwrap();
        Self {
            home,
            capture: Capture::default(),
        }
    }
    fn write(&self, source: u8, at: i64, s: impl AsRef<[u8]>) -> bool {
        self.capture
            .write(&self.home, 1, source, s.as_ref(), at)
            .unwrap()
    }
    fn event(&self, source: u8, at: i64, v: Value) {
        self.write(source, at, v.to_string());
    }
    fn path(&self) -> PathBuf {
        path(&self.home, 1)
    }
    fn page(&self, before: Option<i64>, after: Option<i64>, limit: usize, bytes: usize) -> Value {
        self.capture.flush(1).unwrap();
        page(&self.path(), before, after, limit, bytes, true, None).unwrap()
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.home);
    }
}
#[test]
fn activity_writer_uses_delete_extra() {
    let f = Fixture::new();
    f.write(CODEX, 1, "output");
    let writer = f.capture.writers.lock().unwrap().get(&1).unwrap().clone();
    let writer = writer.lock().unwrap();
    let journal: String = writer
        .db
        .query_row("PRAGMA journal_mode", [], |r| r.get(0))
        .unwrap();
    let sync: i64 = writer
        .db
        .query_row("PRAGMA synchronous", [], |r| r.get(0))
        .unwrap();
    assert_eq!(journal, "delete");
    assert_eq!(sync, 3);
}
#[test]
fn finish_retries_transient_failures_and_releases_writer_after_final_error() {
    let mut calls = 0;
    retry_flush(|| {
        calls += 1;
        if calls < 3 {
            Err(fail("transient commit failure"))
        } else {
            Ok(())
        }
    })
    .unwrap();
    assert_eq!(calls, 3);

    let f = Fixture::new();
    f.write(
        CODEX,
        1,
        r#"{"type":"item.completed","item":{"type":"agent_message","text":"durable reply"}}"#,
    );
    let writer = f.capture.writers.lock().unwrap().get(&1).unwrap().clone();
    writer
        .lock()
        .unwrap()
        .db
        .execute_batch("PRAGMA query_only=ON")
        .unwrap();
    let released = Arc::downgrade(&writer);
    drop(writer);
    assert!(f.capture.finish(1).is_err());
    assert!(!f.capture.writers.lock().unwrap().contains_key(&1));
    assert!(released.upgrade().is_none());
    fs::rename(f.path(), f.home.join("logs/old.activity")).unwrap();
    f.write(CODEX, 2, "new session output");
    f.capture.finish(1).unwrap();
    let mut output = Vec::new();
    export_stdout(&f.path(), &mut output).unwrap();
    assert_eq!(output, b"new session output\n");
    validate_snapshot(&f.path()).unwrap();
}
#[test]
fn finishing_one_writer_does_not_block_other_agent_capture() {
    let f = Fixture::new();
    f.write(CODEX, 1, "first agent output");
    let writer = f.capture.writers.lock().unwrap().get(&1).unwrap().clone();
    let guard = writer.lock().unwrap();
    std::thread::scope(|scope| {
        let capture = &f.capture;
        let home = &f.home;
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let finishing = scope.spawn(move || {
            started_tx.send(()).unwrap();
            capture.finish(1)
        });
        started_rx.recv().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        let (captured_tx, captured_rx) = std::sync::mpsc::channel();
        let capturing = scope.spawn(move || {
            captured_tx
                .send(capture.write(home, 2, CODEX, b"other agent output", 2))
                .unwrap();
        });
        let progressed = captured_rx.recv_timeout(std::time::Duration::from_secs(1));
        drop(guard);
        finishing.join().unwrap().unwrap();
        capturing.join().unwrap();
        assert!(progressed.unwrap().is_ok());
    });
    f.capture.finish(2).unwrap();
    let mut output = Vec::new();
    export_stdout(&path(&f.home, 2), &mut output).unwrap();
    assert_eq!(output, b"other agent output\n");
}
#[test]
fn new_activity_uses_small_pages_and_existing_pages_remain_readable() {
    let fresh = Fixture::new();
    fresh.write(
        CODEX,
        1,
        r#"{"type":"item.completed","item":{"type":"agent_message","text":"fresh"}}"#,
    );
    fresh.capture.finish(1).unwrap();
    let db = Connection::open(fresh.path()).unwrap();
    assert_eq!(
        db.query_row("PRAGMA page_size", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        2048
    );
    validate_snapshot(&fresh.path()).unwrap();

    let old = Fixture::new();
    let db = Connection::open(old.path()).unwrap();
    db.execute_batch("PRAGMA page_size=4096").unwrap();
    db.execute_batch(SCHEMA).unwrap();
    drop(db);
    old.write(
        CODEX,
        1,
        r#"{"type":"item.completed","item":{"type":"agent_message","text":"old"}}"#,
    );
    old.capture.finish(1).unwrap();
    let db = Connection::open(old.path()).unwrap();
    assert_eq!(
        db.query_row("PRAGMA page_size", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        4096
    );
    validate_snapshot(&old.path()).unwrap();
    let page = old.page(None, None, 2, 2048);
    assert_eq!(page["items"][0]["title"], "old");
}
#[test]
fn captures_raw_bytes_once_and_reclassifies_even_unrecognized_records() {
    let f = Fixture::new();
    f.write(START, 1, "1");
    assert!(f.write(CLAUDE, 2, "{\"type\":\"future.incoming\"}\r"));
    assert!(!f.write(CLAUDE, 2, b"malformed\xff"));
    f.event(
        SIDE,
        3,
        json!({"type":"event_msg","payload":{"type":"error","message":"captured side diagnostic"}}),
    );
    f.write(CODEX.to_ascii_lowercase(), 4, b"unterminated");
    f.write(END, 5, "ended");
    f.capture.finish(1).unwrap();
    let mut out = vec![];
    export_stdout(&f.path(), &mut out).unwrap();
    assert_eq!(
        &out,
        b"{\"type\":\"future.incoming\"}\r\nmalformed\xff\nunterminated"
    );
    let counts = coverage(&f.path()).unwrap();
    assert!(
        counts
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["event"] == "claude/future.incoming" && e["unknown"] == 1)
    );
    validate_snapshot(&f.path()).unwrap();
    let db = Connection::open(f.path()).unwrap();
    db.execute_batch("CREATE TRIGGER unexpected AFTER INSERT ON entries BEGIN SELECT 1; END;")
        .unwrap();
    assert!(validate_snapshot(&f.path()).is_err());
}

#[test]
fn partial_lines_of_large_events_cross_frames_and_expand_without_missing_bytes() {
    let f = Fixture::new();
    // Include escaped chars, four-byte characters and byte boundaries inside the native literal.
    let body = "ab\n\"\t\\🦀".repeat(20000);
    f.event(CLAUDE,2,json!({"type":"assistant","message":{"content":[{"type":"text","text":body},{"type":"tool_use","name":"Bash","id":"t","input":{"command":"pwd"}}]}}));
    let page = f.page(None, None, 2, 2048);
    validate_snapshot(&f.path()).unwrap();
    let msg = &page["items"][0];
    assert_eq!(msg["kind"], "message");
    assert_eq!(page["items"][1]["kind"], "tool");
    let id = msg["id"].as_i64().unwrap();
    let revision = msg["revision"].as_i64();
    let mut acc = String::new();
    loop {
        let p = detail(&f.path(), id, acc.len() as i64, revision, 16000, None).unwrap();
        assert!(p.to_string().len() <= 16000);
        acc.push_str(p["text"].as_str().unwrap());
        assert_eq!(p["next_offset"], acc.len() as i64);
        if p["has_more"] == false {
            break;
        }
    }
    assert_eq!(acc, body);
    let (x, _) = body.char_indices().find(|(_, c)| *c == '🦀').unwrap();
    assert_eq!(
        detail(&f.path(), id, x as i64 + 1, revision, 1024, None)
            .unwrap_err()
            .0,
        400
    );
    assert_eq!(
        detail(&f.path(), id, 2, None, 1024, None).unwrap_err().0,
        400
    );
    f.write(CLAUDE,3,r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t","content":"\uD83E\uDD80 done"}]}}"#);
    let update = f.page(None, Some(page["next_after"].as_i64().unwrap()), 20, 2048);
    let tool = &update["items"][0];
    assert_eq!(tool["id"], page["items"][1]["id"]);
    assert_eq!(tool["phase"], "completed");
    let id = tool["id"].as_i64().unwrap();
    assert_eq!(
        detail(
            &f.path(),
            id,
            0,
            page["items"][1]["revision"].as_i64(),
            1024,
            None
        )
        .unwrap_err()
        .0,
        409
    );
    let more = detail(&f.path(), id, 0, None, 2048, None).unwrap();
    assert_eq!(more["text"], "{\"command\":\"pwd\"}\n🦀 done");
}
#[test]
fn paging_is_bounded_while_new_events_and_updates_arrive() {
    let f = Fixture::new();
    for i in 0..33 {
        f.event(CODEX,i,json!({"type":"item.completed","item":{"id":i.to_string(),"type":"agent_message","text":format!("{i}: {}", "\u{0001}".repeat(99))}}))
    }
    let last = f.page(None, None, 3, 3500);
    let horizon = last["latest_revision"].as_i64().unwrap();
    assert!(last["has_more"] == true);
    f.event(
        CODEX,
        40,
        json!({"type":"item.completed","item":{"id":"new","type":"agent_message","text":"new"}}),
    );
    let mut ids = last["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["id"].as_i64().unwrap())
        .collect::<Vec<_>>();
    let mut before = last["next_before"].as_i64();
    loop {
        let prev = f.page(before, None, 5, 512);
        assert!(prev.to_string().len() <= 512);
        assert_eq!(prev["items"].as_array().unwrap().len(), 1);
        ids.push(prev["items"][0]["id"].as_i64().unwrap());
        before = prev["next_before"].as_i64();
        if prev["has_more"] == false {
            break;
        }
    }
    ids.sort();
    assert_eq!(ids, (1..=horizon).collect::<Vec<_>>());
    let newer = f.page(None, Some(horizon), 5, 512);
    assert_eq!(newer["items"].as_array().unwrap().len(), 1);
    assert_eq!(newer["items"][0]["title"], "new");
}
#[test]
fn background_state_distinguishes_finished_reply_from_finished_process_and_missing_tasks() {
    let f = Fixture::new();
    f.write(START, 1, "20");
    f.event(CLAUDE,2,json!({"type":"system","subtype":"task_started","is_backgrounded":true,"task_id":"worker","description":"Watch files"}));
    f.event(
        CLAUDE,
        3,
        json!({"type":"result","is_error":false,"duration_ms":3190,"stop_reason":"end_turn"}),
    );
    let latest = f.page(None, None, 40, 8000);
    assert_eq!(latest["summary"]["reply_finished"], true);
    assert_eq!(latest["summary"]["background_task_count"], 1);
    assert_eq!(latest["summary"]["background_tasks"][0]["id"], "worker");
    assert_eq!(
        page(&f.path(), None, None, 40, 2000, false, None).unwrap()["summary"]["background_task_count"],
        0
    );
    f.event(
        CLAUDE,
        4,
        json!({"type":"system","subtype":"background_tasks_changed","tasks":[]}),
    );
    let after = f.page(None, latest["next_after"].as_i64(), 40, 2000);
    assert_eq!(after["items"][0]["id"], latest["items"][1]["id"]);
    assert_eq!(after["items"][0]["phase"], "ended");
    f.write(END, 5, "ended");
    f.capture.finish(1).unwrap();
    let finished = f.page(None, None, 40, 16000);
    assert_eq!(finished["summary"]["reply_finished"], false);
    f.write(START, 7, "21");
    assert_eq!(
        f.page(None, None, 40, 16000)["summary"]["background_task_count"],
        0
    );
}
#[test]
fn hide_reasoning_content_and_separate_lifecycle_from_untrusted_text() {
    let f = Fixture::new();
    f.write(START, 1, "1");
    for s in [
        r#"{"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":"sensitive text"}}}"#,
        r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"sensitive text"}}}"#,
        r#"{"type":"stream_event","event":{"type":"content_block_stop","index":0}}"#,
        r#"{"type":"assistant","parent_tool_use_id":"nested","message":{"content":[{"type":"text","text":"sensitive text"}]}}"#,
        r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Bash: just a message"}]}}"#,
    ] {
        f.write(CLAUDE, 2, s);
    }
    f.event(CODEX,3,json!({"type":"item.completed","item":{"id":"r","type":"reasoning","text":"sensitive text"}}));
    let data = f.page(None, None, 100, 16000);
    assert!(!data.to_string().contains("sensitive text"));
    let items = data["items"].as_array().unwrap();
    assert_eq!(items.len(), 4);
    assert!(
        items
            .iter()
            .any(|e| e["kind"] == "message" && e["title"] == "Bash: just a message")
    );
    for r in items.iter().filter(|e| e["kind"] == "thinking") {
        assert_eq!(r["has_detail"], false);
        assert_eq!(r["phase"], "completed");
        assert_eq!(
            detail(&f.path(), r["id"].as_i64().unwrap(), 0, None, 1000, None).unwrap()["text"],
            ""
        );
    }
}
#[test]
fn oversized_imported_frames_are_rejected_before_decompression() {
    let f = Fixture::new();
    f.event(
        CODEX,
        1,
        json!({"type":"item.completed","item":{"type":"agent_message","text":"valid"}}),
    );
    f.capture.finish(1).unwrap();
    let db = Connection::open(f.path()).unwrap();
    db.execute_batch("PRAGMA ignore_check_constraints=ON")
        .unwrap();
    db.execute("UPDATE frames SET data=zeroblob(?)", [FRAME as i64 + 2049])
        .unwrap();
    assert!(validate_snapshot(&f.path()).is_err());
    assert!(coverage(&f.path()).is_err());
    assert_eq!(detail(&f.path(), 1, 0, None, 512, None).unwrap_err().0, 500);
}
#[test]
fn generation_pins_reopened_capture_even_when_entry_ids_repeat() {
    let f = Fixture::new();
    f.event(
        CODEX,
        1,
        json!({"type":"item.completed","item":{"type":"agent_message","text":"first"}}),
    );
    let first = f.page(None, None, 3, 4096);
    let generation = first["generation"].as_str().unwrap();
    let id = first["items"][0]["id"].as_i64().unwrap();
    f.capture.finish(1).unwrap();
    fs::remove_file(f.path()).unwrap();
    assert_eq!(
        page(&f.path(), None, Some(id), 3, 4096, false, Some(generation))
            .unwrap_err()
            .0,
        409
    );
    f.event(
        CODEX,
        2,
        json!({"type":"item.completed","item":{"type":"agent_message","text":"second"}}),
    );
    let next = f.page(None, None, 3, 4096);
    assert_eq!(next["items"][0]["id"], id);
    assert_ne!(next["generation"], first["generation"]);
    assert_eq!(
        page(&f.path(), Some(id), None, 3, 4096, false, Some(generation))
            .unwrap_err()
            .0,
        409
    );
    assert_eq!(
        detail(&f.path(), id, 0, None, 4096, Some(generation))
            .unwrap_err()
            .0,
        409
    );
}

#[test]
#[ignore = "compare compressed prompt storage with repeated vs one-time instructions"]
fn benchmark_repeated_guidance() {
    let guide = include_str!("../guide.md");
    let rule = &guide[..guide.char_indices().nth(512).unwrap().0];
    for (label, repeated) in [
        ("once", ""),
        ("recurring rule", rule),
        ("full guide", guide),
    ] {
        let f = Fixture::new();
        let mut raw = 0;
        for turn in 1..=256 {
            let at = turn * 10;
            let guidance = if turn == 1 { guide } else { repeated };
            let prompt = format!("Update {turn} for task {} at {at}\n{guidance}", turn % 27);
            raw += prompt.len();
            f.write(START, at, turn.to_string());
            f.event(
                INPUT,
                at + 1,
                json!({"title":"Turn prompt","body":prompt,"state":"written"}),
            );
            f.write(END, at + 2, "ended");
        }
        f.capture.finish(1).unwrap();
        eprintln!(
            "{label}: 256 turns, {raw} prompt bytes, {} activity database bytes",
            fs::metadata(f.path()).unwrap().len()
        );
    }
}

#[test]
#[ignore = "local synthetic activity storage and random-read benchmark"]
fn benchmark_stream_capture_and_late_page() {
    let f = Fixture::new();
    let mut raw = 0;
    let clock = std::time::Instant::now();
    f.write(START, 1, "1");
    for i in 0..20000 {
        let line=if i%37==0 {
                json!({"type":"assistant","message":{"content":[{"type":"text","text":format!("Synthetic message {i}. {}","Line of synthetic data. ".repeat(50))} ]}})
            }else{
                json!({"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":format!("chunk {i}")}}})
            }.to_string();
        raw += line.len() + 1;
        f.write(CLAUDE, 10 + i / 20, line);
    }
    f.write(END, 1500, "ended");
    f.capture.finish(1).unwrap();
    let wrote = clock.elapsed();
    let clock = std::time::Instant::now();
    let mut bytes = 0;
    for i in 1..101 {
        let p = page(&f.path(), Some(i * 5), None, 20, 16000, false, None).unwrap();
        bytes += p.to_string().len();
    }
    eprintln!(
        "20,000 frames, {raw} input bytes, {} activity database bytes, capture {wrote:?}; 100 historical page reads {:?} ({bytes} returned bytes)",
        fs::metadata(f.path()).unwrap().len(),
        clock.elapsed()
    );
}

#[test]
#[ignore = "synthetic activity database page size comparison"]
fn benchmark_activity_page_sizes() {
    use std::os::unix::fs::MetadataExt;
    for records in [1, 128] {
        for page_size in [1024, 2048, 4096] {
            let f = Fixture::new();
            let db = Connection::open(f.path()).unwrap();
            db.execute_batch(&format!("PRAGMA page_size={page_size}"))
                .unwrap();
            db.execute_batch(SCHEMA).unwrap();
            drop(db);
            let start = std::time::Instant::now();
            for i in 0..records {
                f.event(CODEX, i, json!({"type":"item.completed","item":{"id":i.to_string(),"type":"agent_message","text":format!("Synthetic reply {i}: {}", "some repeated text ".repeat(15))}}));
            }
            f.capture.finish(1).unwrap();
            let capture = start.elapsed();
            validate_snapshot(&f.path()).unwrap();
            let meta = fs::metadata(f.path()).unwrap();
            eprintln!(
                "activity {records} records, page {page_size}: file {} allocated {}, capture {capture:?}",
                meta.len(),
                meta.blocks() * 512
            );
        }
    }
}

#[test]
fn repeated_provider_messages_keep_separate_blocks_and_unknown_phases_remain_visible() {
    let f = Fixture::new();
    let message = json!({"type":"assistant","uuid":"one-event","message":{"content":[{"type":"text","text":"one"},{"type":"text","text":"two"}]}});
    f.event(CLAUDE, 1, message.clone());
    f.event(CLAUDE, 1, message);
    let new_delta = json!({"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"future_delta","value":"private payload"}}});
    f.event(CLAUDE, 2, new_delta.clone());
    f.event(CLAUDE, 3, new_delta);
    let items = f.page(None, None, 10, 4096)["items"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(items.len(), 3);
    assert_eq!(items[0]["title"], "one");
    assert_eq!(items[1]["title"], "two");
    assert!(
        items[2]["title"]
            .as_str()
            .unwrap()
            .contains("future_delta (2 events)")
    );
    assert!(
        coverage(&f.path())
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .any(
                |r| r["event"] == "claude/stream_event/content_block_delta/future_delta"
                    && r["unknown"] == 2
            )
    );
}

#[test]
fn offline_export_handles_split_headers_and_reports_oversized_records_in_coverage() {
    let f = Fixture::new();
    // Leave one byte of a second capture's header at the frame boundary.
    let first = " ".repeat(FRAME - 6);
    let mut writer = Writer::open(&f.path()).unwrap();
    writer.pending.push(Pending {
        source: CODEX,
        at: 1,
        line: first.as_bytes().to_owned(),
    });
    writer.pending.push(Pending {
        source: CODEX,
        at: 2,
        line: b"{}".to_vec(),
    });
    writer.flush().unwrap();
    let mut out = vec![];
    export_stdout(&f.path(), &mut out).unwrap();
    assert_eq!(out, format!("{first}\n{{}}\n").as_bytes());
    assert!(
        coverage_with_limit(&f.path(), 64)
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["event"] == "codex/oversized-record" && r["unknown"] == 1)
    );
}

#[test]
fn truncated_and_discontinuous_payloads_are_rejected_and_never_return_a_stuck_cursor() {
    let body = "a".repeat(PART * 2 + 17);
    for (corrupt, offset) in [
        ("DELETE FROM parts", 0),
        ("UPDATE payload SET size=size+1", body.len()),
        ("UPDATE payload SET size=size-1", body.len() - 3),
        ("UPDATE parts SET offset=offset+1 WHERE offset=8192", PART),
        (
            "UPDATE parts SET offset=offset-1 WHERE offset=8192",
            PART - 10,
        ),
    ] {
        let f = Fixture::new();
        f.event(
            CODEX,
            1,
            json!({"type":"item.completed","item":{"type":"agent_message","text":body}}),
        );
        f.capture.finish(1).unwrap();
        let db = Connection::open(f.path()).unwrap();
        db.execute_batch(corrupt).unwrap();
        assert!(validate_snapshot(&f.path()).is_err(), "{corrupt}");
        let problem = detail(&f.path(), 1, offset as i64, Some(1), 65536, None).unwrap_err();
        assert_eq!(problem.0, 500, "{corrupt}: {problem:?}");
    }
}

#[test]
fn every_supported_page_budget_delivers_or_preserves_the_next_entry() {
    let f = Fixture::new();
    f.event(
        CODEX,
        1,
        json!({"type":"item.completed","item":{"type":"agent_message","text":"x".repeat(240)}}),
    );
    f.event(
        CODEX,
        2,
        json!({"type":"item.completed","item":{"type":"agent_message","text":"later"}}),
    );
    for budget in 512..900 {
        let live = f.page(None, Some(0), 10, budget);
        assert!(live.to_string().len() <= budget);
        assert_eq!(live["items"][0]["id"], 1, "live budget {budget}: {live}");
        let older = f.page(Some(2), None, 10, budget);
        assert_eq!(
            older["items"][0]["id"], 1,
            "historical budget {budget}: {older}"
        );
    }
}

#[test]
fn unidentifiable_tasks_do_not_break_capture_or_retire_known_tasks() {
    let f = Fixture::new();
    f.write(START, 1, "1");
    f.event(
        CLAUDE,
        2,
        json!({"type":"system","subtype":"task_started","task_id":"known","is_backgrounded":true}),
    );
    f.event(
        CLAUDE,
        3,
        json!({"type":"system","subtype":"task_started","is_backgrounded":true}),
    );
    let before = f.page(None, None, 20, 8000);
    assert_eq!(before["summary"]["background_task_count"], 1);
    assert_eq!(
        before["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|i| i["kind"] == "task")
            .count(),
        2
    );
    f.event(
        CLAUDE,
        4,
        json!({"type":"system","subtype":"background_tasks_changed","tasks":[{},{"id":""}]}),
    );
    let partial = f.page(None, None, 20, 8000);
    assert_eq!(partial["summary"]["background_tasks"][0]["id"], "known");
    f.event(
        CLAUDE,
        5,
        json!({"type":"system","subtype":"background_tasks_changed","tasks":[]}),
    );
    assert_eq!(
        f.page(None, None, 20, 8000)["summary"]["background_task_count"],
        0
    );
}

#[test]
fn completed_tools_expand_both_inputs_and_output_even_without_a_start_event() {
    let f = Fixture::new();
    let command = format!("echo {}", "x".repeat(512));
    f.event(CODEX,1,json!({"type":"item.completed","item":{"type":"command_execution","id":"one","command":command,"aggregated_output":"shell output"}}));
    f.event(CODEX,2,json!({"type":"item.completed","item":{"type":"mcp_tool_call","id":"two","arguments":{"a":1},"result":{"ok":true}}}));
    f.capture.finish(1).unwrap();
    assert_eq!(
        detail(&f.path(), 1, 0, None, 16000, None).unwrap()["text"],
        format!("{command}\nshell output")
    );
    assert_eq!(
        detail(&f.path(), 2, 0, None, 16000, None).unwrap()["text"],
        "{\"a\":1}\n{\"ok\":true}"
    );
    validate_snapshot(&f.path()).unwrap();
}

#[test]
fn import_and_export_reject_broken_capture_framing() {
    let f = Fixture::new();
    f.event(
        CODEX,
        1,
        json!({"type":"item.completed","item":{"type":"agent_message","text":"x".repeat(FRAME*3)}}),
    );
    f.capture.finish(1).unwrap();
    let db = Connection::open(f.path()).unwrap();
    db.execute("DELETE FROM frames WHERE pos=?", [FRAME])
        .unwrap();
    assert!(export_stdout(&f.path(), &mut io::sink()).is_err());
    assert!(coverage(&f.path()).is_err());
    assert!(validate_snapshot(&f.path()).is_err());

    let f = Fixture::new();
    f.write(START, 1, "1");
    f.capture.finish(1).unwrap();
    let db = Connection::open(f.path()).unwrap();
    let invalid = b"invalid record header\n";
    db.execute(
        "UPDATE frames SET size=?,data=?",
        params![invalid.len(), compression::compress(invalid, 1).unwrap()],
    )
    .unwrap();
    assert!(validate_snapshot(&f.path()).is_err());
}

#[test]
fn terminal_and_retried_codex_errors_keep_their_reported_reasons() {
    let f = Fixture::new();
    f.write(START, 1, "1");
    f.event(
        CODEX,
        2,
        json!({"type":"error","message":"temporary interruption"}),
    );
    let diagnostic = f.page(None, None, 20, 4096);
    assert_eq!(diagnostic["items"][1]["phase"], "info");
    assert_eq!(diagnostic["summary"]["reply_finished"], false);
    f.event(
        CODEX,
        3,
        json!({"type":"turn.failed","error":"failure on stdout"}),
    );
    let failed = f.page(None, None, 20, 4096);
    assert_eq!(failed["items"][2]["title"], "failure on stdout");
    assert_eq!(failed["summary"]["reply_finished"], true);
    f.event(SIDE,4,json!({"type":"event_msg","payload":{"type":"task_complete","error":{"code":"test_code","message":"failure in native stream"}}}));
    f.event(SIDE,5,json!({"method":"model/rerouted","params":{"fromModel":"one","toModel":"two","reason":"provider reason"}}));
    let native = f.page(None, None, 20, 4096);
    assert_eq!(native["items"][3]["phase"], "failed");
    let native_error = detail(&f.path(), 4, 0, None, 4096, None).unwrap();
    let error: Value = serde_json::from_str(native_error["text"].as_str().unwrap()).unwrap();
    assert_eq!(
        error,
        json!({"code":"test_code","message":"failure in native stream"})
    );
    assert_eq!(
        native["items"][4]["title"],
        "Provider switched model: one → two"
    );
    assert_eq!(
        detail(&f.path(), 5, 0, None, 4096, None).unwrap()["text"],
        "provider reason"
    );
}

#[test]
fn indexing_sibling_blocks_returns_their_own_detail_and_releases_old_paths() {
    let blocks: Vec<_> = (0..50)
        .map(|index| json!({"text":format!("message {index}")}))
        .collect();
    let line = json!({"message":{"content":blocks}, "other":{"text":"last"}}).to_string();
    let mut parents = vec![];
    for index in 0..50 {
        let pointer = format!("/message/content/{index}/text");
        let raw = raw_pointer(&line, &pointer, &mut parents).unwrap();
        assert_eq!(raw, format!("\"message {index}\""));
        assert_eq!(parents.len(), 4);
    }
    assert_eq!(
        raw_pointer(&line, "/other/text", &mut parents),
        Some("\"last\"")
    );
    assert_eq!(parents.len(), 2);
}

#[test]
fn input_is_owner_only_and_never_exported_as_stdout() {
    let f = Fixture::new();
    let text = "guide 🪐\noriginal \"assignment\"";
    f.write(START, 1, "4");
    f.event(
        INPUT,
        2,
        json!({"title":"Turn prompt","body":text,"state":"written"}),
    );
    f.event(
        INPUT,
        3,
        json!({"title":"After compaction","body":"owner guidance","state":"returned"}),
    );
    let page = f.page(None, None, 10, 4096);
    let row = &page["items"][1];
    assert_eq!(row["kind"], "input");
    assert_eq!(row["turn"], 4);
    assert!(!page.to_string().contains("assignment"));
    let id = row["id"].as_i64().unwrap();
    assert_eq!(
        detail_for(&f.path(), id, 0, None, 4096, None, false)
            .unwrap_err()
            .0,
        403
    );
    assert_eq!(
        detail(&f.path(), id, 0, None, 4096, None).unwrap()["text"],
        text
    );
    let mut raw = vec![];
    export_stdout(&f.path(), &mut raw).unwrap();
    assert!(raw.is_empty());
    validate_snapshot(&f.path()).unwrap();
}
