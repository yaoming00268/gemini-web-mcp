use crate::config::HumanizeMode;
use crate::drive::{ensure_artifact_subdir, DriveCollector};
use crate::driver::BrowserDriver;
use crate::humanizer::humanize_prompt;
use crate::models::{
    ConversationRecord, ConversationState, ConversationTurn, DriveOutputMode, PendingFollowup,
    SubtaskSpec, TaskMode,
};
use crate::state::AppStore;
use crate::typing::{build_typing_plan, TypingStep};
use anyhow::Result;
use chrono::Utc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use uuid::Uuid;

#[derive(Clone)]
pub struct Scheduler {
    store: AppStore,
    driver: Arc<dyn BrowserDriver>,
    running: Arc<AtomicBool>,
}

impl Scheduler {
    pub fn new(store: AppStore, driver: Arc<dyn BrowserDriver>) -> Self {
        Self {
            store,
            driver,
            running: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn store(&self) -> &AppStore {
        &self.store
    }

    pub fn driver(&self) -> &Arc<dyn BrowserDriver> {
        &self.driver
    }

    /// Start the background coordinator loop that enforces concurrency, stagger jitter,
    /// and DAG dependency unlocking.
    pub fn start(&self) {
        if self.running.swap(true, Ordering::SeqCst) {
            return;
        }
        let me = self.clone();
        thread::Builder::new()
            .name("gwm-scheduler".into())
            .spawn(move || {
                while me.running.load(Ordering::SeqCst) {
                    me.tick();
                    let sleep_ms = if !me.driver.real_delays() {
                        20
                    } else if me.store.live_slots_used() == 0 && !me.store.has_queued_work() {
                        // Back off when completely idle to minimize CPU wakeups.
                        900
                    } else {
                        450
                    };
                    thread::sleep(Duration::from_millis(sleep_ms));
                }
            })
            .expect("spawn scheduler thread");
    }

    pub fn stop(&self) {
        self.running.store(false, Ordering::SeqCst);
    }

    /// Single scheduling pass: propagate failed deps, then launch ready subtasks up to `max_concurrency`.
    pub fn tick(&self) {
        if let Ok(newly_failed) = self.store.propagate_failed_deps() {
            for cid in newly_failed {
                self.store.log("error", "dag", Some(&cid), "Blocked subtask marked Failed because upstream dependency failed");
            }
        }
        let cfg = self.store.config();
        let used = self.store.live_slots_used();
        let available = cfg.max_concurrency.saturating_sub(used);
        if available == 0 {
            return;
        }
        let to_launch = self.store.next_launchable(available);
        for (idx, conv_id) in to_launch.into_iter().enumerate() {
            // Mark Launching synchronously under lock so next tick won't double-launch.
            let launch_info = self
                .store
                .update_conversation(&conv_id, |c| {
                    if matches!(c.state, ConversationState::Queued | ConversationState::WaitingDeps) {
                        c.state = ConversationState::Launching;
                        c.error = None;
                        Some(c.pending_followup.is_some())
                    } else {
                        None
                    }
                })
                .ok()
                .flatten()
                .flatten();
            let Some(is_followup) = launch_info else {
                continue;
            };
            let stagger = if idx > 0 && self.driver.real_delays() {
                let (lo, hi) = cfg.launch_stagger_ms;
                if hi > lo {
                    fastrand::u64(lo..=hi)
                } else {
                    lo
                }
            } else {
                0
            };
            let me = self.clone();
            thread::Builder::new()
                .name(format!("gwm-worker-{conv_id}"))
                .spawn(move || {
                    if stagger > 0 {
                        thread::sleep(Duration::from_millis(stagger));
                    }
                    me.run_conversation_turn(&conv_id, is_followup);
                })
                .ok();
        }
    }

    /// Enqueue one agent-defined subtask and return the created ConversationRecord.
    pub fn enqueue_subtask(&self, spec: SubtaskSpec) -> Result<ConversationRecord> {
        let prompt = spec.prompt.trim();
        if prompt.is_empty() {
            anyhow::bail!("subtask prompt cannot be empty");
        }
        let cfg = self.store.config();
        let conv_id = format!("c_{}", &Uuid::new_v4().simple().to_string()[..10]);
        let subtask_id = spec
            .subtask_id
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| conv_id.clone());
        let parent_task_id = spec
            .parent_task_id
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "default_batch".to_string());
        let title = spec
            .title
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| {
                let t: String = prompt.chars().take(42).collect();
                t.replace('\n', " ")
            });
        let keep_context = spec.keep_context.unwrap_or(cfg.default_keep_context);
        // Agent controls retention: if keep_context is true, never auto-delete on collect unless explicitly overridden.
        let auto_delete_on_collect = if keep_context {
            false
        } else {
            spec.auto_delete_on_collect
                .unwrap_or(cfg.default_auto_delete_on_collect)
        };
        let state = if spec.depends_on.is_empty() {
            ConversationState::Queued
        } else {
            ConversationState::WaitingDeps
        };
        let now = Utc::now();
        let record = ConversationRecord {
            conv_id: conv_id.clone(),
            subtask_id,
            parent_task_id,
            title: title.clone(),
            state,
            task_mode: TaskMode::parse(
                spec.task_mode
                    .as_deref()
                    .unwrap_or(&cfg.default_task_mode),
            ),
            model: spec
                .model
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
                .or_else(|| cfg.default_model.clone()),
            skills: crate::models::normalize_skill_names(&spec.skills),
            humanize_mode: spec.humanize_mode.unwrap_or(cfg.default_humanize_mode),
            typing_preset: spec.typing_preset.unwrap_or(cfg.typing_profile.preset),
            drive_output: spec.drive_output.unwrap_or(DriveOutputMode::Auto),
            drive_folder_id: spec.drive_folder_id.or(cfg.drive.folder_id.clone()),
            drive_artifact_tag: None,
            expected_output_format: spec.expected_output_format,
            depends_on: spec.depends_on,
            inject_upstream_outputs: spec.inject_upstream_outputs,
            priority: spec.priority,
            timeout_secs: spec.timeout_secs.unwrap_or(cfg.default_timeout_secs).max(15),
            gemini_url: cfg.gemini_base_url.clone(),
            remote_chat_id: None,
            keep_context,
            auto_delete_on_collect,
            deleted_remote: false,
            delete_error: None,
            raw_prompt: prompt.to_string(),
            sent_prompt: String::new(),
            attachments: spec.attachments,
            attachment_results: Vec::new(),
            skill_results: Vec::new(),
            pending_followup: None,
            turns: Vec::new(),
            latest_response: String::new(),
            artifact_path: None,
            artifact_sha256: None,
            artifact_bytes: 0,
            drive_artifact: None,
            detected_drive_urls: Vec::new(),
            mode_applied: None,
            mode_note: None,
            model_applied: None,
            model_note: None,
            typing_telemetry: None,
            crash_count: 0,
            retry_count: 0,
            error: None,
            created_at: now,
            updated_at: now,
            completed_at: None,
        };
        self.store.insert_conversation(record.clone())?;
        self.store.log(
            "info",
            "scheduler",
            Some(&conv_id),
            format!("Queued subtask '{title}' (keep_context={keep_context}, auto_delete={auto_delete_on_collect})"),
        );
        Ok(record)
    }

    /// Validate DAG and enqueue a batch of agent-split subtasks.
    pub fn enqueue_batch(
        &self,
        parent_task_id: Option<String>,
        specs: Vec<SubtaskSpec>,
    ) -> Result<Vec<ConversationRecord>> {
        if specs.is_empty() {
            anyhow::bail!("batch subtasks list cannot be empty");
        }
        let dag_nodes: Vec<(String, Vec<String>)> = specs
            .iter()
            .enumerate()
            .map(|(i, s)| {
                let id = s
                    .subtask_id
                    .clone()
                    .filter(|x| !x.trim().is_empty())
                    .unwrap_or_else(|| format!("subtask_{i}"));
                (id, s.depends_on.clone())
            })
            .collect();
        AppStore::validate_dag(&dag_nodes)?;

        let pid = parent_task_id
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| format!("batch_{}", &Uuid::new_v4().simple().to_string()[..8]));

        let mut records = Vec::with_capacity(specs.len());
        for (i, mut s) in specs.into_iter().enumerate() {
            if s.parent_task_id.is_none() {
                s.parent_task_id = Some(pid.clone());
            }
            if s.subtask_id.as_deref().unwrap_or("").trim().is_empty() {
                s.subtask_id = Some(format!("subtask_{i}"));
            }
            records.push(self.enqueue_subtask(s)?);
        }
        Ok(records)
    }

    /// Send a follow-up prompt inside an existing kept conversation, reusing Gemini Web context.
    #[allow(clippy::too_many_arguments)]
    pub fn enqueue_followup(
        &self,
        conv_id: &str,
        prompt: String,
        humanize_mode: Option<HumanizeMode>,
        keep_context: Option<bool>,
        drive_output: Option<DriveOutputMode>,
        drive_folder_id: Option<String>,
        model: Option<String>,
        skills: Vec<String>,
        attachments: Vec<crate::models::AttachmentSpec>,
    ) -> Result<ConversationRecord> {
        let prompt = prompt.trim().to_string();
        if prompt.is_empty() {
            anyhow::bail!("follow-up prompt cannot be empty");
        }
        let cfg = self.store.config();
        let rec = self
            .store
            .get_conversation(conv_id)
            .ok_or_else(|| anyhow::anyhow!("conversation not found: {conv_id}"))?;
        if rec.deleted_remote || rec.state == ConversationState::Deleted {
            anyhow::bail!("conversation {conv_id} has already been deleted on Gemini Web; cannot send follow-up");
        }
        if rec.state.occupies_live_slot() {
            anyhow::bail!("conversation {conv_id} is currently busy ({:?})", rec.state);
        }

        let launch_now = self.store.live_slots_used() < cfg.max_concurrency;
        let updated = self
            .store
            .update_conversation(conv_id, |c| {
                let next_keep = keep_context.unwrap_or(c.keep_context);
                c.keep_context = next_keep;
                c.auto_delete_on_collect = if next_keep {
                    false
                } else {
                    cfg.default_auto_delete_on_collect
                };
                c.pending_followup = Some(PendingFollowup {
                    raw_prompt: prompt.clone(),
                    humanize_mode: humanize_mode.unwrap_or(c.humanize_mode),
                    typing_preset: c.typing_preset,
                    drive_output: drive_output.unwrap_or(c.drive_output),
                    drive_folder_id: drive_folder_id.or_else(|| c.drive_folder_id.clone()),
                    model,
                    skills: crate::models::normalize_skill_names(&skills),
                    attachments: attachments.clone(),
                });
                c.state = if launch_now {
                    ConversationState::Launching
                } else {
                    ConversationState::Queued
                };
                c.error = None;
                c.clone()
            })?
            .unwrap();

        if launch_now {
            let me = self.clone();
            let cid = conv_id.to_string();
            thread::Builder::new()
                .name(format!("gwm-followup-{cid}"))
                .spawn(move || me.run_conversation_turn(&cid, true))
                .ok();
        } else {
            self.store.log(
                "info",
                "scheduler",
                Some(conv_id),
                "Follow-up queued because max_concurrency slots are currently occupied",
            );
        }
        Ok(updated)
    }

    /// Agent explicitly updates context retention policy (`keep_context` / `auto_delete_on_collect`).
    pub fn set_context_policy(
        &self,
        conv_id: &str,
        keep_context: bool,
        auto_delete_on_collect: Option<bool>,
    ) -> Result<ConversationRecord> {
        let updated = self
            .store
            .update_conversation(conv_id, |c| {
                c.keep_context = keep_context;
                c.auto_delete_on_collect = if keep_context {
                    false
                } else {
                    auto_delete_on_collect.unwrap_or(true)
                };
                if c.state == ConversationState::KeptActive && !keep_context {
                    c.state = ConversationState::Collected;
                } else if c.state == ConversationState::Collected && keep_context && !c.deleted_remote
                {
                    c.state = ConversationState::KeptActive;
                }
                c.clone()
            })?
            .ok_or_else(|| anyhow::anyhow!("conversation not found: {conv_id}"))?;
        self.store.log(
            "info",
            "policy",
            Some(conv_id),
            format!(
                "Agent updated context policy: keep_context={}, auto_delete={}",
                updated.keep_context, updated.auto_delete_on_collect
            ),
        );
        Ok(updated)
    }

    /// Agent explicitly deletes a conversation on Gemini Web (verifying durable local backup first
    /// unless `force == true`).
    pub fn delete_conversation(
        &self,
        conv_id: &str,
        force: bool,
        purge_local_record: bool,
    ) -> Result<ConversationRecord> {
        let rec = self
            .store
            .get_conversation(conv_id)
            .ok_or_else(|| anyhow::anyhow!("conversation not found: {conv_id}"))?;

        if !force && rec.state.occupies_live_slot() {
            anyhow::bail!("conversation {conv_id} is currently busy ({:?}); wait for it or pass force=true", rec.state);
        }
        let prev_state = rec.state;

        if !force && !rec.latest_response.is_empty() && rec.artifact_path.is_none() {
            // Ensure local artifact is flushed before remote delete!
            let (p, sha, bytes) =
                self.store
                    .write_artifact(&rec.conv_id, &rec.title, &rec.gemini_url, &rec.latest_response)?;
            self.store.update_conversation(conv_id, |c| {
                c.artifact_path = Some(p);
                c.artifact_sha256 = Some(sha);
                c.artifact_bytes = bytes;
            })?;
        }

        if let Some(ref rid) = rec.remote_chat_id {
            if !rec.deleted_remote {
                self.store.update_conversation(conv_id, |c| {
                    c.state = ConversationState::DeletingRemote;
                })?;
                // Re-open the conversation tab if daemon restarted or tab was previously closed.
                if let Err(e) = self.driver.ensure_tab(conv_id, &rec.gemini_url) {
                    self.store.update_conversation(conv_id, |c| {
                        c.delete_error = Some(format!("failed to open tab for remote delete: {e}"));
                        c.state = prev_state;
                    })?;
                    anyhow::bail!("remote delete failed for {rid}: failed to open tab: {e}");
                }
                match self.driver.delete_remote_chat(conv_id, rid) {
                    Ok(()) => {
                        let _ = self.driver.close_tab(conv_id);
                        self.store.update_conversation(conv_id, |c| {
                            c.deleted_remote = true;
                            c.keep_context = false;
                            c.delete_error = None;
                            c.state = ConversationState::Deleted;
                            c.completed_at = Some(Utc::now());
                        })?;
                        self.store.log(
                            "info",
                            "delete",
                            Some(conv_id),
                            format!("Deleted remote Gemini conversation {rid} and freed WebView slot"),
                        );
                    }
                    Err(e) => {
                        self.store.update_conversation(conv_id, |c| {
                            c.delete_error = Some(e.to_string());
                            c.state = prev_state;
                        })?;
                        self.store.log(
                            "error",
                            "delete",
                            Some(conv_id),
                            format!("Failed to delete remote conversation {rid}: {e}"),
                        );
                        anyhow::bail!("remote delete failed for {rid}: {e}");
                    }
                }
            }
        } else {
            let _ = self.driver.close_tab(conv_id);
            self.store.update_conversation(conv_id, |c| {
                c.deleted_remote = true;
                c.keep_context = false;
                c.state = ConversationState::Deleted;
                c.completed_at = Some(Utc::now());
            })?;
        }

        let final_rec = self
            .store
            .get_conversation(conv_id)
            .ok_or_else(|| anyhow::anyhow!("conversation vanished"))?;
        if purge_local_record {
            self.store.remove_local_conversation(conv_id)?;
        }
        Ok(final_rec)
    }

    /// Force harvest/re-harvest latest output from an open conversation tab.
    pub fn collect_now(&self, conv_id: &str) -> Result<ConversationRecord> {
        let cfg = self.store.config();
        let rec = self
            .store
            .get_conversation(conv_id)
            .ok_or_else(|| anyhow::anyhow!("conversation not found: {conv_id}"))?;
        self.driver.ensure_tab(conv_id, &rec.gemini_url)?;
        let poll = self.driver.poll_response(conv_id, &cfg.selectors)?;
        let (path, sha, bytes) = self.store.write_artifact_turn(
            conv_id,
            rec.turns.len().max(1),
            &rec.title,
            &poll.url,
            &poll.text,
        )?;
        let updated = self
            .store
            .update_conversation(conv_id, |c| {
                c.gemini_url = poll.url.clone();
                if poll.remote_id.is_some() {
                    c.remote_chat_id = poll.remote_id.clone();
                }
                c.latest_response = poll.text.clone();
                c.artifact_path = Some(path);
                c.artifact_sha256 = Some(sha);
                c.artifact_bytes = bytes;
                c.clone()
            })?
            .unwrap();
        self.store.log(
            "info",
            "collect",
            Some(conv_id),
            format!("Harvested {} chars to local artifact", poll.text.chars().count()),
        );
        Ok(updated)
    }

    pub fn wait_for_conversation(&self, conv_id: &str, timeout_secs: u64) -> Result<ConversationRecord> {
        let deadline = Instant::now() + Duration::from_secs(timeout_secs.max(1));
        loop {
            let rev = self.store.revision();
            let rec = self
                .store
                .get_conversation(conv_id)
                .ok_or_else(|| anyhow::anyhow!("conversation not found: {conv_id}"))?;
            if rec.state.is_terminal() {
                return Ok(rec);
            }
            let now = Instant::now();
            if now >= deadline {
                return Ok(rec);
            }
            let remaining = deadline - now;
            let max_sleep = if self.driver.real_delays() {
                remaining.min(Duration::from_millis(500))
            } else {
                remaining.min(Duration::from_millis(15))
            };
            self.store.wait_revision_since(rev, max_sleep);
        }
    }

    pub fn wait_for_batch(&self, parent_task_id: &str, timeout_secs: u64) -> Vec<ConversationRecord> {
        let deadline = Instant::now() + Duration::from_secs(timeout_secs.max(1));
        loop {
            let rev = self.store.revision();
            let list = self.store.list_conversations(Some(parent_task_id), None);
            if list.is_empty() || list.iter().all(|c| c.state.is_terminal()) {
                return list;
            }
            let now = Instant::now();
            if now >= deadline {
                return list;
            }
            let remaining = deadline - now;
            let max_sleep = if self.driver.real_delays() {
                remaining.min(Duration::from_millis(500))
            } else {
                remaining.min(Duration::from_millis(15))
            };
            self.store.wait_revision_since(rev, max_sleep);
        }
    }

    fn run_conversation_turn(&self, conv_id: &str, is_followup: bool) {
        let cfg = self.store.config();
        let rec = match self.store.get_conversation(conv_id) {
            Some(r) => r,
            None => return,
        };

        // 1. Open or reuse embedded browser tab at the conversation's URL.
        if let Err(e) = self.driver.ensure_tab(conv_id, &rec.gemini_url) {
            self.mark_crash_or_fail(conv_id, format!("failed to open tab: {e}"));
            return;
        }

        // Wait briefly for initial SPA load on real WebView2.
        if self.driver.real_delays() {
            thread::sleep(Duration::from_millis(1800));
        }

        // 2. Probe DOM for login/CAPTCHA/rate-limit walls before typing anything.
        // Wait for both composer AND OneBar account marker (up to ~10 attempts) and auto-refresh once
        // if the initial SPA load stalls blank.
        let mut probe = None;
        let max_attempts = if self.driver.real_delays() { 10 } else { 1 };
        let mut auto_refreshed = false;
        for attempt in 0..max_attempts {
            match self
                .driver
                .probe(conv_id, &cfg.selectors, rec.remote_chat_id.as_deref())
            {
                Ok(p) => {
                    let definitive = p.login_wall
                        || p.challenge_wall
                        || p.rate_limited
                        || (p.input_found && p.logged_in);
                    let stalled_blank = self.driver.real_delays()
                        && !auto_refreshed
                        && attempt == 4
                        && !p.input_found
                        && !p.login_wall
                        && !p.challenge_wall
                        && !p.rate_limited;
                    probe = Some(p);
                    if definitive || attempt + 1 >= max_attempts {
                        break;
                    }
                    if stalled_blank {
                        let _ = self.driver.navigate_tab(conv_id, &rec.gemini_url);
                        auto_refreshed = true;
                        self.store.log(
                            "info",
                            "probe",
                            Some(conv_id),
                            "Stalled initial load detected; auto-refreshed tab and continuing wait",
                        );
                        thread::sleep(Duration::from_millis(1200));
                    } else {
                        thread::sleep(Duration::from_millis(900));
                    }
                }
                Err(e) => {
                    self.mark_crash_or_fail(conv_id, format!("DOM probe failed: {e}"));
                    return;
                }
            }
        }
        let probe = match probe {
            Some(p) => p,
            None => {
                self.mark_crash_or_fail(conv_id, "DOM probe returned no data".into());
                return;
            }
        };

        if probe.login_wall {
            self.store.set_login_state(false, "请在内置浏览器中完成 Google 登录", Some(probe.clone()));
            let _ = self.store.update_conversation(conv_id, |c| {
                c.state = ConversationState::LoginRequired;
                c.gemini_url = probe.url.clone();
                c.error = Some("Google sign-in required in embedded browser".into());
            });
            self.store.log("warn", "auth", Some(conv_id), "Redirected to Google sign-in; paused task dispatch");
            return;
        }
        if probe.challenge_wall {
            let _ = self.store.update_conversation(conv_id, |c| {
                c.state = ConversationState::ChallengeRequired;
                c.error = Some("Verification/CAPTCHA detected; complete manually in embedded browser".into());
            });
            self.store.log("warn", "auth", Some(conv_id), "CAPTCHA / verification challenge detected");
            return;
        }
        if probe.rate_limited {
            let _ = self.store.update_conversation(conv_id, |c| {
                c.state = ConversationState::RateLimited;
                c.error = Some("Gemini Web rate limit banner detected".into());
            });
            self.store.log("warn", "ratelimit", Some(conv_id), "Rate limit detected; pausing");
            return;
        }
        if !probe.input_found {
            self.mark_crash_or_fail(
                conv_id,
                probe
                    .diagnostic_note
                    .unwrap_or_else(|| "Gemini prompt input box not found".into()),
            );
            return;
        }
        if probe.logged_in && !probe.login_wall {
            self.store
                .set_login_state(true, "已登录 / Gemini Web ready", Some(probe.clone()));
        } else {
            self.store.set_login_state(
                false,
                probe
                    .diagnostic_note
                    .clone()
                    .unwrap_or_else(|| "未确认登录状态，请在内置浏览器检查".to_string()),
                Some(probe.clone()),
            );
        }

        // Capture prior response count so follow-up turns detect the NEW response accurately.
        let baseline_resp_count = probe.response_count;
        let baseline_resp_text = if is_followup {
            rec.latest_response.clone()
        } else {
            String::new()
        };

        // 3. Switch Gemini Web task/tool mode (best-effort on initial turn).
        let (mode_applied, mode_note) = if !is_followup {
            let _ = self.store.update_conversation(conv_id, |c| {
                c.state = ConversationState::SwitchingMode;
                c.gemini_url = probe.url.clone();
                if probe.detected_remote_id.is_some() {
                    c.remote_chat_id = probe.detected_remote_id.clone();
                }
            });
            match self.driver.switch_mode(conv_id, &cfg.selectors, &rec.task_mode) {
                Ok(rep) => {
                    self.store.log(
                        if rep.applied { "info" } else { "warn" },
                        "mode",
                        Some(conv_id),
                        format!("Mode '{}' => applied={} ({})", rec.task_mode.as_key(), rep.applied, rep.note),
                    );
                    (rep.applied, Some(rep.note))
                }
                Err(e) => (false, Some(format!("mode switch error: {e}"))),
            }
        } else {
            (rec.mode_applied.unwrap_or(true), rec.mode_note.clone())
        };

        // 3b. Prepare prompt text + optional model selection + optional @skills.
        let (mut raw_prompt, h_mode, t_preset, drive_mode, drive_folder, turn_model, turn_skills, turn_attachments) =
            if is_followup {
                match rec.pending_followup.clone() {
                    Some(pf) => (
                        pf.raw_prompt,
                        pf.humanize_mode,
                        pf.typing_preset,
                        pf.drive_output,
                        pf.drive_folder_id,
                        pf.model,
                        pf.skills,
                        pf.attachments,
                    ),
                    None => {
                        self.mark_crash_or_fail(conv_id, "missing pending follow-up payload".into());
                        return;
                    }
                }
            } else {
                let mut p = rec.raw_prompt.clone();
                if rec.inject_upstream_outputs && !rec.depends_on.is_empty() {
                    let summary = self.store.upstream_summary(&rec.depends_on, 2400);
                    if !summary.is_empty() {
                        p = format!("{p}\n\n{summary}");
                    }
                }
                (
                    p,
                    rec.humanize_mode,
                    rec.typing_preset,
                    rec.drive_output,
                    rec.drive_folder_id.clone(),
                    rec.model.clone(),
                    rec.skills.clone(),
                    rec.attachments.clone(),
                )
            };

        let resolved_model = crate::models::resolve_effective_model(
            turn_model.as_deref(),
            cfg.default_model.as_deref(),
            &raw_prompt,
        );
        let (model_applied, model_note) = if let Some(ref req_model) = resolved_model {
            match self.driver.switch_model(conv_id, &cfg.selectors, req_model) {
                Ok(rep) => {
                    self.store.log(
                        if rep.applied { "info" } else { "warn" },
                        "model",
                        Some(conv_id),
                        format!("Model '{req_model}' => applied={} ({})", rep.applied, rep.note),
                    );
                    (Some(rep.applied), Some(rep.note))
                }
                Err(e) => (Some(false), Some(format!("model switch error: {e}"))),
            }
        } else {
            (rec.model_applied, rec.model_note.clone())
        };

        // 4.5 Deliver file / image / Google Drive attachments before typing prompt text.
        let mut attachment_results: Vec<crate::models::AttachmentResult> = Vec::new();
        if !turn_attachments.is_empty() {
            let mut drive_links_to_append: Vec<String> = Vec::new();
            for att in &turn_attachments {
                let res = self.deliver_one_attachment(conv_id, &cfg, att, &mut drive_links_to_append);
                self.store.log(
                    if res.ok { "info" } else { "warn" },
                    "attach",
                    Some(conv_id),
                    match &res.error {
                        Some(e) => format!("Attachment '{}' via {} => ok={} ({})", res.label, res.method, res.ok, e),
                        None => format!("Attachment '{}' attached via {} ({} bytes)", res.label, res.method, res.size_bytes),
                    },
                );
                attachment_results.push(res);
            }
            if !drive_links_to_append.is_empty() {
                raw_prompt = format!("{raw_prompt}\n\n{}", drive_links_to_append.join("\n"));
            }
            let _ = self.store.update_conversation(conv_id, |c| {
                c.attachment_results = attachment_results.clone();
            });
        }

        let seed = fastrand::u64(..);
        let turn_tag = if rec.turns.is_empty() {
            rec.subtask_id.clone()
        } else {
            format!("{}-t{}", rec.subtask_id, rec.turns.len() + 1)
        };
        let humanized = humanize_prompt(
            &raw_prompt,
            h_mode,
            drive_mode,
            &cfg.drive,
            &turn_tag,
            rec.expected_output_format.as_deref(),
            drive_folder.as_deref(),
            seed,
        );
        let typing_profile = t_preset.profile();
        let mut plan = build_typing_plan(&humanized.output, &typing_profile, seed.wrapping_add(17));

        let _ = self.store.update_conversation(conv_id, |c| {
            c.state = ConversationState::Typing;
            c.sent_prompt = humanized.output.clone();
            c.drive_artifact_tag = humanized.drive_artifact_tag.clone();
            c.mode_applied = Some(mode_applied);
            c.mode_note = mode_note.clone();
            if model_applied.is_some() {
                c.model_applied = model_applied;
                c.model_note = model_note.clone();
            }
            c.typing_telemetry = Some(plan.telemetry.clone());
        });

        // 5. Focus composer (clears stale draft), invoke any @skills FIRST, then type/paste prompt.
        if let Err(e) = self.driver.focus_input(conv_id, &cfg.selectors) {
            self.mark_crash_or_fail(conv_id, format!("failed to focus input: {e}"));
            return;
        }
        let mut skill_results: Vec<crate::models::SkillInvokeResult> = Vec::new();
        let norm_skills = crate::models::normalize_skill_names(&turn_skills);
        if !norm_skills.is_empty() {
            for sk in &norm_skills {
                match self.driver.invoke_skill(conv_id, &cfg.selectors, sk) {
                    Ok(res) => {
                        self.store.log(
                            if res.applied { "info" } else { "warn" },
                            "skill",
                            Some(conv_id),
                            format!(
                                "Skill '@{}' => applied={} method={} ({})",
                                res.skill,
                                res.applied,
                                res.method,
                                res.note.as_deref().unwrap_or("")
                            ),
                        );
                        skill_results.push(res);
                    }
                    Err(e) => {
                        self.store.log(
                            "warn",
                            "skill",
                            Some(conv_id),
                            format!("Skill '@{sk}' error: {e}"),
                        );
                        skill_results.push(crate::models::SkillInvokeResult {
                            skill: sk.clone(),
                            applied: false,
                            method: "error".to_string(),
                            matched_label: None,
                            note: Some(e.to_string()),
                        });
                    }
                }
            }
            let _ = self.driver.append_composer_separator(conv_id, &cfg.selectors);
            let _ = self.store.update_conversation(conv_id, |c| {
                c.skill_results = skill_results.clone();
            });
        }
        let has_skill_chip = skill_results.iter().any(|s| s.applied);
        let typing_start = Instant::now();
        for step in &plan.steps {
            if matches!(step, TypingStep::Submit) {
                break;
            }
            if self.driver.real_delays() {
                let d = match step {
                    TypingStep::MovePointer { delay_ms, .. }
                    | TypingStep::InsertChar { delay_ms, .. }
                    | TypingStep::ImeCommit { delay_ms, .. }
                    | TypingStep::PasteText { delay_ms, .. }
                    | TypingStep::Backspace { delay_ms }
                    | TypingStep::NewLineShiftEnter { delay_ms }
                    | TypingStep::Pause { delay_ms, .. }
                    | TypingStep::PreSubmitPause { delay_ms } => *delay_ms,
                    TypingStep::Submit => 0,
                };
                if d > 0 {
                    thread::sleep(Duration::from_millis(d));
                }
            }
            if !matches!(
                step,
                TypingStep::Pause { .. } | TypingStep::PreSubmitPause { .. }
            ) {
                if let Err(e) = self.driver.run_typing_step(conv_id, &cfg.selectors, step) {
                    self.mark_crash_or_fail(conv_id, format!("typing step failed: {e}"));
                    return;
                }
            }
        }
        plan.telemetry.actual_duration_ms = typing_start.elapsed().as_millis() as u64;

        // Verify composer matches target text before pressing Send (guards against rich-editor quirks).
        // When an interactive `@skill` mention chip is present, NEVER call destructive `sync_input_exact`.
        if let Ok(actual) = self.driver.read_input_text(conv_id, &cfg.selectors) {
            let norm_a = actual.replace("\r\n", "\n").trim().to_string();
            let norm_e = plan.target_text.replace("\r\n", "\n").trim().to_string();
            if has_skill_chip || !skill_results.is_empty() {
                if !norm_e.is_empty() && !norm_a.contains(&norm_e) {
                    let _ = self.driver.append_composer_separator(conv_id, &cfg.selectors);
                    if let Err(e) = self.driver.run_typing_step(
                        conv_id,
                        &cfg.selectors,
                        &TypingStep::PasteText {
                            text: plan.target_text.clone(),
                            delay_ms: 0,
                        },
                    ) {
                        self.mark_crash_or_fail(conv_id, format!("non-destructive prompt append failed: {e}"));
                        return;
                    }
                    self.store.log(
                        "warn",
                        "typing",
                        Some(conv_id),
                        "Prompt text missing after @skill chip; appended via PasteText without clearing chip",
                    );
                }
            } else if norm_a != norm_e {
                match self.driver.sync_input_exact(conv_id, &cfg.selectors, &plan.target_text) {
                    Ok(()) => self.store.log(
                        "warn",
                        "typing",
                        Some(conv_id),
                        "Editor text diverged slightly during rich-text typing; synced exact prompt before submit",
                    ),
                    Err(e) => {
                        self.mark_crash_or_fail(conv_id, format!("editor sync failed before submit: {e}"));
                        return;
                    }
                }
            }
        }

        // Submit.
        if let Err(e) = self.driver.submit(conv_id, &cfg.selectors) {
            self.mark_crash_or_fail(conv_id, format!("submit failed: {e}"));
            return;
        }
        let _ = self.store.update_conversation(conv_id, |c| {
            c.state = ConversationState::WaitingResponse;
            c.typing_telemetry = Some(plan.telemetry.clone());
            c.pending_followup = None;
        });

        // 6. Wait for Gemini Web response generation to start and stabilize.
        let wait_started = Instant::now();
        let deadline = wait_started + Duration::from_secs(rec.timeout_secs);
        let stable_needed = if self.driver.real_delays() {
            Duration::from_millis(cfg.response_stable_ms)
        } else {
            Duration::from_millis(15)
        };
        let mut last_text = String::new();
        let mut last_drive_links: Vec<String> = Vec::new();
        let mut last_change = Instant::now();
        let mut saw_new_response = false;
        let mut final_url = probe.url.clone();
        let mut final_remote_id = probe.detected_remote_id.clone();
        let mut persisted_url = rec.gemini_url.clone();
        let mut persisted_remote_id = rec.remote_chat_id.clone();

        loop {
            let sleep_dur = if self.driver.real_delays() {
                let elapsed = wait_started.elapsed();
                if elapsed >= Duration::from_secs(60) {
                    Duration::from_millis(2200)
                } else if elapsed >= Duration::from_secs(15) {
                    Duration::from_millis(1500)
                } else {
                    self.driver.poll_interval()
                }
            } else {
                self.driver.poll_interval()
            };
            thread::sleep(sleep_dur);
            let poll = match self.driver.poll_response(conv_id, &cfg.selectors) {
                Ok(p) => p,
                Err(e) => {
                    self.mark_crash_or_fail(conv_id, format!("poll failed: {e}"));
                    return;
                }
            };
            if poll.login_wall {
                self.store.set_login_state(false, "登录会话已过期，请在内置浏览器重新登录", None);
                let _ = self.store.update_conversation(conv_id, |c| {
                    c.state = ConversationState::LoginRequired;
                    c.error = Some("session expired while waiting for response".into());
                });
                return;
            }
            if poll.challenge_wall {
                let _ = self.store.update_conversation(conv_id, |c| {
                    c.state = ConversationState::ChallengeRequired;
                    c.error = Some("verification challenge appeared while generating".into());
                });
                return;
            }
            if poll.rate_limited {
                let _ = self.store.update_conversation(conv_id, |c| {
                    c.state = ConversationState::RateLimited;
                    c.error = Some("rate limited while generating".into());
                });
                return;
            }
            if !poll.url.is_empty() {
                final_url = poll.url.clone();
            }
            if poll.remote_id.is_some() {
                final_remote_id = poll.remote_id.clone();
                // Only persist state.json when the URL or remote_id actually changed.
                if final_remote_id != persisted_remote_id || final_url != persisted_url {
                    persisted_remote_id = final_remote_id.clone();
                    persisted_url = final_url.clone();
                    let _ = self.store.update_conversation(conv_id, |c| {
                        c.gemini_url = final_url.clone();
                        c.remote_chat_id = final_remote_id.clone();
                    });
                }
            }

            let is_new = poll.response_count > baseline_resp_count
                || (!poll.text.is_empty() && poll.text != baseline_resp_text);
            if is_new && !poll.text.trim().is_empty() {
                saw_new_response = true;
                if poll.text != last_text || poll.drive_links != last_drive_links {
                    last_text = poll.text.clone();
                    if !poll.drive_links.is_empty() {
                        last_drive_links = poll.drive_links.clone();
                    }
                    last_change = Instant::now();
                } else if !poll.generating && last_change.elapsed() >= stable_needed {
                    break;
                }
            }
            if Instant::now() >= deadline {
                if saw_new_response && !last_text.trim().is_empty() {
                    self.store.log("warn", "timeout", Some(conv_id), "Timed out waiting for stream end; harvesting partial output");
                    break;
                } else {
                    self.mark_crash_or_fail(conv_id, "timed out waiting for Gemini Web response".into());
                    return;
                }
            }
        }

        // 7. Harvest result durably to disk BEFORE deciding whether to delete remote conversation!
        let _ = self.store.update_conversation(conv_id, |c| {
            c.state = ConversationState::Collecting;
        });

        let turn_index = rec.turns.len() + 1;
        let (artifact_path, artifact_sha, artifact_bytes) =
            match self
                .store
                .write_artifact_turn(conv_id, turn_index, &rec.title, &final_url, &last_text)
            {
                Ok(t) => t,
                Err(e) => {
                    self.mark_crash_or_fail(conv_id, format!("failed to persist artifact: {e}"));
                    return;
                }
            };

        // 8. Merge all Drive/Docs links from BOTH DOM attributes (anchors/chips/shadow DOM)
        //    and anywhere inside the response text (bare URL, markdown, redirects).
        let mut collected_drive = None;
        let links = DriveCollector::merge_drive_urls(&[&last_text], &last_drive_links);
        let exportable_links: Vec<String> = links
            .iter()
            .filter(|u| DriveCollector::is_exportable_drive_url(u))
            .cloned()
            .collect();
        let should_collect_drive = humanized.drive_artifact_tag.is_some()
            || (cfg.drive.enabled && drive_mode != DriveOutputMode::Off && !exportable_links.is_empty());
        if should_collect_drive {
            let tag_opt = humanized.drive_artifact_tag.as_deref();
            let collector = DriveCollector::new(cfg.drive.clone());
            let out_dir = ensure_artifact_subdir(&cfg.data_dir);
            let attempts = if self.driver.real_delays() {
                cfg.drive.poll_max_attempts.clamp(1, 12)
            } else {
                1
            };
            let interval = Duration::from_secs(cfg.drive.poll_interval_secs.clamp(1, 15));
            let mut last_err = None;
            for cand_url in &exportable_links {
                match self
                    .driver
                    .fetch_drive_via_webview(cand_url, None)
                    .and_then(|dl| crate::drive::save_webview_download(&dl, &out_dir))
                {
                    Ok(dref) => {
                        self.store.log(
                            "info",
                            "drive",
                            Some(conv_id),
                            format!(
                                "Collected large output from Google Drive via WebView2 session: {} ({} bytes)",
                                dref.name, dref.size_bytes
                            ),
                        );
                        collected_drive = Some(dref);
                        break;
                    }
                    Err(e) => {
                        self.store.log(
                            "warn",
                            "drive",
                            Some(conv_id),
                            format!("WebView2 Drive export failed for '{cand_url}' ({e}); trying next link or gdrive CLI fallback"),
                        );
                    }
                }
            }
            if collected_drive.is_none() {
                for attempt in 0..attempts {
                    let res = if let Some(first_url) = exportable_links.first() {
                        collector.resolve_and_collect(
                            Some(first_url),
                            tag_opt,
                            drive_folder.as_deref(),
                            &out_dir,
                            None,
                        )
                    } else if let Some(tag) = tag_opt {
                        collector.resolve_and_collect(
                            None,
                            Some(tag),
                            drive_folder.as_deref(),
                            &out_dir,
                            None,
                        )
                    } else {
                        break;
                    };
                    match res {
                        Ok(dref) => {
                            self.store.log(
                                "info",
                                "drive",
                                Some(conv_id),
                                format!("Collected large output from Google Drive: {} ({} bytes)", dref.name, dref.size_bytes),
                            );
                            collected_drive = Some(dref);
                            last_err = None;
                            break;
                        }
                        Err(e) => {
                            last_err = Some(e);
                            if attempt + 1 < attempts {
                                thread::sleep(interval);
                            }
                        }
                    }
                }
                if let Some(e) = last_err {
                    let label = tag_opt.unwrap_or("drive-link");
                    self.store.log(
                        "warn",
                        "drive",
                        Some(conv_id),
                        format!("Drive artifact '{label}' not collected automatically yet ({e}); agent may call gemini_drive_collect later"),
                    );
                }
            }
        }

        let turn_entry = ConversationTurn {
            turn_index,
            raw_prompt,
            sent_prompt: humanized.output.clone(),
            response_text: last_text.clone(),
            mode_applied,
            mode_note,
            model_applied,
            model_note: model_note.clone(),
            typing_duration_ms: plan.telemetry.actual_duration_ms,
            typo_corrections: plan.telemetry.typo_corrections,
            ime_chunks: plan.telemetry.ime_chunks,
            attachment_results: attachment_results.clone(),
            skill_results: skill_results.clone(),
            detected_drive_urls: links.clone(),
            artifact_path: Some(artifact_path.clone()),
            timestamp: Utc::now(),
        };

        let (should_auto_delete, close_tab_after_collect, remote_id_for_delete) = self
            .store
            .update_conversation(conv_id, |c| {
                c.gemini_url = final_url.clone();
                if final_remote_id.is_some() {
                    c.remote_chat_id = final_remote_id.clone();
                }
                c.latest_response = last_text.clone();
                c.artifact_path = Some(artifact_path.clone());
                c.artifact_sha256 = Some(artifact_sha.clone());
                c.artifact_bytes = artifact_bytes;
                if let Some(ref d) = collected_drive {
                    c.drive_artifact = Some(d.clone());
                }
                c.detected_drive_urls = links.clone();
                if model_applied.is_some() {
                    c.model_applied = model_applied;
                    c.model_note = model_note.clone();
                }
                c.turns.push(turn_entry);
                c.completed_at = Some(Utc::now());
                c.error = None;
                let will_delete = !c.keep_context && c.auto_delete_on_collect && c.remote_chat_id.is_some();
                let should_close = !c.keep_context && c.auto_delete_on_collect && c.remote_chat_id.is_none();
                c.state = if c.keep_context {
                    ConversationState::KeptActive
                } else if will_delete {
                    // Stay non-terminal until remote auto-delete resolves to Deleted or Collected+delete_error.
                    ConversationState::DeletingRemote
                } else {
                    ConversationState::Collected
                };
                (will_delete, should_close, c.remote_chat_id.clone())
            })
            .ok()
            .flatten()
            .unwrap_or((false, false, None));

        self.store.log(
            "info",
            "harvest",
            Some(conv_id),
            format!(
                "Collected {} chars (sha256={}..., auto_delete={})",
                last_text.chars().count(),
                &artifact_sha[..12],
                should_auto_delete
            ),
        );

        // 9. Anti-crash hygiene: promptly delete remote conversation ONLY when agent did not request keep_context!
        if should_auto_delete {
            if let Some(rid) = remote_id_for_delete {
                match self.driver.delete_remote_chat(conv_id, &rid) {
                    Ok(()) => {
                        let _ = self.driver.close_tab(conv_id);
                        let _ = self.store.update_conversation(conv_id, |c| {
                            c.deleted_remote = true;
                            c.delete_error = None;
                            c.state = ConversationState::Deleted;
                        });
                        self.store.log(
                            "info",
                            "cleanup",
                            Some(conv_id),
                            format!("Auto-deleted completed remote chat {rid} (artifact preserved locally)"),
                        );
                    }
                    Err(e) => {
                        let _ = self.store.update_conversation(conv_id, |c| {
                            c.delete_error = Some(e.to_string());
                            c.state = ConversationState::Collected;
                        });
                        self.store.log(
                            "warn",
                            "cleanup",
                            Some(conv_id),
                            format!("Harvest succeeded, but remote auto-delete failed for {rid}: {e}"),
                        );
                    }
                }
            }
        } else if close_tab_after_collect {
            let _ = self.driver.close_tab(conv_id);
        }
    }

    fn deliver_one_attachment(
        &self,
        conv_id: &str,
        cfg: &crate::config::AppConfig,
        att: &crate::models::AttachmentSpec,
        drive_links_to_append: &mut Vec<String>,
    ) -> crate::models::AttachmentResult {
        use crate::drive::{infer_mime_type, MAX_ATTACHMENT_BYTES};
        use crate::models::{AttachmentKind, AttachmentResult};

        let effective_kind = match att.kind {
            AttachmentKind::Auto => {
                if att.drive_url.as_deref().map(str::trim).is_some_and(|s| !s.is_empty())
                    && att.path.is_none()
                {
                    AttachmentKind::Drive
                } else if let Some(ref p) = att.path {
                    let mime = infer_mime_type(&p.to_string_lossy());
                    if mime.starts_with("image/") {
                        AttachmentKind::Image
                    } else {
                        AttachmentKind::File
                    }
                } else {
                    AttachmentKind::File
                }
            }
            other => other,
        };

        match effective_kind {
            AttachmentKind::DriveLink => {
                if let Some(url) = att.drive_url.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    drive_links_to_append.push(url.to_string());
                    AttachmentResult {
                        label: url.to_string(),
                        method: "drive_link".to_string(),
                        ok: true,
                        size_bytes: 0,
                        error: None,
                    }
                } else {
                    AttachmentResult {
                        label: "drive_link".to_string(),
                        method: "drive_link".to_string(),
                        ok: false,
                        size_bytes: 0,
                        error: Some("missing drive_url".to_string()),
                    }
                }
            }
            AttachmentKind::Drive => {
                let Some(url_or_id) = att.drive_url.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
                    return AttachmentResult {
                        label: "drive".to_string(),
                        method: "drive_fetch_and_paste".to_string(),
                        ok: false,
                        size_bytes: 0,
                        error: Some("missing drive_url".to_string()),
                    };
                };
                match self.driver.fetch_drive_via_webview(url_or_id, None) {
                    Ok(dl) => {
                        let base_name = att
                            .filename
                            .as_deref()
                            .filter(|s| !s.trim().is_empty())
                            .map(String::from)
                            .unwrap_or_else(|| {
                                let stem = if dl.title.trim().is_empty() {
                                    dl.file_id.clone()
                                } else {
                                    dl.title.clone()
                                };
                                let ext = dl.ext.trim().trim_start_matches('.');
                                if ext.is_empty() || stem.to_ascii_lowercase().ends_with(&format!(".{ext}")) {
                                    stem
                                } else {
                                    format!("{stem}.{ext}")
                                }
                            });
                        let mime = att
                            .mime_type
                            .as_deref()
                            .filter(|s| !s.trim().is_empty())
                            .unwrap_or_else(|| infer_mime_type(&base_name));
                        match self.driver.attach_file(conv_id, &cfg.selectors, &base_name, mime, &dl.bytes) {
                            Ok(method) => AttachmentResult {
                                label: base_name,
                                method: format!("drive_fetch+{method}"),
                                ok: true,
                                size_bytes: dl.bytes.len(),
                                error: None,
                            },
                            Err(e) => {
                                drive_links_to_append.push(dl.web_url);
                                AttachmentResult {
                                    label: base_name,
                                    method: "drive_link_fallback".to_string(),
                                    ok: true,
                                    size_bytes: dl.bytes.len(),
                                    error: Some(format!("paste failed ({e}); appended Drive link instead")),
                                }
                            }
                        }
                    }
                    Err(e) => {
                        drive_links_to_append.push(url_or_id.to_string());
                        AttachmentResult {
                            label: url_or_id.to_string(),
                            method: "drive_link_fallback".to_string(),
                            ok: false,
                            size_bytes: 0,
                            error: Some(format!("WebView2 Drive fetch failed ({e}); appended Drive URL as fallback")),
                        }
                    }
                }
            }
            AttachmentKind::File | AttachmentKind::Image | AttachmentKind::Auto => {
                let Some(ref path) = att.path else {
                    return AttachmentResult {
                        label: "local".to_string(),
                        method: "clipboard_paste".to_string(),
                        ok: false,
                        size_bytes: 0,
                        error: Some("missing local file path".to_string()),
                    };
                };
                let label = att
                    .filename
                    .clone()
                    .filter(|s| !s.trim().is_empty())
                    .or_else(|| path.file_name().map(|n| n.to_string_lossy().into_owned()))
                    .unwrap_or_else(|| "attachment.bin".to_string());
                let bytes = match std::fs::read(path) {
                    Ok(b) => b,
                    Err(e) => {
                        return AttachmentResult {
                            label,
                            method: "clipboard_paste".to_string(),
                            ok: false,
                            size_bytes: 0,
                            error: Some(format!("failed to read '{}': {e}", path.display())),
                        };
                    }
                };
                if bytes.len() > MAX_ATTACHMENT_BYTES {
                    return AttachmentResult {
                        label,
                        method: "clipboard_paste".to_string(),
                        ok: false,
                        size_bytes: bytes.len(),
                        error: Some("file exceeds 16 MB inline paste limit".to_string()),
                    };
                }
                let mime = att
                    .mime_type
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| infer_mime_type(&label));
                match self.driver.attach_file(conv_id, &cfg.selectors, &label, mime, &bytes) {
                    Ok(method) => AttachmentResult {
                        label,
                        method,
                        ok: true,
                        size_bytes: bytes.len(),
                        error: None,
                    },
                    Err(e) => AttachmentResult {
                        label,
                        method: "clipboard_paste".to_string(),
                        ok: false,
                        size_bytes: bytes.len(),
                        error: Some(e.to_string()),
                    },
                }
            }
        }
    }

    fn mark_crash_or_fail(&self, conv_id: &str, err: String) {
        let max_retries = self.store.config().max_crash_retries;
        let should_retry = self
            .store
            .update_conversation(conv_id, |c| {
                c.crash_count += 1;
                c.error = Some(err.clone());
                let can_retry = c.retry_count < max_retries
                    && ((c.pending_followup.is_some()) || (c.latest_response.is_empty() && c.remote_chat_id.is_none()));
                if can_retry {
                    c.retry_count += 1;
                    c.state = ConversationState::Queued;
                    true
                } else {
                    c.state = ConversationState::Failed;
                    c.completed_at = Some(Utc::now());
                    false
                }
            })
            .ok()
            .flatten()
            .unwrap_or(false);
        let _ = self.driver.close_tab(conv_id);
        self.store.log(
            if should_retry { "warn" } else { "error" },
            "watchdog",
            Some(conv_id),
            if should_retry {
                format!("Crash recovered, re-queued subtask: {err}")
            } else {
                format!("Subtask failed permanently: {err}")
            },
        );
    }
}
