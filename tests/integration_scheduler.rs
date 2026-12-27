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
        depends_on: deps.into_iter().map(String::from).collect(),
        priority: 0,
        timeout_secs: Some(20),
        inject_upstream_outputs: true,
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
