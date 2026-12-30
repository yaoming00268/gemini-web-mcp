use crate::config::AppConfig;
use crate::models::{
    ConversationRecord, ConversationState, ConversationSummary, DashboardSnapshot, DomProbeResult,
    EventEntry, FallbackSignal, HealthSummary,
};
use anyhow::{Context, Result};
use chrono::Utc;
use parking_lot::{Condvar, Mutex, RwLock};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

const MAX_EVENTS: usize = 400;

#[derive(Debug, Serialize)]
struct PersistedStateRef<'a> {
    conversations: &'a [ConversationRecord],
    next_event_id: u64,
    events: Vec<&'a EventEntry>,
}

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
    drive_cli_installed: bool,
    drive_cli_authenticated: bool,
    drive_auth_note: Option<String>,
    drive_version: Option<String>,
    open_tabs: usize,
    visible_tabs: usize,
    driver_kind: String,
}

#[derive(Clone)]
pub struct AppStore {
    inner: Arc<RwLock<Inner>>,
    persist_lock: Arc<Mutex<()>>,
    revision: Arc<AtomicU64>,
    rev_notify: Arc<(Mutex<u64>, Condvar)>,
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
                drive_cli_installed: false,
                drive_cli_authenticated: false,
                drive_auth_note: None,
                drive_version: None,
                open_tabs: 0,
                visible_tabs: 0,
                driver_kind: driver_kind.into(),
            })),
            persist_lock: Arc::new(Mutex::new(())),
            revision: Arc::new(AtomicU64::new(1)),
            rev_notify: Arc::new((Mutex::new(1), Condvar::new())),
        };
        store.log("info", "core", None, "Gemini Web MCP store initialized");
        Ok(store)
    }

    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Acquire)
    }

    fn bump_revision(&self) {
        let (lock, cvar) = &*self.rev_notify;
        let mut guard = lock.lock();
        *guard += 1;
        self.revision.store(*guard, Ordering::Release);
        cvar.notify_all();
    }

    /// Sleep until store revision advances past `seen` or `max_wait` elapses.
    /// Allows `wait_for_conversation` / `wait_for_batch` to return immediately on completion.
    pub fn wait_revision_since(&self, seen: u64, max_wait: Duration) -> u64 {
        let (lock, cvar) = &*self.rev_notify;
        let mut guard = lock.lock();
        if *guard == seen {
            cvar.wait_for(&mut guard, max_wait);
        }
        *guard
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
        g.drive_cli_installed = available;
        g.drive_cli_authenticated = available;
        g.drive_auth_note = None;
        g.drive_version = version;
        drop(g);
        self.bump_revision();
    }

    pub fn set_drive_probe_status(&self, status: crate::drive::DriveProbeStatus) {
        let mut g = self.inner.write();
        g.drive_cli_installed = status.installed;
        g.drive_cli_authenticated = status.authenticated;
        g.drive_auth_note = status.auth_note;
        g.drive_version = status.version;
        drop(g);
        self.bump_revision();
    }

    pub fn set_login_state(&self, logged_in: bool, note: impl Into<String>, probe: Option<DomProbeResult>) {
        let mut g = self.inner.write();
        if let Some(p) = probe {
            // Transient hydrating probes (blank OR composer visible before OneBar account marker mounts)
            // must NOT clobber an already-verified signed-in state. Real login/challenge/rate walls still update.
            let is_hydrating_non_wall = !p.logged_in
                && !p.login_wall
                && !p.challenge_wall
                && !p.rate_limited;
            if is_hydrating_non_wall && g.logged_in {
                return;
            }
            // Keep top-level logged_in strictly consistent with the stored probe snapshot.
            g.logged_in = logged_in && p.logged_in && !p.login_wall;
            g.last_probe = Some(p);
        } else {
            g.logged_in = logged_in;
        }
        g.login_status_note = note.into();
        drop(g);
        self.bump_revision();
    }

    pub fn set_tab_render_stats(&self, open_tabs: usize, visible_tabs: usize) {
        let mut g = self.inner.write();
        if g.open_tabs != open_tabs || g.visible_tabs != visible_tabs {
            g.open_tabs = open_tabs;
            g.visible_tabs = visible_tabs;
            drop(g);
            self.bump_revision();
        }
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
            // Compact persisted copies to avoid triple redundancy (latest_response + turns[] + artifacts/)
            // and verbose typing waveforms on already-terminal records.
            let compacted: Vec<ConversationRecord> = g
                .conversations
                .iter()
                .map(compact_for_persist)
                .collect();
            let ps = PersistedStateRef {
                conversations: &compacted,
                next_event_id: g.next_event_id,
                events: g.events.iter().collect(),
            };
            // Compact JSON reduces CPU serialization time and disk footprint vs pretty-printed.
            (path, serde_json::to_vec(&ps)?)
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
        let res = self.persist();
        self.bump_revision();
        res
    }

    /// Atomically validate conversation state, check live slot availability, and mutate
    /// under a single write lock (eliminates TOCTOU races in follow-up / retry / cancel).
    pub fn atomic_conversation_op<F, R>(&self, conv_id: &str, f: F) -> Result<R>
    where
        F: FnOnce(&mut ConversationRecord, usize, &AppConfig) -> Result<R>,
    {
        let out = {
            let mut g = self.inner.write();
            let live_used = g
                .conversations
                .iter()
                .filter(|c| c.state.occupies_live_slot())
                .count();
            let cfg = g.config.clone();
            let conv = g
                .conversations
                .iter_mut()
                .find(|c| c.conv_id == conv_id)
                .ok_or_else(|| anyhow::anyhow!("conversation not found: {conv_id}"))?;
            let res = f(conv, live_used, &cfg)?;
            conv.updated_at = Utc::now();
            res
        };
        let persist_res = self.persist();
        self.bump_revision();
        persist_res?;
        Ok(out)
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
            // Persist to disk BEFORE bumping revision so any waiter woken by bump_revision()
            // observes durable state.json on disk immediately.
            let persist_res = self.persist();
            self.bump_revision();
            persist_res?;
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

    /// Return a conversation record, transparently re-hydrating `latest_response` from `artifact_path`
    /// if the persisted `state.json` copy was compacted across a daemon restart.
    pub fn get_conversation_hydrated(&self, conv_id: &str) -> Option<ConversationRecord> {
        let mut rec = self.get_conversation(conv_id)?;
        hydrate_from_artifact(&mut rec);
        Some(rec)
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
            let persist_res = self.persist();
            self.bump_revision();
            persist_res?;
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

    pub fn has_queued_work(&self) -> bool {
        self.inner.read().conversations.iter().any(|c| {
            matches!(
                c.state,
                ConversationState::Queued | ConversationState::WaitingDeps
            )
        })
    }

    /// Save collected response atomically into `data/artifacts/<conv_id>.md` (turn 1)
    /// or `data/artifacts/<conv_id>_t<turn>.md` (follow-up turns) and return
    /// `(artifact_path, sha256_hex, size_bytes)` without overwriting prior turn outputs.
    pub fn write_artifact_turn(
        &self,
        conv_id: &str,
        turn_index: usize,
        title: &str,
        url: &str,
        content: &str,
    ) -> Result<(PathBuf, String, usize)> {
        let artifacts_dir = AppConfig::artifacts_dir(&self.inner.read().config.data_dir);
        fs::create_dir_all(&artifacts_dir)?;
        let safe_id: String = conv_id
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
            .collect();
        let turn = turn_index.max(1);
        let file_name = if safe_id.is_empty() {
            if turn == 1 {
                "artifact.md".to_string()
            } else {
                format!("artifact_t{turn}.md")
            }
        } else if turn == 1 {
            format!("{safe_id}.md")
        } else {
            format!("{safe_id}_t{turn}.md")
        };
        let path = artifacts_dir.join(file_name);
        let tmp = artifacts_dir.join(format!("{}.tmp", uuid::Uuid::new_v4().simple()));
        let full = format!(
            "---\nconv_id: {conv_id}\nturn: {turn}\ntitle: {}\ngemini_url: {url}\ncollected_at: {}\n---\n\n{content}\n",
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

    /// Save collected response atomically into `data/artifacts/<conv_id>.md`
    /// and return `(artifact_path, sha256_hex, size_bytes)`.
    pub fn write_artifact(&self, conv_id: &str, title: &str, url: &str, content: &str) -> Result<(PathBuf, String, usize)> {
        self.write_artifact_turn(conv_id, 1, title, url, content)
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

    fn resolve_dep<'a>(
        conversations: &'a [ConversationRecord],
        parent_task_id: &str,
        dep: &str,
    ) -> Option<&'a ConversationRecord> {
        // Prefer exact conv_id match (newest first), then same-batch subtask_id match (newest first).
        // Never allow subtask_id from a different parent_task_id batch to pollute this DAG.
        conversations
            .iter()
            .rev()
            .find(|c| c.conv_id == dep)
            .or_else(|| {
                conversations
                    .iter()
                    .rev()
                    .find(|c| c.parent_task_id == parent_task_id && c.subtask_id == dep)
            })
    }

    fn is_dep_done(state: ConversationState) -> bool {
        matches!(
            state,
            ConversationState::Collected
                | ConversationState::KeptActive
                | ConversationState::Deleted
        )
    }

    fn is_dep_failed(state: ConversationState) -> bool {
        matches!(
            state,
            ConversationState::Failed
                | ConversationState::Crashed
                | ConversationState::Cancelled
                | ConversationState::ChallengeRequired
                | ConversationState::LoginRequired
                | ConversationState::RateLimited
        )
    }

    /// Find queued/waiting-dep conversations ready to launch, sorted by priority desc then FIFO.
    pub fn next_launchable(&self, available_slots: usize) -> Vec<String> {
        if available_slots == 0 {
            return Vec::new();
        }
        let g = self.inner.read();
        let mut candidates: Vec<&ConversationRecord> = g
            .conversations
            .iter()
            .filter(|c| {
                matches!(c.state, ConversationState::Queued | ConversationState::WaitingDeps)
            })
            .filter(|c| {
                c.depends_on.iter().all(|d| {
                    Self::resolve_dep(&g.conversations, &c.parent_task_id, d)
                        .is_some_and(|dep_rec| Self::is_dep_done(dep_rec.state))
                }) && !c.depends_on.iter().any(|d| {
                    Self::resolve_dep(&g.conversations, &c.parent_task_id, d)
                        .is_some_and(|dep_rec| Self::is_dep_failed(dep_rec.state))
                })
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

    /// Mark queued tasks blocked on a failed/crashed/cancelled/walled dependency as Failed.
    /// Runs to fixed point so multi-hop DAG chains (A -> B -> C) propagate in a single pass.
    pub fn propagate_failed_deps(&self) -> Result<Vec<String>> {
        let affected = {
            let mut g = self.inner.write();
            let mut newly_failed = Vec::new();
            loop {
                // Build scoped latest-state lookup maps (newest record wins).
                let mut state_by_conv: HashMap<String, ConversationState> = HashMap::new();
                let mut state_by_scoped_sub: HashMap<(String, String), ConversationState> =
                    HashMap::new();
                for c in &g.conversations {
                    state_by_conv.insert(c.conv_id.clone(), c.state);
                    state_by_scoped_sub
                        .insert((c.parent_task_id.clone(), c.subtask_id.clone()), c.state);
                }

                let mut pass_failed = 0usize;
                for c in &mut g.conversations {
                    if matches!(c.state, ConversationState::Queued | ConversationState::WaitingDeps) {
                        let bad_dep = c.depends_on.iter().find_map(|d| {
                            let st = state_by_conv.get(d).copied().or_else(|| {
                                state_by_scoped_sub
                                    .get(&(c.parent_task_id.clone(), d.clone()))
                                    .copied()
                            });
                            st.filter(|s| Self::is_dep_failed(*s)).map(|s| (d.clone(), s))
                        });
                        if let Some((bad, st)) = bad_dep {
                            c.state = ConversationState::Failed;
                            c.error = Some(format!(
                                "upstream dependency '{bad}' did not complete ({st:?})"
                            ));
                            c.completed_at = Some(Utc::now());
                            c.updated_at = Utc::now();
                            newly_failed.push(c.conv_id.clone());
                            pass_failed += 1;
                        }
                    }
                }
                if pass_failed == 0 {
                    break;
                }
            }
            newly_failed
        };
        if !affected.is_empty() {
            let persist_res = self.persist();
            self.bump_revision();
            persist_res?;
        }
        Ok(affected)
    }

    /// Resolve upstream records scoped to `parent_task_id` (newest matching record wins).
    pub fn upstream_records(
        &self,
        parent_task_id: &str,
        dep_ids: &[String],
    ) -> Vec<(String, ConversationRecord)> {
        let g = self.inner.read();
        let mut out = Vec::new();
        for dep in dep_ids {
            if let Some(c) = Self::resolve_dep(&g.conversations, parent_task_id, dep) {
                out.push((dep.clone(), c.clone()));
            }
        }
        out
    }

    /// Gather upstream outputs for dependent subtasks requesting `inject_upstream_outputs`.
    pub fn upstream_summary(
        &self,
        parent_task_id: &str,
        dep_ids: &[String],
        max_chars_each: usize,
    ) -> String {
        let g = self.inner.read();
        let mut sections = Vec::new();
        for dep in dep_ids {
            if let Some(c) = Self::resolve_dep(&g.conversations, parent_task_id, dep) {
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

        // Only treat recent wall records (last 30 minutes) or live probe walls as active;
        // older resolved/historical failures must not permanently pin fallback_recommended=true.
        const ACTIVE_WALL_SECS: i64 = 30 * 60;
        let now = Utc::now();
        let is_recent = |dt: chrono::DateTime<Utc>| now.signed_duration_since(dt).num_seconds() <= ACTIVE_WALL_SECS;

        let mut challenge_total = 0usize;
        let mut login_total = 0usize;
        let mut rate_total = 0usize;
        let mut active_challenge_ids = Vec::new();
        let mut active_login_ids = Vec::new();
        let mut active_rate_ids = Vec::new();
        for c in &g.conversations {
            match c.state {
                ConversationState::ChallengeRequired => {
                    challenge_total += 1;
                    if is_recent(c.updated_at) {
                        active_challenge_ids.push(c.conv_id.clone());
                    }
                }
                ConversationState::LoginRequired => {
                    login_total += 1;
                    if is_recent(c.updated_at) {
                        active_login_ids.push(c.conv_id.clone());
                    }
                }
                ConversationState::RateLimited => {
                    rate_total += 1;
                    if is_recent(c.updated_at) {
                        active_rate_ids.push(c.conv_id.clone());
                    }
                }
                _ => {}
            }
        }
        let active_challenge_count = active_challenge_ids.len();
        let active_login_count = active_login_ids.len();
        let active_rate_limited_count = active_rate_ids.len();
        let historical_challenge_count = challenge_total.saturating_sub(active_challenge_count);
        let historical_login_count = login_total.saturating_sub(active_login_count);
        let historical_rate_limited_count = rate_total.saturating_sub(active_rate_limited_count);

        let probe_challenge = g.last_probe.as_ref().is_some_and(|p| p.challenge_wall);
        let probe_login = g.last_probe.as_ref().is_some_and(|p| p.login_wall);
        let probe_rate = g.last_probe.as_ref().is_some_and(|p| p.rate_limited);
        let fallback = if probe_challenge || !active_challenge_ids.is_empty() {
            FallbackSignal {
                fallback_recommended: true,
                fallback_reason: Some("challenge_required".to_string()),
                retryable: false,
                affected_conv_ids: active_challenge_ids,
            }
        } else if probe_login || !active_login_ids.is_empty() {
            FallbackSignal {
                fallback_recommended: true,
                fallback_reason: Some("login_required".to_string()),
                retryable: false,
                affected_conv_ids: active_login_ids,
            }
        } else if probe_rate || !active_rate_ids.is_empty() {
            FallbackSignal {
                fallback_recommended: true,
                fallback_reason: Some("rate_limited".to_string()),
                retryable: true,
                affected_conv_ids: active_rate_ids,
            }
        } else {
            FallbackSignal::default()
        };
        let webview2_fallback = g.driver_kind == "webview2";
        let drive_available = g.drive_cli_installed && g.drive_cli_authenticated;
        let effective_logged_in = g
            .last_probe
            .as_ref()
            .map_or(g.logged_in, |p| g.logged_in && p.logged_in && !p.login_wall);

        HealthSummary {
            daemon_running: true,
            driver_kind: g.driver_kind.clone(),
            bridge_url: format!("http://{}:{}", g.config.bridge_host, bridge_port),
            logged_in: effective_logged_in,
            login_status_note: g.login_status_note.clone(),
            active_conv_id: g.active_conv_id.clone(),
            live_slots_used,
            max_concurrency: g.config.max_concurrency,
            max_concurrency_cap: crate::config::MAX_CONCURRENCY_CAP,
            total_conversations: g.conversations.len(),
            kept_conversations,
            deleted_conversations,
            failed_conversations,
            queued_conversations,
            challenge_required_conversations: challenge_total,
            login_required_conversations: login_total,
            rate_limited_conversations: rate_total,
            active_challenge_count,
            active_login_count,
            active_rate_limited_count,
            historical_challenge_count,
            historical_login_count,
            historical_rate_limited_count,
            fallback,
            drive_available,
            drive_cli_installed: g.drive_cli_installed,
            drive_cli_authenticated: g.drive_cli_authenticated,
            drive_auth_note: enrich_drive_auth_note(
                g.drive_auth_note.clone(),
                g.drive_cli_authenticated,
                webview2_fallback,
            ),
            webview2_drive_fallback: webview2_fallback,
            drive_version: g.drive_version.clone(),
            open_tabs: g.open_tabs,
            visible_tabs: g.visible_tabs,
            hidden_tabs: g.open_tabs.saturating_sub(g.visible_tabs),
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
        let webview2_fallback = g.driver_kind == "webview2";
        let drive_available = g.drive_cli_installed && g.drive_cli_authenticated;
        let effective_logged_in = g
            .last_probe
            .as_ref()
            .map_or(g.logged_in, |p| g.logged_in && p.logged_in && !p.login_wall);

        DashboardSnapshot {
            daemon_running: true,
            driver_kind: g.driver_kind.clone(),
            bridge_url: format!("http://{}:{}", g.config.bridge_host, bridge_port),
            logged_in: effective_logged_in,
            login_status_note: g.login_status_note.clone(),
            active_conv_id: g.active_conv_id.clone(),
            live_slots_used,
            max_concurrency: g.config.max_concurrency,
            max_concurrency_cap: crate::config::MAX_CONCURRENCY_CAP,
            total_conversations: g.conversations.len(),
            kept_conversations,
            deleted_conversations,
            failed_conversations,
            queued_conversations,
            drive_available,
            drive_cli_installed: g.drive_cli_installed,
            drive_cli_authenticated: g.drive_cli_authenticated,
            drive_auth_note: enrich_drive_auth_note(
                g.drive_auth_note.clone(),
                g.drive_cli_authenticated,
                webview2_fallback,
            ),
            webview2_drive_fallback: webview2_fallback,
            drive_version: g.drive_version.clone(),
            open_tabs: g.open_tabs,
            visible_tabs: g.visible_tabs,
            hidden_tabs: g.open_tabs.saturating_sub(g.visible_tabs),
            last_probe: g.last_probe.clone(),
            conversations: g.conversations.clone(),
            events: g.events.iter().cloned().collect(),
            config: g.config.clone(),
        }
    }
}

pub const COMPACT_ARTIFACT_MARKER: &str = "...[compacted in state.json; see artifact file]";
const COMPACT_PROMPT_MARKER: &str = "...[prompt compacted in state.json]";

fn truncate_with_marker(s: &str, max_chars: usize, marker: &str) -> String {
    if s.chars().count() <= max_chars {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max_chars).collect();
    out.push_str(marker);
    out
}

/// Strip YAML frontmatter written by `write_artifact_turn` (`---\n...\n---\n\n`) and return the body.
fn enrich_drive_auth_note(
    note: Option<String>,
    authenticated: bool,
    webview2_fallback: bool,
) -> Option<String> {
    if !authenticated && webview2_fallback {
        let base = note
            .as_deref()
            .unwrap_or("gdrive CLI not authenticated");
        Some(format!(
            "{base}. Explicit Drive/Docs URLs returned in replies still auto-collect via the logged-in WebView2 session; run `gdrive auth login` (or set GCLI_ACCESS_TOKEN) only for gemini_drive_list / tag-based search."
        ))
    } else {
        note
    }
}

fn read_artifact_body(path: &Path) -> Option<String> {
    let raw = fs::read_to_string(path).ok()?;
    let body = if let Some(rest) = raw.strip_prefix("---\n") {
        if let Some(end_idx) = rest.find("\n---\n") {
            let after = &rest[end_idx + "\n---\n".len()..];
            after.strip_prefix('\n').unwrap_or(after)
        } else {
            raw.as_str()
        }
    } else if let Some(rest) = raw.strip_prefix("---\r\n") {
        if let Some(end_idx) = rest.find("\r\n---\r\n") {
            let after = &rest[end_idx + "\r\n---\r\n".len()..];
            after.strip_prefix("\r\n").unwrap_or(after)
        } else {
            raw.as_str()
        }
    } else {
        raw.as_str()
    };
    Some(body.trim_end_matches(['\r', '\n']).to_string())
}

/// Re-hydrate compacted `latest_response` (and compacted turn response bodies) from saved artifact files.
pub fn hydrate_from_artifact(rec: &mut ConversationRecord) {
    if rec.latest_response.ends_with(COMPACT_ARTIFACT_MARKER) {
        if let Some(ref p) = rec.artifact_path {
            if let Some(body) = read_artifact_body(p) {
                rec.latest_response = body;
            }
        }
    }
    for t in &mut rec.turns {
        if t.response_text.ends_with(COMPACT_ARTIFACT_MARKER) {
            let path = t.artifact_path.as_ref().or(rec.artifact_path.as_ref());
            if let Some(p) = path {
                if let Some(body) = read_artifact_body(p) {
                    t.response_text = body;
                }
            }
        }
    }
}

fn compact_for_persist(c: &ConversationRecord) -> ConversationRecord {
    let mut copy = c.clone();
    // Avoid duplicating full multi-KB response text across latest_response + turns[] + artifacts/.
    let has_artifact = copy.artifact_path.is_some();
    if has_artifact && copy.latest_response.chars().count() > 32_768 {
        copy.latest_response =
            truncate_with_marker(&copy.latest_response, 32_768, COMPACT_ARTIFACT_MARKER);
    }
    for t in &mut copy.turns {
        if (t.artifact_path.is_some() || has_artifact) && t.response_text.chars().count() > 1500 {
            t.response_text =
                truncate_with_marker(&t.response_text, 1500, COMPACT_ARTIFACT_MARKER);
        }
        if copy.state.is_terminal() {
            if t.sent_prompt.chars().count() > 4000 {
                t.sent_prompt = truncate_with_marker(&t.sent_prompt, 4000, COMPACT_PROMPT_MARKER);
            }
            if t.raw_prompt.chars().count() > 4000 {
                t.raw_prompt = truncate_with_marker(&t.raw_prompt, 4000, COMPACT_PROMPT_MARKER);
            }
        }
    }
    if copy.state.is_terminal() {
        if copy.raw_prompt.chars().count() > 16_384 {
            copy.raw_prompt = truncate_with_marker(&copy.raw_prompt, 16_384, COMPACT_PROMPT_MARKER);
        }
        if copy.sent_prompt.chars().count() > 16_384 {
            copy.sent_prompt =
                truncate_with_marker(&copy.sent_prompt, 16_384, COMPACT_PROMPT_MARKER);
        }
        if let Some(ref mut tel) = copy.typing_telemetry {
            tel.delay_samples_ms.clear();
            tel.pointer_path.clear();
        }
    }
    copy
}
