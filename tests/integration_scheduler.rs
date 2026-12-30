use gemini_web_mcp::config::AppConfig;
use gemini_web_mcp::driver::MockBrowserDriver;
use gemini_web_mcp::models::{ConversationState, DriveOutputMode, SubtaskSpec};
use gemini_web_mcp::scheduler::Scheduler;
use gemini_web_mcp::state::AppStore;
use std::fs;
use std::sync::Arc;
use uuid::Uuid;

fn temp_cfg() -> AppConfig {
    let dir = std::env::temp_dir().join(format!("gwm-test-{}", Uuid::new_v4().simple()));
    let mut cfg = AppConfig::load_or_create(Some(dir)).unwrap();
    cfg.max_concurrency = 2;
    cfg.max_crash_retries = 1;
    cfg.drive.enabled = false;
    cfg
}

fn spec(id: &str, prompt: &str, keep: bool, deps: Vec<&str>) -> SubtaskSpec {
    SubtaskSpec {
        subtask_id: Some(id.into()),
        parent_task_id: Some("batch_1".into()),
        title: Some(format!("Task {id}")),
        prompt: prompt.into(),
        task_mode: Some("task".into()),
        model: None,
        skills: Vec::new(),
        keep_context: Some(keep),
        auto_delete_on_collect: None,
        humanize_mode: None,
        typing_preset: None,
        drive_output: Some(DriveOutputMode::Off),
        drive_folder_id: None,
        expected_output_format: None,
        attachments: Vec::new(),
        attach_dirs: Vec::new(),
        strict_attachments: None,
        depends_on: deps.into_iter().map(String::from).collect(),
        priority: 0,
        timeout_secs: Some(20),
        inject_upstream_outputs: true,
        upstream_mode: gemini_web_mcp::models::UpstreamMode::Summary,
        wait: false,
        wait_timeout_secs: None,
    }
}

#[test]
fn parallel_dag_harvest_and_agent_delete_policy() {
    let cfg = temp_cfg();
    let dir = cfg.data_dir.clone();
    let store = AppStore::new(cfg, "mock").unwrap();
    let mock = MockBrowserDriver::new();
    let sched = Scheduler::new(store.clone(), Arc::new(mock.clone()));
    sched.start();

    let recs = sched
        .enqueue_batch(
            Some("batch_1".into()),
            vec![
                spec("root_del", "Draft part A", false, vec![]),
                spec("root_keep", "Draft part B", true, vec![]),
                spec("child", "Synthesize A and B", false, vec!["root_del", "root_keep"]),
            ],
        )
        .unwrap();
    assert_eq!(recs.len(), 3);

    let done = sched.wait_for_batch("batch_1", 10);
    sched.stop();

    let r_del = done.iter().find(|c| c.subtask_id == "root_del").unwrap();
    let r_keep = done.iter().find(|c| c.subtask_id == "root_keep").unwrap();
    let r_child = done.iter().find(|c| c.subtask_id == "child").unwrap();

    // Non-kept chats are durably saved and then deleted remotely to prevent browser crashes!
    assert_eq!(r_del.state, ConversationState::Deleted);
    assert!(r_del.deleted_remote);
    assert!(r_del.artifact_path.as_ref().unwrap().exists());
    assert!(r_del.artifact_sha256.is_some());

    // Kept chat stays active with intact URL and is NOT deleted!
    assert_eq!(r_keep.state, ConversationState::KeptActive);
    assert!(!r_keep.deleted_remote);
    assert!(r_keep.gemini_url.contains("/app/mockchat"));

    // Child waited for both upstreams, received injected outputs, completed & auto-deleted!
    assert_eq!(r_child.state, ConversationState::Deleted);
    assert!(r_child.sent_prompt.contains("[Upstream root_del"));
    assert!(r_child.sent_prompt.contains("[Upstream root_keep"));

    // Follow-up works inside the kept conversation reusing its context.
    let after_fu = sched
        .enqueue_followup(&r_keep.conv_id, "Expand point 2".into(), None, Some(true), None, None, None, Vec::new(), Vec::new())
        .unwrap();
    let fu_done = sched.wait_for_conversation(&after_fu.conv_id, 10).unwrap();
    assert_eq!(fu_done.state, ConversationState::KeptActive);
    assert_eq!(fu_done.turns.len(), 2);

    // Follow-up on an already deleted conversation must fail cleanly.
    assert!(sched
        .enqueue_followup(&r_del.conv_id, "Should fail".into(), None, None, None, None, None, Vec::new(), Vec::new())
        .is_err());

    // Agent explicitly flips policy & deletes the kept chat.
    let flipped = sched.set_context_policy(&r_keep.conv_id, false, Some(true)).unwrap();
    assert!(!flipped.keep_context);
    let deleted = sched.delete_conversation(&r_keep.conv_id, false, false).unwrap();
    assert_eq!(deleted.state, ConversationState::Deleted);
    assert!(deleted.deleted_remote);
    assert_eq!(mock.deleted_remote_ids().len(), 3);
    assert_eq!(mock.open_tab_count(), 0);

    let _ = fs::remove_dir_all(dir);
}

