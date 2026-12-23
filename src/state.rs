use crate::config::AppConfig;
use crate::models::{
    ConversationRecord, ConversationState, ConversationSummary, DashboardSnapshot, DomProbeResult,
    EventEntry, HealthSummary,
};
use anyhow::{Context, Result};
use chrono::Utc;
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

const MAX_EVENTS: usize = 400;

#[derive(Debug, Serialize, Deserialize)]
struct PersistedState {
    conversations: Vec<ConversationRecord>,
    next_event_id: u64,
    events: Vec<EventEntry>,
}

struct Inner {
    config: AppConfig,
    conversations: Vec<ConversationRecord>,
    events: VecDeque<EventEntry>,
    next_event_id: u64,
    active_conv_id: Option<String>,
    logged_in: bool,
    login_status_note: String,
    last_probe: Option<DomProbeResult>,
    drive_available: bool,
    drive_version: Option<String>,
    driver_kind: String,
}

#[derive(Clone)]
pub struct AppStore {
    inner: Arc<RwLock<Inner>>,
    persist_lock: Arc<parking_lot::Mutex<()>>,
    revision: Arc<AtomicU64>,
}

impl AppStore {
    pub fn new(config: AppConfig, driver_kind: impl Into<String>) -> Result<Self> {
        config.ensure_dirs()?;
        let state_path = AppConfig::state_path(&config.data_dir);
        let (mut conversations, events_vec, next_event_id) = if state_path.exists() {
            match fs::read_to_string(&state_path).and_then(|s| {
                serde_json::from_str::<PersistedState>(crate::config::strip_bom(&s))
                    .map_err(Into::into)
            }) {
                Ok(ps) => (ps.conversations, ps.events, ps.next_event_id.max(1)),
                Err(_) => (Vec::new(), Vec::new(), 1),
            }
        } else {
            (Vec::new(), Vec::new(), 1)
        };

        // Any mid-flight browser turn interrupted by process restart cannot be assumed complete;
        // surface it cleanly as Crashed (preserving URL & partial output) rather than hanging forever.
        for c in &mut conversations {
            if matches!(
                c.state,
                ConversationState::Launching
                    | ConversationState::SwitchingMode
                    | ConversationState::Typing
                    | ConversationState::WaitingResponse
                    | ConversationState::Collecting
                    | ConversationState::DeletingRemote
            ) {
                c.state = ConversationState::Crashed;
                c.error = Some("interrupted by daemon restart; inspect or retry from saved URL".into());
                c.updated_at = Utc::now();
            }
        }

        let mut events = VecDeque::with_capacity(MAX_EVENTS);
        for e in events_vec.into_iter().rev().take(MAX_EVENTS).rev() {
            events.push_back(e);
        }

        let store = Self {
            inner: Arc::new(RwLock::new(Inner {
                config,
                conversations,
                events,
                next_event_id,
                active_conv_id: None,
                logged_in: false,
                login_status_note: "等待检查登录状态 / Sign-in not checked yet".into(),
                last_probe: None,
                drive_available: false,
                drive_version: None,
                driver_kind: driver_kind.into(),
            })),
            persist_lock: Arc::new(parking_lot::Mutex::new(())),
            revision: Arc::new(AtomicU64::new(1)),
        };
        store.log("info", "core", None, "Gemini Web MCP store initialized");
        Ok(store)
    }

    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Relaxed)
    }

    fn bump_revision(&self) {
        self.revision.fetch_add(1, Ordering::Relaxed);
    }

    pub fn config(&self) -> AppConfig {
        self.inner.read().config.clone()
    }

    pub fn update_config_patch(&self, patch: &serde_json::Value) -> Result<AppConfig> {
        let cfg = {
            let mut g = self.inner.write();
            g.config.apply_patch(patch)?;
            g.config.save()?;
            g.config.clone()
        };
        self.bump_revision();
        self.log("info", "config", None, "Updated runtime configuration");
        Ok(cfg)
    }

    pub fn set_drive_status(&self, available: bool, version: Option<String>) {
        let mut g = self.inner.write();
        g.drive_available = available;
        g.drive_version = version;
        drop(g);
        self.bump_revision();
    }

    pub fn set_login_state(&self, logged_in: bool, note: impl Into<String>, probe: Option<DomProbeResult>) {
        let mut g = self.inner.write();
        g.logged_in = logged_in;
        g.login_status_note = note.into();
        if let Some(p) = probe {
            g.last_probe = Some(p);
        }
        drop(g);
        self.bump_revision();
    }

    pub fn set_active_conv(&self, conv_id: Option<String>) {
        let mut g = self.inner.write();
        g.active_conv_id = conv_id;
        drop(g);
        self.bump_revision();
    }

    pub fn active_conv_id(&self) -> Option<String> {
        self.inner.read().active_conv_id.clone()
    }

    pub fn log(
        &self,
        level: impl Into<String>,
        source: impl Into<String>,
        conv_id: Option<&str>,
        message: impl Into<String>,
    ) {
        let mut g = self.inner.write();
        let id = g.next_event_id;
        g.next_event_id += 1;
        let entry = EventEntry {
            id,
            timestamp: Utc::now(),
            level: level.into(),
            source: source.into(),
            conv_id: conv_id.map(String::from),
            message: message.into(),
        };
        g.events.push_back(entry);
        while g.events.len() > MAX_EVENTS {
            g.events.pop_front();
        }
        drop(g);
        self.bump_revision();
    }

    pub fn persist(&self) -> Result<()> {
        let _io_guard = self.persist_lock.lock();
        let (path, payload) = {
            let g = self.inner.read();
            let path = AppConfig::state_path(&g.config.data_dir);
            let ps = PersistedState {
                conversations: g.conversations.clone(),
                next_event_id: g.next_event_id,
                events: g.events.iter().cloned().collect(),
            };
            (path, serde_json::to_string_pretty(&ps)?)
        };
        let parent = path.parent().unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(parent)?;
        let tmp = parent.join(format!("state.{}.tmp", uuid::Uuid::new_v4().simple()));
        fs::write(&tmp, payload)?;
        fs::rename(&tmp, &path)?;
        Ok(())
    }

    pub fn insert_conversation(&self, conv: ConversationRecord) -> Result<()> {
        {
            let mut g = self.inner.write();
            g.conversations.push(conv);
        }
        self.persist()
    }

    pub fn update_conversation<F, R>(&self, conv_id: &str, f: F) -> Result<Option<R>>
    where
        F: FnOnce(&mut ConversationRecord) -> R,
    {
        let out = {
            let mut g = self.inner.write();
            if let Some(c) = g.conversations.iter_mut().find(|c| c.conv_id == conv_id) {
                let res = f(c);
                c.updated_at = Utc::now();
                Some(res)
            } else {
                None
            }
        };
        if out.is_some() {
            self.bump_revision();
            self.persist()?;
        }
        Ok(out)
    }

    pub fn get_conversation(&self, conv_id: &str) -> Option<ConversationRecord> {
        self.inner
            .read()
            .conversations
            .iter()
            .find(|c| c.conv_id == conv_id)
            .cloned()
    }

    pub fn list_conversations(
        &self,
        parent_task_id: Option<&str>,
        state_filter: Option<ConversationState>,
    ) -> Vec<ConversationRecord> {
        self.inner
            .read()
            .conversations
            .iter()
            .filter(|c| parent_task_id.is_none_or(|p| c.parent_task_id == p))
            .filter(|c| state_filter.is_none_or(|s| c.state == s))
            .cloned()
            .collect()
    }

    pub fn list_conversation_summaries(
        &self,
        parent_task_id: Option<&str>,
        state_filter: Option<ConversationState>,
    ) -> Vec<ConversationSummary> {
        self.inner
            .read()
            .conversations
            .iter()
            .filter(|c| parent_task_id.is_none_or(|p| c.parent_task_id == p))
            .filter(|c| state_filter.is_none_or(|s| c.state == s))
            .map(ConversationSummary::from)
            .collect()
    }

    pub fn remove_local_conversation(&self, conv_id: &str) -> Result<bool> {
        let removed = {
            let mut g = self.inner.write();
            let before = g.conversations.len();
            g.conversations.retain(|c| c.conv_id != conv_id);
            if g.active_conv_id.as_deref() == Some(conv_id) {
                g.active_conv_id = None;
            }
            g.conversations.len() != before
        };
        if removed {
            self.bump_revision();
            self.persist()?;
        }
        Ok(removed)
    }

    pub fn live_slots_used(&self) -> usize {
        self.inner
            .read()
            .conversations
            .iter()
            .filter(|c| c.state.occupies_live_slot())
            .count()
    }

    /// Save collected response atomically into `data/artifacts/<conv_id>.md`
    /// and return `(artifact_path, sha256_hex, size_bytes)`.
    pub fn write_artifact(&self, conv_id: &str, title: &str, url: &str, content: &str) -> Result<(PathBuf, String, usize)> {
        let artifacts_dir = AppConfig::artifacts_dir(&self.inner.read().config.data_dir);
        fs::create_dir_all(&artifacts_dir)?;
        let safe_id: String = conv_id
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
            .collect();
        let file_name = if safe_id.is_empty() {
            "artifact.md".to_string()
        } else {
            format!("{safe_id}.md")
        };
        let path = artifacts_dir.join(file_name);
        let tmp = artifacts_dir.join(format!("{}.tmp", uuid::Uuid::new_v4().simple()));
        let full = format!(
            "---\nconv_id: {conv_id}\ntitle: {}\ngemini_url: {url}\ncollected_at: {}\n---\n\n{content}\n",
            title.replace('\n', " "),
            Utc::now().to_rfc3339()
        );
        let bytes = full.as_bytes();
        let mut hasher = Sha256::new();
        hasher.update(bytes);
        let sha = hex::encode(hasher.finalize());
        fs::write(&tmp, bytes).with_context(|| format!("write temp artifact {:?}", tmp))?;
        fs::rename(&tmp, &path).with_context(|| format!("rename artifact {:?}", path))?;
        Ok((path, sha, bytes.len()))
    }

    /// Validate that a set of subtask IDs are unique and `depends_on` edges form a DAG (no cycles).
    pub fn validate_dag(specs: &[(String, Vec<String>)]) -> Result<()> {
        let mut ids: HashSet<&str> = HashSet::with_capacity(specs.len());
        for (id, _) in specs {
            if !ids.insert(id.as_str()) {
                anyhow::bail!("duplicate subtask_id '{id}' in batch");
            }
        }
        let mut adj: HashMap<&str, Vec<&str>> = HashMap::new();
        for (id, deps) in specs {
            for dep in deps {
                if !ids.contains(dep.as_str()) {
                    // External dependency allowed only if checked at runtime; don't crash on cross-batch deps.
                    continue;
                }
                adj.entry(id.as_str()).or_default().push(dep.as_str());
            }
        }
        fn dfs<'a>(
            u: &'a str,
            adj: &HashMap<&'a str, Vec<&'a str>>,
            color: &mut HashMap<&'a str, u8>,
        ) -> bool {
            color.insert(u, 1);
            if let Some(nexts) = adj.get(u) {
                for &v in nexts {
                    match color.get(v).copied().unwrap_or(0) {
                        1 => return false,
                        0 if !dfs(v, adj, color) => return false,
                        _ => {}
                    }
                }
            }
            color.insert(u, 2);
            true
        }
        let mut color = HashMap::new();
        for (id, _) in specs {
            if color.get(id.as_str()).copied().unwrap_or(0) == 0 && !dfs(id.as_str(), &adj, &mut color)
            {
                anyhow::bail!("dependency cycle detected involving subtask '{id}'");
            }
        }
        Ok(())
    }

    /// Find queued/waiting-dep conversations ready to launch, sorted by priority desc then FIFO.
    pub fn next_launchable(&self, available_slots: usize) -> Vec<String> {
        if available_slots == 0 {
            return Vec::new();
        }
        let g = self.inner.read();
        let done_ids: HashSet<String> = g
            .conversations
            .iter()
            .filter(|c| {
                matches!(
                    c.state,
                    ConversationState::Collected
                        | ConversationState::KeptActive
                        | ConversationState::Deleted
                )
            })
            .flat_map(|c| [c.conv_id.clone(), c.subtask_id.clone()])
            .collect();

        let failed_ids: HashSet<String> = g
            .conversations
            .iter()
            .filter(|c| matches!(c.state, ConversationState::Failed))
            .flat_map(|c| [c.conv_id.clone(), c.subtask_id.clone()])
            .collect();

        let mut candidates: Vec<&ConversationRecord> = g
            .conversations
            .iter()
            .filter(|c| {
                matches!(c.state, ConversationState::Queued | ConversationState::WaitingDeps)
            })
            .filter(|c| {
                c.depends_on.iter().all(|d| done_ids.contains(d))
                    && !c.depends_on.iter().any(|d| failed_ids.contains(d))
            })
            .collect();

        candidates.sort_by(|a, b| {
            b.priority
                .cmp(&a.priority)
                .then_with(|| a.created_at.cmp(&b.created_at))
        });

        candidates
            .into_iter()
            .take(available_slots)
            .map(|c| c.conv_id.clone())
            .collect()
    }

    /// Mark queued tasks blocked on a permanently failed dependency as Failed.
    pub fn propagate_failed_deps(&self) -> Result<Vec<String>> {
        let affected = {
            let mut g = self.inner.write();
            let failed_ids: HashSet<String> = g
                .conversations
                .iter()
                .filter(|c| matches!(c.state, ConversationState::Failed))
                .flat_map(|c| [c.conv_id.clone(), c.subtask_id.clone()])
                .collect();
            let mut newly_failed = Vec::new();
            for c in &mut g.conversations {
                if matches!(c.state, ConversationState::Queued | ConversationState::WaitingDeps) {
                    if let Some(bad) = c.depends_on.iter().find(|d| failed_ids.contains(*d)) {
                        c.state = ConversationState::Failed;
                        c.error = Some(format!("upstream dependency '{bad}' failed"));
                        c.completed_at = Some(Utc::now());
                        c.updated_at = Utc::now();
                        newly_failed.push(c.conv_id.clone());
                    }
                }
            }
            newly_failed
        };
        if !affected.is_empty() {
            self.persist()?;
        }
        Ok(affected)
    }

    /// Gather upstream outputs for dependent subtasks requesting `inject_upstream_outputs`.
    pub fn upstream_summary(&self, dep_ids: &[String], max_chars_each: usize) -> String {
        let g = self.inner.read();
        let mut sections = Vec::new();
        for dep in dep_ids {
            if let Some(c) = g
                .conversations
                .iter()
                .find(|x| x.subtask_id == *dep || x.conv_id == *dep)
            {
                let snippet: String = c.latest_response.chars().take(max_chars_each).collect();
                let drive_note = c
                    .drive_artifact
                    .as_ref()
                    .map(|d| format!("\n(Google Drive artifact saved at: {})", d.local_path.display()))
                    .unwrap_or_default();
                sections.push(format!(
                    "[Upstream {dep} - {} ({})]\n{snippet}{drive_note}",
                    c.title, c.gemini_url
                ));
            }
        }
        sections.join("\n\n")
    }

    fn conversation_counts(conversations: &[ConversationRecord]) -> (usize, usize, usize, usize, usize) {
        let live_slots_used = conversations
            .iter()
            .filter(|c| c.state.occupies_live_slot())
            .count();
        let kept_conversations = conversations
            .iter()
            .filter(|c| c.keep_context && !c.deleted_remote)
            .count();
        let deleted_conversations = conversations.iter().filter(|c| c.deleted_remote).count();
        let failed_conversations = conversations
            .iter()
            .filter(|c| {
                matches!(
                    c.state,
                    ConversationState::Failed | ConversationState::Crashed
                )
            })
            .count();
        let queued_conversations = conversations
            .iter()
            .filter(|c| {
                matches!(c.state, ConversationState::Queued | ConversationState::WaitingDeps)
            })
            .count();
        (
            live_slots_used,
            kept_conversations,
            deleted_conversations,
            failed_conversations,
            queued_conversations,
        )
    }

    pub fn health_summary(
        &self,
        bridge_port: u16,
        include_conversations: bool,
        events_limit: usize,
        include_config: bool,
    ) -> HealthSummary {
        let g = self.inner.read();
        let (
            live_slots_used,
            kept_conversations,
            deleted_conversations,
            failed_conversations,
            queued_conversations,
        ) = Self::conversation_counts(&g.conversations);
        let events_total = g.events.len();
        let clamped_events = events_limit.min(MAX_EVENTS);
        let conversations = if include_conversations {
            Some(g.conversations.iter().map(ConversationSummary::from).collect())
        } else {
            None
        };
        let events = if clamped_events > 0 {
            let skip = events_total.saturating_sub(clamped_events);
            Some(g.events.iter().skip(skip).cloned().collect())
        } else {
            None
        };
        let config = if include_config {
            Some(g.config.clone())
        } else {
            None
        };

        HealthSummary {
            daemon_running: true,
            driver_kind: g.driver_kind.clone(),
            bridge_url: format!("http://{}:{}", g.config.bridge_host, bridge_port),
            logged_in: g.logged_in,
            login_status_note: g.login_status_note.clone(),
            active_conv_id: g.active_conv_id.clone(),
            live_slots_used,
            max_concurrency: g.config.max_concurrency,
            total_conversations: g.conversations.len(),
            kept_conversations,
            deleted_conversations,
            failed_conversations,
            queued_conversations,
            drive_available: g.drive_available,
            drive_version: g.drive_version.clone(),
            last_probe: g.last_probe.clone(),
            events_total,
            conversations_omitted: !include_conversations,
            events_omitted: events_total > clamped_events,
            config_omitted: !include_config,
            conversations,
            events,
            config,
        }
    }

    pub fn snapshot(&self, bridge_port: u16) -> DashboardSnapshot {
        let g = self.inner.read();
        let (
            live_slots_used,
            kept_conversations,
            deleted_conversations,
            failed_conversations,
            queued_conversations,
        ) = Self::conversation_counts(&g.conversations);

        DashboardSnapshot {
            daemon_running: true,
            driver_kind: g.driver_kind.clone(),
            bridge_url: format!("http://{}:{}", g.config.bridge_host, bridge_port),
            logged_in: g.logged_in,
            login_status_note: g.login_status_note.clone(),
            active_conv_id: g.active_conv_id.clone(),
            live_slots_used,
            max_concurrency: g.config.max_concurrency,
            total_conversations: g.conversations.len(),
            kept_conversations,
            deleted_conversations,
            failed_conversations,
            queued_conversations,
            drive_available: g.drive_available,
            drive_version: g.drive_version.clone(),
            last_probe: g.last_probe.clone(),
            conversations: g.conversations.clone(),
            events: g.events.iter().cloned().collect(),
            config: g.config.clone(),
        }
    }
}