#[test]
fn dag_cycle_is_rejected() {
    let cfg = temp_cfg();
    let dir = cfg.data_dir.clone();
    let store = AppStore::new(cfg, "mock").unwrap();
    let sched = Scheduler::new(store, Arc::new(MockBrowserDriver::new()));

    let err = sched.enqueue_batch(
        None,
        vec![
            spec("a", "Step A", false, vec!["b"]),
            spec("b", "Step B", false, vec!["a"]),
        ],
    );
    assert!(err.is_err());
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn crash_recovery_retries_and_delete_failure_is_honest() {
    let cfg = temp_cfg();
    let dir = cfg.data_dir.clone();
    let store = AppStore::new(cfg, "mock").unwrap();
    let mock = MockBrowserDriver::new();
    mock.set_delete_should_fail(true);
    let sched = Scheduler::new(store, Arc::new(mock.clone()));

    let rec = sched.enqueue_subtask(spec("crash_test", "Recover me", false, vec![])).unwrap();
    mock.fail_next_probe_for(&rec.conv_id);
    sched.start();

    let final_rec = sched.wait_for_conversation(&rec.conv_id, 10).unwrap();
    sched.stop();

    // First probe crashed, watchdog re-queued, second succeeded, and delete failure was reported honestly!
    assert_eq!(final_rec.crash_count, 1);
    assert_eq!(final_rec.retry_count, 1);
    assert_eq!(final_rec.state, ConversationState::Collected);
    assert!(!final_rec.deleted_remote);
    assert!(final_rec.delete_error.as_deref().unwrap_or("").contains("simulated delete UI failure"));
    assert!(final_rec.artifact_path.as_ref().unwrap().exists());

    let _ = fs::remove_dir_all(dir);
}

#[test]
fn auth_and_challenge_walls_pause_cleanly() {
    let cfg = temp_cfg();
    let dir = cfg.data_dir.clone();
    let store = AppStore::new(cfg, "mock").unwrap();
    let mock = MockBrowserDriver::new();
    mock.set_login_wall(true);
    let sched = Scheduler::new(store.clone(), Arc::new(mock.clone()));
    sched.start();

    let r1 = sched.enqueue_subtask(spec("auth1", "Need login", false, vec![])).unwrap();
    let d1 = sched.wait_for_conversation(&r1.conv_id, 5).unwrap();
    assert_eq!(d1.state, ConversationState::LoginRequired);

    mock.set_login_wall(false);
    mock.set_challenge_wall(true);
    let r2 = sched.enqueue_subtask(spec("auth2", "Need captcha", false, vec![])).unwrap();
    let d2 = sched.wait_for_conversation(&r2.conv_id, 5).unwrap();
    assert_eq!(d2.state, ConversationState::ChallengeRequired);

    mock.set_challenge_wall(false);
    mock.set_rate_limited(true);
    let r3 = sched.enqueue_subtask(spec("auth3", "Rate limited", false, vec![])).unwrap();
    let d3 = sched.wait_for_conversation(&r3.conv_id, 5).unwrap();
    assert_eq!(d3.state, ConversationState::RateLimited);

    sched.stop();
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn failed_upstream_propagates_to_blocked_child() {
    let cfg = temp_cfg();
    let dir = cfg.data_dir.clone();
    let store = AppStore::new(cfg, "mock").unwrap();
    let mock = MockBrowserDriver::new();
    let sched = Scheduler::new(store, Arc::new(mock));

    let recs = sched
        .enqueue_batch(
            Some("fail_batch".into()),
            vec![
                spec("parent", "Will fail", false, vec![]),
                spec("child", "Blocked", false, vec!["parent"]),
            ],
        )
        .unwrap();
    let parent_id = recs[0].conv_id.clone();
    sched
        .store()
        .update_conversation(&parent_id, |c| {
            c.state = ConversationState::Failed;
            c.error = Some("forced error".into());
        })
        .unwrap();
    sched.tick();

    let child = sched.store().get_conversation(&recs[1].conv_id).unwrap();
    assert_eq!(child.state, ConversationState::Failed);
    assert!(child.error.unwrap_or_default().contains("parent"));

    let _ = fs::remove_dir_all(dir);
}

#[test]
fn duplicate_subtask_id_in_batch_is_rejected() {
    let cfg = temp_cfg();
    let dir = cfg.data_dir.clone();
    let store = AppStore::new(cfg, "mock").unwrap();
    let sched = Scheduler::new(store, Arc::new(MockBrowserDriver::new()));

    let err = sched.enqueue_batch(
        None,
        vec![
            spec("dup", "First", false, vec![]),
            spec("dup", "Second", false, vec![]),
        ],
    );
    assert!(err.is_err());
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn delete_reopens_closed_tab_and_preserves_kept_active_on_failure() {
    use gemini_web_mcp::driver::BrowserDriver;
    let cfg = temp_cfg();
    let dir = cfg.data_dir.clone();
    let store = AppStore::new(cfg, "mock").unwrap();
    let mock = MockBrowserDriver::new();
    let sched = Scheduler::new(store, Arc::new(mock.clone()));
    sched.start();

    let rec = sched.enqueue_subtask(spec("keep_del", "Keep me first", true, vec![])).unwrap();
    let done = sched.wait_for_conversation(&rec.conv_id, 5).unwrap();
    assert_eq!(done.state, ConversationState::KeptActive);

    // Simulate daemon restart / closed tab.
    mock.close_tab(&rec.conv_id).unwrap();
    assert_eq!(mock.open_tab_count(), 0);

    // Failing delete must preserve KeptActive state (not overwrite to Collected).
    mock.set_delete_should_fail(true);
    assert!(sched.delete_conversation(&rec.conv_id, false, false).is_err());
    let after_fail = sched.store().get_conversation(&rec.conv_id).unwrap();
    assert_eq!(after_fail.state, ConversationState::KeptActive);
    assert!(after_fail.delete_error.is_some());

    // Now allow delete; scheduler should reopen the tab and succeed.
    mock.set_delete_should_fail(false);
    let after_ok = sched.delete_conversation(&rec.conv_id, false, false).unwrap();
    assert_eq!(after_ok.state, ConversationState::Deleted);
    assert!(after_ok.deleted_remote);
    assert!(after_ok.delete_error.is_none());

    sched.stop();
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn drive_url_auto_collected_via_webview_session() {
    use gemini_web_mcp::drive::WebViewDriveDownload;
    use gemini_web_mcp::models::DriveOutputMode;

    let mut cfg = temp_cfg();
    cfg.drive.enabled = true;
    cfg.drive.gdrive_bin = "nonexistent-gdrive-cli-should-not-be-needed".to_string();
    let dir = cfg.data_dir.clone();
    let store = AppStore::new(cfg, "mock").unwrap();
    let mock = MockBrowserDriver::new();
    mock.set_response_generator(|_, _, _| {
        "报告已导出到 Google 文档：https://docs.google.com/document/d/1WvDriveDocAbCdEfGh/edit".into()
    });
    mock.set_drive_fetch_handler(|url, _| {
        assert!(url.contains("1WvDriveDocAbCdEfGh"));
        Ok(WebViewDriveDownload {
            file_id: "1WvDriveDocAbCdEfGh".into(),
            title: "云端大报告".into(),
            mime_type: "text/markdown".into(),
            web_url: url.to_string(),
            export_format: Some("md".into()),
            ext: "md".into(),
            bytes: b"# Big Report\nWEBVIEW_DRIVE_OK".to_vec(),
        })
    });

    let sched = Scheduler::new(store, Arc::new(mock));
    sched.start();
    let mut s = spec("drv_wv", "Generate report in Drive", true, vec![]);
    s.drive_output = Some(DriveOutputMode::Force);
    let rec = sched.enqueue_subtask(s).unwrap();
    let done = sched.wait_for_conversation(&rec.conv_id, 5).unwrap();
    assert_eq!(done.state, ConversationState::KeptActive);
    let art = done.drive_artifact.expect("expected drive_artifact via WebView2 session");
    assert_eq!(art.file_id, "1WvDriveDocAbCdEfGh");
    assert!(art.local_path.is_file());
    let body = fs::read_to_string(&art.local_path).unwrap();
    assert!(body.contains("WEBVIEW_DRIVE_OK"));

    sched.stop();
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn attachments_paste_file_image_and_drive_end_to_end() {
    use gemini_web_mcp::drive::WebViewDriveDownload;
    use gemini_web_mcp::models::{AttachmentKind, AttachmentSpec};

    let cfg = temp_cfg();
    let dir = cfg.data_dir.clone();
    let txt_path = dir.join("notes.md");
    let png_path = dir.join("sample.png");
    fs::write(&txt_path, b"# Notes\nATTACH_MD_OK").unwrap();
    fs::write(&png_path, b"\x89PNG\r\n\x1a\nfake").unwrap();

    let store = AppStore::new(cfg, "mock").unwrap();
    let mock = MockBrowserDriver::new();
    mock.set_drive_fetch_handler(|url, _| {
        Ok(WebViewDriveDownload {
            file_id: "1DriveAttIdAbCdEf".into(),
            title: "云端附件".into(),
            mime_type: "text/markdown".into(),
            web_url: url.to_string(),
            export_format: Some("md".into()),
            ext: "md".into(),
            bytes: b"# Drive File".to_vec(),
        })
    });

    let sched = Scheduler::new(store, Arc::new(mock.clone()));
    sched.start();
    let mut s = spec("att_test", "Summarize all attachments", false, vec![]);
    s.attachments = vec![
        AttachmentSpec {
            kind: AttachmentKind::File,
            path: Some(txt_path),
            drive_url: None,
            filename: None,
            mime_type: None,
        },
        AttachmentSpec {
            kind: AttachmentKind::Image,
            path: Some(png_path),
            drive_url: None,
            filename: None,
            mime_type: None,
        },
        AttachmentSpec {
            kind: AttachmentKind::Drive,
            path: None,
            drive_url: Some("https://docs.google.com/document/d/1DriveAttIdAbCdEf/edit".into()),
            filename: None,
            mime_type: None,
        },
        AttachmentSpec {
            kind: AttachmentKind::DriveLink,
            path: None,
            drive_url: Some("https://drive.google.com/file/d/1OnlyLinkAbCdEfGh/view".into()),
            filename: None,
            mime_type: None,
        },
    ];
    let rec = sched.enqueue_subtask(s).unwrap();
    let done = sched.wait_for_conversation(&rec.conv_id, 5).unwrap();
    assert_eq!(done.attachment_results.len(), 4);
    assert!(done.attachment_results.iter().all(|r| r.ok));
    assert_eq!(done.attachment_results[0].method, "clipboard_paste");
    assert_eq!(done.attachment_results[1].method, "clipboard_paste");
    assert_eq!(done.attachment_results[2].method, "drive_fetch+clipboard_paste");
    assert_eq!(done.attachment_results[3].method, "drive_link");
    assert!(done.sent_prompt.contains("1OnlyLinkAbCdEfGh"));

    let pasted = mock.attached_files();
    assert_eq!(pasted.len(), 3);
    assert_eq!(pasted[0].1, "notes.md");
    assert_eq!(pasted[0].2, "text/markdown");
    assert_eq!(pasted[1].1, "sample.png");
    assert_eq!(pasted[1].2, "image/png");
    assert_eq!(pasted[2].1, "云端附件.md");

    sched.stop();
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn drive_link_from_dom_anchor_detected_and_skips_folder() {
    let mut cfg = temp_cfg();
    let dir = cfg.data_dir.clone();
    cfg.drive.enabled = true;
    let store = AppStore::new(cfg, "mock").unwrap();
    let mock = MockBrowserDriver::new();
    mock.set_response_generator(|_, _, _| "报告已生成，点击卡片查看即可。".to_string());
    mock.set_drive_links_generator(|_, _, _| {
        vec![
            "https://drive.google.com/drive/folders/1FolderSkipMe111".to_string(),
            "https://docs.google.com/document/d/1RealDocFromDom22/edit".to_string(),
        ]
    });
    mock.set_drive_fetch_handler(|url_or_id, _| {
        assert!(
            url_or_id.contains("1RealDocFromDom22"),
            "expected folder URL to be skipped, got {url_or_id}"
        );
        Ok(gemini_web_mcp::drive::WebViewDriveDownload {
            file_id: "1RealDocFromDom22".into(),
            title: "DOM隐藏链接报告".into(),
            mime_type: "text/markdown".into(),
            web_url: "https://docs.google.com/document/d/1RealDocFromDom22/edit".into(),
            export_format: Some("md".into()),
            ext: "md".into(),
            bytes: b"# DOM Link OK".to_vec(),
        })
    });
    let sched = Scheduler::new(store, Arc::new(mock));
    sched.start();

    let mut s = spec("dom_link_task", "生成报告并放云盘", false, vec![]);
    s.drive_output = Some(DriveOutputMode::Auto);
    let rec = sched.enqueue_subtask(s).unwrap();
    let done = sched.wait_for_conversation(&rec.conv_id, 5).unwrap();
    assert_eq!(done.detected_drive_urls.len(), 2);
    assert!(done.detected_drive_urls[0].contains("1FolderSkipMe111"));
    assert!(done.detected_drive_urls[1].contains("1RealDocFromDom22"));
    let dref = done.drive_artifact.expect("expected auto-collected Drive artifact from DOM anchor");
    assert_eq!(dref.file_id, "1RealDocFromDom22");
    assert_eq!(done.turns[0].detected_drive_urls.len(), 2);

    sched.stop();
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn cross_batch_dag_subtask_id_isolation_and_wall_propagation() {
    let cfg = temp_cfg();
    let dir = cfg.data_dir.clone();
    let store = AppStore::new(cfg, "mock").unwrap();
    let mock = MockBrowserDriver::new();
    mock.set_response_generator(|_cid, _turn, prompt| {
        if prompt.contains("BATCH_B_PARENT") {
            "BATCH_B_SECRET_OUTPUT".to_string()
        } else {
            format!("ECHO:{prompt}")
        }
    });
    let sched = Scheduler::new(store.clone(), Arc::new(mock));

    // Batch A: step1 failed previously.
    let mut a1 = spec("step1", "BATCH_A_PARENT", false, vec![]);
    a1.parent_task_id = Some("batch_A".into());
    let rec_a1 = sched.enqueue_subtask(a1).unwrap();
    store
        .update_conversation(&rec_a1.conv_id, |c| {
            c.state = ConversationState::Failed;
            c.latest_response = "STALE_BATCH_A_OUTPUT".into();
        })
        .unwrap();

    // Batch B: reuses subtask_id="step1" and "step2" depends_on=["step1"].
    // Must NOT be polluted by Batch A's failed "step1"!
    let mut b1 = spec("step1", "BATCH_B_PARENT", true, vec![]);
    b1.parent_task_id = Some("batch_B".into());
    let mut b2 = spec("step2", "use upstream", true, vec!["step1"]);
    b2.parent_task_id = Some("batch_B".into());
    sched.enqueue_batch(Some("batch_B".into()), vec![b1, b2]).unwrap();

    // Batch C: step1 hits ChallengeRequired -> step2 must propagate to Failed.
    let mut c1 = spec("step1", "BATCH_C_PARENT", false, vec![]);
    c1.parent_task_id = Some("batch_C".into());
    let rec_c1 = sched.enqueue_subtask(c1).unwrap();
    store
        .update_conversation(&rec_c1.conv_id, |c| {
            c.state = ConversationState::ChallengeRequired;
        })
        .unwrap();
    let mut c2 = spec("step2", "blocked on challenge", false, vec!["step1"]);
    c2.parent_task_id = Some("batch_C".into());
    let rec_c2 = sched.enqueue_subtask(c2).unwrap();

    sched.start();
    let batch_b = sched.wait_for_batch("batch_B", 10);
    let done_b2 = batch_b.iter().find(|c| c.subtask_id == "step2").unwrap();
    assert_eq!(done_b2.state, ConversationState::KeptActive);
    assert!(
        done_b2.sent_prompt.contains("BATCH_B_SECRET_OUTPUT"),
        "Batch B step2 should receive Batch B step1 output, got: {}",
        done_b2.sent_prompt
    );
    assert!(!done_b2.sent_prompt.contains("STALE_BATCH_A_OUTPUT"));

    let done_c2 = sched.wait_for_conversation(&rec_c2.conv_id, 5).unwrap();
    assert_eq!(done_c2.state, ConversationState::Failed);
    assert!(done_c2
        .error
        .as_deref()
        .unwrap_or("")
        .contains("ChallengeRequired"));

    sched.stop();
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn cancel_retry_strict_attachments_attach_dirs_and_upstream_modes() {
    let cfg = temp_cfg();
    let dir = cfg.data_dir.clone();
    let src_dir = dir.join("sample_pkg");
    fs::create_dir_all(&src_dir).unwrap();
    fs::write(src_dir.join("lib.rs"), "pub fn hello() -> i32 { 42 }\n").unwrap();

    let store = AppStore::new(cfg, "mock").unwrap();
    let mock = MockBrowserDriver::new();
    let sched = Scheduler::new(store.clone(), Arc::new(mock.clone()));

    // 1. strict_attachments=true fails before submit when file is missing.
    let mut s_strict = spec("strict_fail", "analyze missing file", true, vec![]);
    s_strict.strict_attachments = Some(true);
    s_strict.attachments.push(gemini_web_mcp::models::AttachmentSpec {
        kind: gemini_web_mcp::models::AttachmentKind::File,
        path: Some(dir.join("does_not_exist.rs")),
        drive_url: None,
        filename: None,
        mime_type: None,
    });
    let rec_strict = sched.enqueue_subtask(s_strict).unwrap();

    // 2. attach_dirs automatically packs directory into Markdown attachment.
    let mut s_dir = spec("dir_pack", "review crate", true, vec![]);
    s_dir.attach_dirs.push(src_dir.clone());
    let rec_dir = sched.enqueue_subtask(s_dir).unwrap();

    // 3. upstream_mode = AttachArtifact attaches upstream artifact file to child.
    let mut s_child = spec("child_att", "consume upstream artifact", true, vec!["dir_pack"]);
    s_child.upstream_mode = gemini_web_mcp::models::UpstreamMode::AttachArtifact;
    let rec_child = sched.enqueue_subtask(s_child).unwrap();

    // 4. Cancel a waiting subtask cleanly.
    let s_cancel = spec("to_cancel", "wait on nonexistent", false, vec!["never_done"]);
    let rec_cancel = sched.enqueue_subtask(s_cancel).unwrap();
    let cancelled = sched.cancel_conversation(&rec_cancel.conv_id).unwrap();
    assert_eq!(cancelled.state, ConversationState::Cancelled);
    assert!(cancelled.state.is_terminal());

    sched.start();

    let strict_done = sched.wait_for_conversation(&rec_strict.conv_id, 5).unwrap();
    assert_eq!(strict_done.state, ConversationState::Failed);
    assert!(strict_done
        .error
        .as_deref()
        .unwrap_or("")
        .contains("strict_attachments"));
    assert!(mock
        .submitted_prompts()
        .iter()
        .all(|(cid, _)| cid != &rec_strict.conv_id));

    let dir_done = sched.wait_for_conversation(&rec_dir.conv_id, 5).unwrap();
    assert_eq!(dir_done.state, ConversationState::KeptActive);
    assert_eq!(dir_done.attachment_results.len(), 1);
    assert!(dir_done.attachment_results[0].ok);
    assert!(dir_done.attachment_results[0].label.ends_with("_context.md"));

    let child_done = sched.wait_for_conversation(&rec_child.conv_id, 5).unwrap();
    assert_eq!(child_done.state, ConversationState::KeptActive);
    assert_eq!(child_done.attachment_results.len(), 1);
    assert!(child_done.attachment_results[0].label.contains("upstream_dir_pack"));

    // 5. Retry a cancelled task with no deps by clearing its dep & retrying.
    store
        .update_conversation(&rec_cancel.conv_id, |c| {
            c.depends_on.clear();
        })
        .unwrap();
    let retried = sched
        .retry_conversation(&rec_cancel.conv_id, true, Some("retried prompt".into()))
        .unwrap();
    assert!(matches!(
        retried.state,
        ConversationState::Queued | ConversationState::Launching
    ));
    let retried_done = sched.wait_for_conversation(&rec_cancel.conv_id, 5).unwrap();
    assert_eq!(retried_done.state, ConversationState::Deleted);

    sched.stop();
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn transient_gemini_error_response_is_not_harvested_as_success() {
    let cfg = temp_cfg();
    let dir = cfg.data_dir.clone();
    let store = AppStore::new(cfg, "mock").unwrap();
    let mock = MockBrowserDriver::new();
    mock.set_response_generator(|_cid, _turn, _prompt| {
        "I seem to be encountering an error.".to_string()
    });
    let sched = Scheduler::new(store, Arc::new(mock.clone()));
    sched.start();

    let rec = sched
        .enqueue_subtask(spec("err_case", "write code", false, vec![]))
        .unwrap();
    let done = sched.wait_for_conversation(&rec.conv_id, 5).unwrap();
    assert_eq!(done.state, ConversationState::Failed);
    assert!(!done.deleted_remote);
    assert!(mock.deleted_remote_ids().is_empty());
    assert!(done
        .error
        .as_deref()
        .unwrap_or("")
        .contains("error response"));

    sched.stop();
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn retry_on_active_does_not_kill_worker_and_cancel_propagates_transitive_dag() {
    let cfg = temp_cfg();
    let dir = cfg.data_dir.clone();
    let store = AppStore::new(cfg, "mock").unwrap();
    let mock = MockBrowserDriver::new();
    // Hold active response briefly so retry_conversation hits it while active.
    mock.set_response_generator(|_cid, _turn, _prompt| {
        std::thread::sleep(std::time::Duration::from_millis(450));
        "COMPLETED_UNDISTURBED".to_string()
    });
    let sched = Scheduler::new(store.clone(), Arc::new(mock.clone()));
    sched.start();

    let active = sched
        .enqueue_subtask(spec("live_one", "long work", true, vec![]))
        .unwrap();
    // Wait until worker has actually entered a live slot.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while std::time::Instant::now() < deadline {
        if store
            .get_conversation(&active.conv_id)
            .is_some_and(|c| c.state.occupies_live_slot())
        {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
    // Calling retry_conversation on an active task MUST fail AND MUST NOT kill its worker or tab!
    let err = sched
        .retry_conversation(&active.conv_id, true, None)
        .unwrap_err()
        .to_string();
    assert!(err.contains("currently active"), "unexpected err: {err}");

    let done = sched.wait_for_conversation(&active.conv_id, 5).unwrap();
    assert_eq!(done.state, ConversationState::KeptActive);
    assert_eq!(done.latest_response, "COMPLETED_UNDISTURBED");

    // Calling cancel_conversation on an already-terminal KeptActive record must NOT close its tab.
    assert_eq!(mock.open_tab_count(), 1);
    let still_kept = sched.cancel_conversation(&active.conv_id).unwrap();
    assert_eq!(still_kept.state, ConversationState::KeptActive);
    assert_eq!(
        mock.open_tab_count(),
        1,
        "cancel on KeptActive must not close its open tab"
    );

    // 3-hop DAG A -> B -> C: cancelling A must propagate Failure to BOTH B and C immediately.
    let a = sched
        .enqueue_subtask(spec("chain_a", "root", false, vec!["never_exists"]))
        .unwrap();
    let b = sched
        .enqueue_subtask(spec("chain_b", "mid", false, vec!["chain_a"]))
        .unwrap();
    let c = sched
        .enqueue_subtask(spec("chain_c", "leaf", false, vec!["chain_b"]))
        .unwrap();
    let a_cancelled = sched.cancel_conversation(&a.conv_id).unwrap();
    assert_eq!(a_cancelled.state, ConversationState::Cancelled);
    assert_eq!(
        store.get_conversation(&b.conv_id).unwrap().state,
        ConversationState::Failed
    );
    assert_eq!(
        store.get_conversation(&c.conv_id).unwrap().state,
        ConversationState::Failed
    );

    sched.stop();
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn compacted_state_json_hydrates_full_artifact_after_restart() {
    let cfg = temp_cfg();
    let dir = cfg.data_dir.clone();
    let big_output = "RUST_LINE_PAYLOAD_1234567890\n".repeat(1600); // > 44 KB (> 32,768 chars)
    let conv_id: String;
    {
        let store = AppStore::new(cfg.clone(), "mock").unwrap();
        let mock = MockBrowserDriver::new();
        let payload = big_output.clone();
        mock.set_response_generator(move |_cid, _turn, _prompt| payload.clone());
        let sched = Scheduler::new(store.clone(), Arc::new(mock));
        sched.start();
        let rec = sched
            .enqueue_subtask(spec("big_out", "generate huge output", true, vec![]))
            .unwrap();
        conv_id = rec.conv_id.clone();
        let done = sched.wait_for_conversation(&conv_id, 5).unwrap();
        assert_eq!(done.state, ConversationState::KeptActive);
        assert!(done.artifact_path.as_ref().is_some_and(|p| p.is_file()));
        sched.stop();
    }

    // Reload fresh AppStore from compacted state.json on disk.
    let reloaded = AppStore::new(cfg, "mock").unwrap();
    let raw_reloaded = reloaded.get_conversation(&conv_id).unwrap();
    assert!(
        raw_reloaded
            .latest_response
            .ends_with(gemini_web_mcp::state::COMPACT_ARTIFACT_MARKER),
        "expected compacted latest_response in state.json"
    );
    let hydrated = reloaded.get_conversation_hydrated(&conv_id).unwrap();
    assert_eq!(hydrated.latest_response.trim(), big_output.trim());

    let _ = fs::remove_dir_all(dir);
}

#[test]
fn reopened_followup_with_compacted_turn1_and_late_hydration_does_not_reharvest_turn1() {
    let cfg = temp_cfg();
    let dir = cfg.data_dir.clone();
    let big_turn1 = "TURN1_COMPACTED_PAYLOAD_LINE_1234567890\n".repeat(1600); // > 44 KB
    let conv_id: String;
    {
        let store = AppStore::new(cfg.clone(), "mock").unwrap();
        let mock = MockBrowserDriver::new();
        let p1 = big_turn1.clone();
        mock.set_response_generator(move |_cid, _turn, _prompt| p1.clone());
        let sched = Scheduler::new(store, Arc::new(mock));
        sched.start();
        let rec = sched
            .enqueue_subtask(spec("reopen_fu", "turn 1 prompt", true, vec![]))
            .unwrap();
        conv_id = rec.conv_id.clone();
        let done = sched.wait_for_conversation(&conv_id, 5).unwrap();
        assert_eq!(done.state, ConversationState::KeptActive);
        sched.stop();
    }

    // Simulate full daemon restart: reload store from compacted state.json + brand new MockBrowserDriver
    // whose reopened tab starts with probe.response_count == 0 and then hydrates Turn 1 late for 3 polls
    // before Turn 2's fresh output arrives.
    let reloaded_store = AppStore::new(cfg, "mock").unwrap();
    let mock2 = MockBrowserDriver::new();
    mock2.set_stale_poll_prefix(&conv_id, 3, 1, big_turn1.clone());
    mock2.set_response_generator(|_cid, _turn, _prompt| "TURN2_FRESH_OUTPUT_AFTER_RESTART".into());
    let sched2 = Scheduler::new(reloaded_store, Arc::new(mock2));
    sched2.start();
    sched2
        .enqueue_followup(
            &conv_id,
            "turn 2 followup".into(),
            None,
            None,
            None,
            None,
            None,
            vec![],
            vec![],
        )
        .unwrap();
    let t2 = sched2.wait_for_conversation(&conv_id, 5).unwrap();
    assert_eq!(t2.state, ConversationState::KeptActive);
    assert_eq!(t2.turns.len(), 2);
    assert_eq!(
        t2.latest_response.trim(),
        "TURN2_FRESH_OUTPUT_AFTER_RESTART",
        "must not mis-harvest late-hydrated Turn 1 as Turn 2"
    );
    sched2.stop();
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn propagate_failed_deps_and_remove_local_persist_before_notify() {
    let cfg = temp_cfg();
    let dir = cfg.data_dir.clone();
    let store = AppStore::new(cfg.clone(), "mock").unwrap();
    let mock = MockBrowserDriver::new();
    let sched = Scheduler::new(store.clone(), Arc::new(mock));

    let a = sched
        .enqueue_subtask(spec("dep_a", "root", false, vec!["missing_ext"]))
        .unwrap();
    let b = sched
        .enqueue_subtask(spec("dep_b", "child", false, vec!["dep_a"]))
        .unwrap();

    // Mark dep_a failed, then watch revision wake-up from propagate_failed_deps() and verify
    // state.json on disk ALREADY contains dep_b=Failed at the instant the waiter wakes.
    store
        .update_conversation(&a.conv_id, |c| {
            c.state = ConversationState::Failed;
        })
        .unwrap();
    let rev_before = store.revision();
    let store_w = store.clone();
    let cfg_w = cfg.clone();
    let b_id = b.conv_id.clone();
    let waiter = std::thread::spawn(move || {
        let rev_after = store_w.wait_revision_since(rev_before, std::time::Duration::from_secs(3));
        assert!(rev_after > rev_before);
        let disk = AppStore::new(cfg_w, "mock").unwrap();
        disk.get_conversation(&b_id).unwrap().state
    });
    std::thread::sleep(std::time::Duration::from_millis(30));
    let failed = store.propagate_failed_deps().unwrap();
    assert_eq!(failed, vec![b.conv_id.clone()]);
    assert_eq!(waiter.join().unwrap(), ConversationState::Failed);

    // Same durable-before-notify check for remove_local_conversation().
    let rev_before2 = store.revision();
    let store_w2 = store.clone();
    let cfg_w2 = cfg.clone();
    let b_id2 = b.conv_id.clone();
    let waiter2 = std::thread::spawn(move || {
        let rev_after = store_w2.wait_revision_since(rev_before2, std::time::Duration::from_secs(3));
        assert!(rev_after > rev_before2);
        let disk = AppStore::new(cfg_w2, "mock").unwrap();
        disk.get_conversation(&b_id2).is_none()
    });
    std::thread::sleep(std::time::Duration::from_millis(30));
    assert!(store.remove_local_conversation(&b.conv_id).unwrap());
    assert!(waiter2.join().unwrap(), "removed record must already be absent in persisted state.json");

    let _ = fs::remove_dir_all(dir);
}

#[test]
fn strict_default_ten_file_limit_method_reporting_and_remote_cleanup_on_cancel() {
    let cfg = temp_cfg();
    let dir = cfg.data_dir.clone();
    let store = AppStore::new(cfg, "mock").unwrap();
    let mock = MockBrowserDriver::new();
    let sched = Scheduler::new(store.clone(), Arc::new(mock.clone()));

    // 1. Default strict_attachments is true when omitted (None) and local failure reports local_preflight.
    let mut s_def_strict = spec("def_strict", "missing attachment default strict", false, vec![]);
    s_def_strict.strict_attachments = None;
    s_def_strict.attachments.push(gemini_web_mcp::models::AttachmentSpec {
        kind: gemini_web_mcp::models::AttachmentKind::File,
        path: Some(dir.join("absent_file.txt")),
        drive_url: None,
        filename: None,
        mime_type: None,
    });
    let r_def = sched.enqueue_subtask(s_def_strict).unwrap();
    assert!(r_def.strict_attachments, "strict_attachments must default to true");

    // 2. Explicit strict_attachments=Some(false) allows proceeding best-effort.
    let mut s_lax = spec("lax_att", "missing attachment explicit false", true, vec![]);
    s_lax.strict_attachments = Some(false);
    s_lax.attachments.push(gemini_web_mcp::models::AttachmentSpec {
        kind: gemini_web_mcp::models::AttachmentKind::File,
        path: Some(dir.join("absent_file_2.txt")),
        drive_url: None,
        filename: None,
        mime_type: None,
    });
    let r_lax = sched.enqueue_subtask(s_lax).unwrap();
    assert!(!r_lax.strict_attachments);

    // 3. 12 UTF-8 text attachments get auto-bundled to <= 10 attachments.
    let mut s_txt12 = spec("txt12", "bundle overflow text files", true, vec![]);
    for i in 0..12 {
        let p = dir.join(format!("code_{i}.txt"));
        fs::write(&p, format!("line from file {i}\n")).unwrap();
        s_txt12.attachments.push(gemini_web_mcp::models::AttachmentSpec {
            kind: gemini_web_mcp::models::AttachmentKind::File,
            path: Some(p),
            drive_url: None,
            filename: None,
            mime_type: Some("text/plain".into()),
        });
    }
    let r_txt12 = sched.enqueue_subtask(s_txt12).unwrap();

    // 4. 11 image attachments exceed hard 10-file limit and fail fast before submit.
    let mut s_img11 = spec("img11", "too many images", false, vec![]);
    for i in 0..11 {
        let p = dir.join(format!("pic_{i}.png"));
        fs::write(&p, b"\x89PNG\r\n\x1a\nfake").unwrap();
        s_img11.attachments.push(gemini_web_mcp::models::AttachmentSpec {
            kind: gemini_web_mcp::models::AttachmentKind::Image,
            path: Some(p),
            drive_url: None,
            filename: None,
            mime_type: Some("image/png".into()),
        });
    }
    let r_img11 = sched.enqueue_subtask(s_img11).unwrap();

    // 5. Cancelling a conversation with remote_chat_id + auto_delete=true attempts remote delete.
    let mut s_rem = spec("rem_cancel", "cancel remote chat", false, vec!["never_done"]);
    s_rem.auto_delete_on_collect = Some(true);
    let r_rem = sched.enqueue_subtask(s_rem).unwrap();
    store
        .update_conversation(&r_rem.conv_id, |c| {
            c.remote_chat_id = Some("rem12345678".into());
            c.state = ConversationState::WaitingResponse;
        })
        .unwrap();
    let cancelled = sched.cancel_conversation(&r_rem.conv_id).unwrap();
    assert_eq!(cancelled.state, ConversationState::Cancelled);
    assert!(cancelled.deleted_remote, "cancelled auto-delete chat should be deleted remotely");
    assert!(mock.deleted_remote_ids().contains(&"rem12345678".to_string()));

    sched.start();

    let def_done = sched.wait_for_conversation(&r_def.conv_id, 5).unwrap();
    assert_eq!(def_done.state, ConversationState::Failed);
    assert_eq!(def_done.attachment_results[0].method, "local_preflight");

    let lax_done = sched.wait_for_conversation(&r_lax.conv_id, 5).unwrap();
    assert_eq!(lax_done.state, ConversationState::KeptActive);
    assert!(!lax_done.attachment_results[0].ok);
    assert_eq!(lax_done.attachment_results[0].method, "local_preflight");

    let txt12_done = sched.wait_for_conversation(&r_txt12.conv_id, 5).unwrap();
    assert_eq!(txt12_done.state, ConversationState::KeptActive);
    assert_eq!(txt12_done.attachment_results.len(), 10, "overflow text files must bundle to 10");
    assert!(txt12_done.attachment_results.iter().all(|a| a.ok));

    let img11_done = sched.wait_for_conversation(&r_img11.conv_id, 5).unwrap();
    assert_eq!(img11_done.state, ConversationState::Failed);
    assert!(img11_done.error.as_deref().unwrap_or("").contains("at most 10"));

    let _ = fs::remove_dir_all(dir);
}
