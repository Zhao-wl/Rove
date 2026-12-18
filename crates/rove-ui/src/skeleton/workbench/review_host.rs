//! Review Workbench host integration (`Workbench::review`).
//!
//! Coordinates:
//! - Lazy activation (zero cold-start cost: neither `ReviewEngine::analyze` nor WebView2 runs
//!   until the user opens the Review container or invokes a `rove.review.*` command).
//! - Background `ReviewEngine::analyze` with generation counter & `Cancellation`.
//! - F4 Virtual Layer peeling persisted via `ReviewProgressStore` + live ActivityBar badge.
//! - F2 Heatmap & F3 Refactor Fold overlays attached to `CodeView` + pure-icon EditorTitle bar.
//! - F1 / F5 / F6 Review Canvas virtual editor tab (`rove-review://canvas`) with WebView2 lifecycle,
//!   theme variable push (no recreate), idle recycle, occlusion hiding, and Canvas <-> CodeView sync.
//! - Detour return stack (`Alt+←` / compact breadcrumb `$(arrow-left)` pill) when navigating into
//!   untouched files from Review Canvas.
//! - Local AI Provider Config Modal & asynchronous connectivity testing (`rove_ai::AiService`).
//! - Compact StatusLeft review item (`rove.status.review`) visible only during active/configured review.

use super::*;
use crate::code_view::colors::{REVIEW_HEAT_HIGH_GUTTER, REVIEW_HEAT_MID_GUTTER};
use crate::code_view::HeatFilterLevel;
use crate::documents::OpenTarget;
use crate::editors::settings::is_review_canvas;
use crate::list_widget::{
    matcher::MatchType,
    options::ListOptions,
    quick_input::{QuickInputService, QuickPickConfig, QuickPickEvent},
    quick_input_view::{QuickInputView, QuickInputViewEvent},
    StaticList,
};
use crate::lists::{ItemId, QuickInputId, QuickInputOptions, Row};
use crate::review::{
    ai_modal::{AiConfigModal, AiModalEvent, ProfileProbeState},
    canvas_assets::{CanvasMode, CanvasToHostMessage, HostToCanvasMessage},
    canvas_backend::{CanvasBackendEvent, CanvasLifecycle},
    canvas_view::{
        render_canvas_title_actions, render_canvas_viewport, CanvasTitleAction, ReviewCanvasState,
    },
    registry as rev,
    sidebar::{
        render_sidebar_title_actions, AiStatusDot, ReviewSidebar, ReviewSidebarEvent,
        SidebarHeaderAction, SidebarHeaderProps,
    },
    style::{codicon, native_tooltip, theme_color, tr, with_alpha},
};
use crate::shell::status::{StatusEntry, StatusKind};
use gpui::{MouseButton, Task};
use rove_ai::{
    AiConfig, AiProfile, AiProviderFactory, AiService, DefaultProviderFactory, SecretStore,
};
use rove_base::{Line, Utf8Column};
use rove_review::{
    detect_base_commit, diff_recorded_trace_files, list_branch_commits, pull_detour_card,
    tooltip_factors, workspace_repository, AiFeatureFlags, CanvasEdgeKind, FileHeatMap, GitRev,
    LayerId, NoopAiEnricher, RangeReviewProgress, RefactorFold, ReviewEngine, ReviewOptions,
    ReviewProgressState, ReviewProgressStore, ReviewRange, ReviewSnapshot, ReviewTarget,
    RoveAiEnricher, SequenceDiff, SourceAnchor, TextKey, TracePair,
};
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Mutex;
#[cfg(test)]
use std::{cell::RefCell, rc::Rc};

/// Saved editor location pushed before jumping into an untouched detour file from Review Canvas.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DetourAnchor {
    pub resource: Resource,
    pub label: String,
    pub line: u32,
    pub col: u32,
    pub group: EditorGroupId,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct AppliedCodeOverlay {
    snapshot_gen: u64,
    document: DocumentId,
    version: Version,
    heatmap_enabled: bool,
    refactor_enabled: bool,
    heat_filter: HeatFilterLevel,
}

#[derive(Clone, Debug)]
enum BasePickChoice {
    Auto,
    Commit { oid: String },
}

enum ReviewRunOutcome {
    Ready {
        snapshot: Arc<ReviewSnapshot>,
        range_label: String,
        loaded_progress: Option<ReviewProgressState>,
    },
    NoRepo,
    Error(String),
}

/// Window-owned Review Workbench controller state.
pub(super) struct ReviewHost {
    pub(super) activated: bool,
    pub(super) analyzed_once: bool,
    pub(super) analyzing: bool,
    generation: u64,
    cancel: Option<Cancellation>,
    pub(super) snapshot: Option<Arc<ReviewSnapshot>>,
    pub(super) range_override: Option<ReviewRange>,
    pub(super) range_label: String,
    pub(super) trace_pair: Option<TracePair>,
    pub(super) progress_store: Option<ReviewProgressStore>,
    pub(super) progress_state: ReviewProgressState,
    progress_loaded: bool,
    pub(super) heat_filter: HeatFilterLevel,
    pub(super) heatmap_enabled: bool,
    pub(super) refactor_fold_enabled: bool,
    pub(super) sidebar: Option<Entity<ReviewSidebar>>,
    sidebar_sub: Option<gpui::Subscription>,
    pub(super) canvas: ReviewCanvasState,
    pub(super) detour_stack: Vec<DetourAnchor>,
    pub(super) ai_config: AiConfig,
    pub(super) ai_secrets: SecretStore,
    /// Monotonic id of the latest `.rove-trace.json` import; older results are dropped.
    pub(super) trace_generation: u64,
    pub(super) trace_cancel: Option<Cancellation>,
    /// Monotonic id of the latest AI config save request.
    pub(super) ai_persist_seq: u64,
    /// Id of the newest save actually written (also serializes background writers).
    pub(super) ai_persist_written: Arc<Mutex<u64>>,
    pub(super) ai_factory: Arc<dyn AiProviderFactory>,
    pub(super) ai_config_path: Option<PathBuf>,
    pub(super) ai_modal: Option<Entity<AiConfigModal>>,
    ai_modal_sub: Option<gpui::Subscription>,
    pub(super) probe_states: BTreeMap<String, ProfileProbeState>,
    probe_generation: u64,
    probe_cancel: Option<Cancellation>,
    applied_overlays: BTreeMap<(EditorGroupId, bool), AppliedCodeOverlay>,
    // Base commit / range QuickPick overlay
    base_picker: Option<Entity<QuickInputView>>,
    base_picker_id: Option<QuickInputId>,
    base_choices: BTreeMap<String, BasePickChoice>,
    base_picker_subs: Vec<gpui::Subscription>,
    base_picker_events: Option<rove_base::Subscription>,
    base_picker_accepted: Arc<Mutex<Option<QuickPickEvent>>>,
}

impl ReviewHost {
    pub(super) fn new(root: &Path, settings: &dyn Settings) -> Self {
        let scope = Scope::default();
        let heatmap_enabled = rev::HEATMAP_ENABLED.read(settings, &scope).unwrap_or(true);
        let refactor_fold_enabled = rev::REFACTOR_FOLD_ENABLED
            .read(settings, &scope)
            .unwrap_or(true);
        let (progress_store, mut ai_config, ai_secrets, ai_config_path) = if cfg!(test) {
            (
                None,
                AiConfig::default(),
                SecretStore::new(PathBuf::new()),
                None,
            )
        } else {
            let store = (!root.as_os_str().is_empty())
                .then(|| ReviewProgressStore::default_for_workspace(root));
            let service = AiService::from_default_paths();
            let cfg_path = AiConfig::default_config_path();
            (
                store,
                service.config().clone(),
                service.secrets().clone(),
                cfg_path,
            )
        };
        // `rove.ai.*` in settings.json (charter §2.1 gate, default off) on top of the modal's
        // ai-config.json; non-default values win.
        ai_config.apply_settings(settings);
        Self {
            activated: false,
            analyzed_once: false,
            analyzing: false,
            generation: 0,
            cancel: None,
            snapshot: None,
            range_override: None,
            range_label: "auto..WT".to_owned(),
            trace_pair: None,
            progress_store,
            progress_state: ReviewProgressState::new("workspace"),
            progress_loaded: false,
            heat_filter: HeatFilterLevel::All,
            heatmap_enabled,
            refactor_fold_enabled,
            sidebar: None,
            sidebar_sub: None,
            canvas: ReviewCanvasState::default(),
            detour_stack: Vec::new(),
            ai_config,
            ai_secrets,
            trace_generation: 0,
            trace_cancel: None,
            ai_persist_seq: 0,
            ai_persist_written: Arc::new(Mutex::new(0)),
            ai_factory: Arc::new(DefaultProviderFactory),
            ai_config_path,
            ai_modal: None,
            ai_modal_sub: None,
            probe_states: BTreeMap::new(),
            probe_generation: 0,
            probe_cancel: None,
            applied_overlays: BTreeMap::new(),
            base_picker: None,
            base_picker_id: None,
            base_choices: BTreeMap::new(),
            base_picker_subs: Vec::new(),
            base_picker_events: None,
            base_picker_accepted: Arc::new(Mutex::new(None)),
        }
    }

    pub(super) fn has_overlay(&self) -> bool {
        self.ai_modal.is_some() || self.base_picker_id.is_some()
    }

    pub(super) fn is_review_mode_active(&self) -> bool {
        self.activated && self.snapshot.is_some()
    }

    pub(super) fn current_progress(&self) -> RangeReviewProgress {
        let Some(snap) = &self.snapshot else {
            return RangeReviewProgress::default();
        };
        self.progress_state
            .progress(&snap.resolved_base_oid, &snap.resolved_target_key)
    }

    /// Number of layers currently peeled for the active range (borrowing, no clone).
    pub(super) fn peeled_layer_count(&self) -> usize {
        let Some(snap) = &self.snapshot else {
            return 0;
        };
        self.progress_state
            .progress_ref(&snap.resolved_base_oid, &snap.resolved_target_key)
            .map_or(0, |p| {
                snap.layers
                    .iter()
                    .filter(|l| l.is_visible() && p.peeled_layers.contains(&l.id))
                    .count()
            })
    }

    pub(super) fn remaining_unpeeled_count(&self) -> usize {
        let Some(snap) = &self.snapshot else {
            return 0;
        };
        self.progress_state.remaining_unreviewed_count(
            &snap.layers,
            &snap.resolved_base_oid,
            &snap.resolved_target_key,
        )
    }

    pub(super) fn ai_service_snapshot(&self) -> Arc<AiService> {
        Arc::new(AiService::with_factory(
            self.ai_config.clone(),
            self.ai_secrets.clone(),
            self.ai_factory.clone(),
        ))
    }

    pub(super) fn ai_status_dot(&self) -> AiStatusDot {
        let active_id = self.ai_config.active_profile.as_str();
        if !self.ai_config.enabled {
            return match self.probe_states.get(active_id) {
                Some(ProfileProbeState::Err { message, .. }) => AiStatusDot::Error(message.clone()),
                _ => AiStatusDot::Offline,
            };
        }
        match self.probe_states.get(active_id) {
            Some(ProfileProbeState::Ok(report)) => AiStatusDot::Connected(report.latency_ms),
            Some(ProfileProbeState::Err { message, .. }) => AiStatusDot::Error(message.clone()),
            _ => AiStatusDot::Ready,
        }
    }
}

impl Workbench {
    // ------------------------------------------------------------------ Public / Test Injection Hooks

    /// Current immutable Review snapshot, if analyzed.
    pub fn review_snapshot(&self) -> Option<&Arc<ReviewSnapshot>> {
        self.review.snapshot.as_ref()
    }

    /// Current active Review Canvas mode (`Canvas` / `Blast` / `Sequence`).
    pub fn review_canvas_mode(&self) -> CanvasMode {
        self.review.canvas.mode
    }

    /// Current thermal focus filter (`All` / `MidAndHigh` / `HighOnly`).
    pub fn review_heat_filter(&self) -> HeatFilterLevel {
        self.review.heat_filter
    }

    /// Whether F3 pure-refactor folding is currently enabled.
    pub fn review_refactor_fold_enabled(&self) -> bool {
        self.review.refactor_fold_enabled
    }

    /// Detour return stack (non-empty when inspecting untouched files from Review Canvas).
    pub fn review_detour_stack(&self) -> &[DetourAnchor] {
        &self.review.detour_stack
    }

    /// Active AI Config modal entity, if currently open.
    pub fn review_ai_modal(&self) -> Option<&Entity<AiConfigModal>> {
        self.review.ai_modal.as_ref()
    }

    /// Review Sidebar entity, if instantiated.
    pub fn review_sidebar(&self) -> Option<&Entity<ReviewSidebar>> {
        self.review.sidebar.as_ref()
    }

    /// Active AI service configuration.
    pub fn review_ai_config(&self) -> &AiConfig {
        &self.review.ai_config
    }

    /// Active Review progress state (peeled layers & reviewed files).
    pub fn review_progress(&self) -> RangeReviewProgress {
        self.review.current_progress()
    }

    #[cfg(test)]
    pub fn set_review_progress_store_for_test(&mut self, store: ReviewProgressStore) {
        self.review.progress_store = Some(store);
        self.review.progress_loaded = false;
    }

    #[cfg(test)]
    pub fn set_review_ai_for_test(
        &mut self,
        config: AiConfig,
        secrets: SecretStore,
        factory: Arc<dyn AiProviderFactory>,
        config_path: Option<PathBuf>,
    ) {
        self.review.ai_config = config;
        self.review.ai_secrets = secrets;
        self.review.ai_factory = factory;
        self.review.ai_config_path = config_path;
    }

    #[cfg(test)]
    pub fn review_base_picker_for_test(&self) -> (bool, Vec<String>) {
        (
            self.review.base_picker_id.is_some(),
            self.review.base_choices.keys().cloned().collect(),
        )
    }

    #[cfg(test)]
    pub fn review_canvas_sender_for_test(
        &self,
    ) -> crate::review::canvas_backend::CanvasEventSender {
        self.review.canvas.sender.clone()
    }

    #[cfg(test)]
    pub fn review_canvas_mock_log_for_test(
        &self,
    ) -> Rc<RefCell<crate::review::canvas_backend::MockCanvasLog>> {
        self.review.canvas.mock_log.clone()
    }

    // ------------------------------------------------------------------ Sidebar & ShellHost Integration

    fn ensure_review_sidebar(&mut self, cx: &mut Context<Self>) -> Entity<ReviewSidebar> {
        if let Some(view) = &self.review.sidebar {
            return view.clone();
        }
        let theme = self.theme.clone();
        let kind = self.theme_service.current().kind();
        let strings = self.strings.clone();
        let zoom = self.shell.zoom();
        let icons = cx
            .try_global::<super::theme_host::AppIcons>()
            .map(|a| a.0.clone());
        let view = cx.new(|cx| {
            let mut sb = ReviewSidebar::new(theme, kind, strings, cx);
            sb.set_file_icons(icons, cx);
            sb.set_zoom(zoom, cx);
            sb
        });
        self.review.sidebar_sub = Some(cx.subscribe(
            &view,
            |this, _, event: &ReviewSidebarEvent, cx| {
                this.handle_review_sidebar_event(event, cx);
            },
        ));
        if let Some(snap) = self.review.snapshot.clone() {
            let prog = self.review.current_progress();
            view.update(cx, |sb, cx| sb.set_snapshot(Some(snap), prog, cx));
        } else if self.review.analyzing {
            view.update(cx, |sb, cx| sb.set_analyzing(true, cx));
        }
        self.review.sidebar = Some(view.clone());
        view
    }

    pub(super) fn render_review_sidebar(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let view = self.ensure_review_sidebar(cx);
        view.into_any_element()
    }

    pub(super) fn render_review_sidebar_actions(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let layered_mode = self
            .review
            .sidebar
            .as_ref()
            .is_none_or(|sb| sb.read(cx).layered_mode());
        let ai_status = self.review.ai_status_dot();
        let ai_tooltip = self.review_ai_tooltip(&ai_status);
        let range_tooltip = tr(
            self.strings.as_ref(),
            "review.refChip.tooltip",
            &[
                ("range", self.review.range_label.clone()),
                (
                    "count",
                    self.review
                        .snapshot
                        .as_ref()
                        .map_or(0, |s| s.files.len())
                        .to_string(),
                ),
            ],
        );
        let canvas_open = self.find_review_canvas_tab().is_some();
        let props = SidebarHeaderProps {
            range_label: &self.review.range_label,
            range_tooltip: &range_tooltip,
            layered_mode,
            heat_filter: self.review.heat_filter,
            ai_status: &ai_status,
            ai_tooltip: &ai_tooltip,
            canvas_open,
            zoom: self.shell.zoom(),
            theme: self.theme.as_ref(),
            strings: self.strings.as_ref(),
        };
        render_sidebar_title_actions(props, cx, |view, action, window, cx| match action {
            SidebarHeaderAction::SelectBase => view.review_command(rev::SELECT_BASE, window, cx),
            SidebarHeaderAction::ToggleLayered => {
                let sb = view.ensure_review_sidebar(cx);
                sb.update(cx, |s, cx| {
                    s.toggle_layered_mode(cx);
                });
                cx.notify();
            }
            SidebarHeaderAction::CycleHeatFilter => {
                view.review_command(rev::CYCLE_HEAT_FILTER, window, cx)
            }
            SidebarHeaderAction::OpenAiConfig => {
                view.review_command(rev::OPEN_AI_CONFIG, window, cx)
            }
            SidebarHeaderAction::OpenCanvas => view.review_command(rev::OPEN_CANVAS, window, cx),
            SidebarHeaderAction::Refresh => view.review_command(rev::REFRESH, window, cx),
        })
    }

    pub(super) fn review_activity_badge(&self) -> usize {
        if !self.review.activated {
            return 0;
        }
        self.review.remaining_unpeeled_count()
    }

    fn review_ai_tooltip(&self, status: &AiStatusDot) -> String {
        let active_name = self
            .review
            .ai_config
            .active_profile()
            .map(|p| p.display_name.clone())
            .unwrap_or_else(|| "AI".to_owned());
        match status {
            AiStatusDot::Offline => tr(self.strings.as_ref(), "review.ai.badge.offline", &[]),
            AiStatusDot::Connected(ms) => tr(
                self.strings.as_ref(),
                "review.ai.badge.ok",
                &[("name", active_name), ("ms", ms.to_string())],
            ),
            AiStatusDot::Ready => tr(
                self.strings.as_ref(),
                "review.ai.badge.ready",
                &[("name", active_name)],
            ),
            AiStatusDot::Error(err) => tr(
                self.strings.as_ref(),
                "review.ai.badge.err",
                &[("name", active_name), ("diagnostic", err.clone())],
            ),
        }
    }

    fn handle_review_sidebar_event(&mut self, event: &ReviewSidebarEvent, cx: &mut Context<Self>) {
        match event {
            ReviewSidebarEvent::ToggleLayerPeeled(layer) => {
                self.toggle_review_layer_peeled(*layer, cx);
            }
            ReviewSidebarEvent::OpenFile { path } => {
                self.open_review_code_path(path, 0, 0, false, cx);
                if self.review.canvas.backend.borrow().lifecycle() != CanvasLifecycle::Absent {
                    self.review
                        .canvas
                        .post_or_queue(HostToCanvasMessage::SyncFocus {
                            path: path.clone(),
                            line: 0,
                        });
                }
            }
            ReviewSidebarEvent::ToggleFileReviewed(path) => {
                self.toggle_review_file_reviewed(path, cx);
            }
        }
    }

    /// Toggles peeling state of a virtual layer, persists to `ReviewProgressStore`, and updates
    /// the ActivityBar badge + StatusLeft item immediately.
    pub fn toggle_review_layer_peeled(&mut self, layer: LayerId, cx: &mut Context<Self>) {
        let Some(snap) = self.review.snapshot.clone() else {
            return;
        };
        let current = self
            .review
            .progress_state
            .progress(&snap.resolved_base_oid, &snap.resolved_target_key);
        let next_peeled = !current.peeled_layers.contains(&layer);
        self.review.progress_state.set_layer_peeled(
            &snap.resolved_base_oid,
            &snap.resolved_target_key,
            layer,
            next_peeled,
        );
        self.persist_review_progress(cx);
        let prog = self.review.current_progress();
        if let Some(sb) = &self.review.sidebar {
            sb.update(cx, |s, cx| s.set_progress(prog, cx));
        }
        self.update_review_status_bar();
        cx.notify();
    }

    /// Toggles individual reviewed state of a file and persists via `ReviewProgressStore`.
    pub fn toggle_review_file_reviewed(&mut self, path: &str, cx: &mut Context<Self>) {
        let Some(snap) = self.review.snapshot.clone() else {
            return;
        };
        let current = self
            .review
            .progress_state
            .progress(&snap.resolved_base_oid, &snap.resolved_target_key);
        let next = !current.reviewed_files.contains(path);
        self.review.progress_state.set_file_reviewed(
            &snap.resolved_base_oid,
            &snap.resolved_target_key,
            path.to_owned(),
            next,
        );
        self.persist_review_progress(cx);
        let prog = self.review.current_progress();
        if let Some(sb) = &self.review.sidebar {
            sb.update(cx, |s, cx| s.set_progress(prog, cx));
        }
        self.update_review_status_bar();
        cx.notify();
    }

    fn persist_review_progress(&self, cx: &mut Context<Self>) {
        let Some(store) = self.review.progress_store.clone() else {
            return;
        };
        let state = self.review.progress_state.clone();
        cx.background_executor()
            .spawn(async move {
                if let Err(err) = store.save(&state) {
                    eprintln!("review progress save: {err}");
                }
            })
            .detach();
    }

    // ------------------------------------------------------------------ Commands (`rove.review.*`)

    pub(super) fn review_command(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        match id {
            rev::OPEN => {
                self.review.activated = true;
                self.shell.layout.active_container = Some(rev::CONTAINER.into());
                self.shell.layout.sidebar_visible = true;
                self.shell.schedule_save(cx);
                let _ = self.ensure_review_sidebar(cx);
                if !self.review.analyzed_once && !self.review.analyzing {
                    self.refresh_review(cx);
                }
                self.update_review_status_bar();
            }
            rev::REFRESH => {
                self.review.activated = true;
                self.refresh_review(cx);
            }
            rev::SELECT_BASE => {
                self.review.activated = true;
                self.show_review_base_picker(window, cx);
            }
            rev::OPEN_CANVAS => {
                self.open_review_canvas(CanvasMode::Canvas, cx);
            }
            rev::OPEN_BLAST_RADIUS => {
                self.open_review_canvas(CanvasMode::Blast, cx);
            }
            rev::OPEN_SEQUENCE_DIFF => {
                self.open_review_canvas(CanvasMode::Sequence, cx);
            }
            rev::CYCLE_HEAT_FILTER => {
                self.review.heat_filter = self.review.heat_filter.cycle();
                self.apply_review_heat_filter_to_views(cx);
            }
            rev::TOGGLE_REFACTOR_FOLD => {
                self.review.refactor_fold_enabled = !self.review.refactor_fold_enabled;
                self.apply_review_refactor_toggle_to_views(cx);
            }
            rev::IMPORT_TRACE => {
                self.review.activated = true;
                self.prompt_import_review_trace(cx);
            }
            rev::OPEN_AI_CONFIG => {
                self.open_review_ai_modal(window, cx);
            }
            rev::TEST_AI_CONNECTION => {
                if let Some(profile) = self.review.ai_config.active_profile().cloned() {
                    self.run_ai_profile_probe(profile, cx);
                }
            }
            rev::RETURN_TO_ANCHOR => {
                self.return_to_review_detour_anchor(cx);
            }
            _ => return,
        }
        cx.notify();
    }

    // ------------------------------------------------------------------ Background Analysis

    pub(super) fn refresh_review(&mut self, cx: &mut Context<Self>) {
        if !self.has_folder || self.root.as_os_str().is_empty() {
            self.review.analyzed_once = true;
            self.review.analyzing = false;
            if let Some(sb) = &self.review.sidebar {
                sb.update(cx, |s, cx| s.set_no_repo(cx));
            }
            self.update_review_status_bar();
            return;
        }
        if let Some(prev) = self.review.cancel.take() {
            prev.cancel();
        }
        self.review.generation = self.review.generation.wrapping_add(1);
        let generation = self.review.generation;
        let cancel = Cancellation::default();
        self.review.cancel = Some(cancel.clone());
        self.review.analyzing = true;
        self.review.analyzed_once = true;

        if let Some(sb) = &self.review.sidebar {
            sb.update(cx, |s, cx| s.set_analyzing(true, cx));
        }

        let scope = Scope::default();
        let default_base = rev::DEFAULT_BASE
            .read(&*self.settings, &scope)
            .unwrap_or_else(|_| "auto".to_owned());
        let max_cards = (rev::CANVAS_MAX_EXPANDED_CARDS
            .read(&*self.settings, &scope)
            .unwrap_or(12.0)
            .round() as usize)
            .clamp(1, 64);
        let max_outer = (rev::BLAST_MAX_OUTER_NODES
            .read(&*self.settings, &scope)
            .unwrap_or(60.0)
            .round() as usize)
            .clamp(1, 300);

        let root = self.root.clone();
        let workspace = self.workspace.clone();
        let cs_queries = self.nav.router.clone();
        let trace_pair = self.review.trace_pair.clone();
        let range_override = self.review.range_override.clone();
        let ai_service = self.review.ai_service_snapshot();
        let progress_store = (!self.review.progress_loaded)
            .then(|| self.review.progress_store.clone())
            .flatten();

        let task = cx.background_executor().spawn(async move {
            let Ok((repo, _)) = workspace_repository(&root) else {
                return ReviewRunOutcome::NoRepo;
            };
            let (range, range_label) = match range_override {
                Some(r) => {
                    let base_short: String = r.base.as_str().chars().take(7).collect();
                    let right = match &r.target {
                        ReviewTarget::WorkingTree => "WT".to_owned(),
                        ReviewTarget::Commit(c) => c.chars().take(7).collect(),
                    };
                    let lbl = format!("{base_short}..{right}");
                    (r, lbl)
                }
                None => {
                    let base = match detect_base_commit(&repo, Some(&default_base)) {
                        Ok(rev) => rev,
                        Err(err) => return ReviewRunOutcome::Error(err.to_string()),
                    };
                    let head_label = repo
                        .head()
                        .ok()
                        .and_then(|h| h.shorthand().map(str::to_owned))
                        .unwrap_or_else(|| "HEAD".to_owned());
                    let base_label = if default_base.eq_ignore_ascii_case("auto") {
                        base.as_str().chars().take(7).collect::<String>()
                    } else {
                        default_base.clone()
                    };
                    let lbl = format!("{base_label}..{head_label}");
                    (
                        ReviewRange {
                            base,
                            target: ReviewTarget::WorkingTree,
                        },
                        lbl,
                    )
                }
            };

            let ai_features = if ai_service.is_enabled() {
                AiFeatureFlags::from(*ai_service.features())
            } else {
                AiFeatureFlags::default()
            };
            let options = ReviewOptions {
                generation,
                max_expanded_cards: max_cards,
                max_outer_nodes: max_outer,
                ai_features,
                ..ReviewOptions::default()
            };

            let result = if ai_service.is_enabled() && ai_features.any_enabled() {
                let enricher = RoveAiEnricher::new(ai_service);
                ReviewEngine::analyze(
                    &root,
                    &range,
                    workspace.as_deref(),
                    Some(cs_queries.as_ref()),
                    trace_pair.as_ref(),
                    &options,
                    &enricher,
                    &cancel,
                )
            } else {
                ReviewEngine::analyze(
                    &root,
                    &range,
                    workspace.as_deref(),
                    Some(cs_queries.as_ref()),
                    trace_pair.as_ref(),
                    &options,
                    &NoopAiEnricher,
                    &cancel,
                )
            };

            match result {
                Ok(snapshot) => {
                    let loaded_progress = progress_store.and_then(|s| s.load().ok());
                    ReviewRunOutcome::Ready {
                        snapshot,
                        range_label,
                        loaded_progress,
                    }
                }
                Err(Error::Cancelled) => ReviewRunOutcome::Error(String::new()),
                Err(err) => ReviewRunOutcome::Error(err.to_string()),
            }
        });

        cx.spawn(async move |this, cx| {
            let outcome = task.await;
            let _ = this.update(cx, |view, cx| {
                if view.review.generation != generation {
                    return;
                }
                view.review.analyzing = false;
                view.review.cancel = None;
                match outcome {
                    ReviewRunOutcome::Ready {
                        snapshot,
                        range_label,
                        loaded_progress,
                    } => {
                        if let Some(loaded) = loaded_progress {
                            view.review.progress_state = loaded;
                            view.review.progress_loaded = true;
                        }
                        view.review.range_label = range_label;
                        view.review.snapshot = Some(snapshot.clone());
                        view.review.applied_overlays.clear();
                        let prog = view.review.current_progress();
                        if let Some(sb) = &view.review.sidebar {
                            let label = view.review.range_label.clone();
                            sb.update(cx, |s, cx| {
                                s.set_base_label(&label, cx);
                                s.set_snapshot(Some(snapshot.clone()), prog, cx);
                            });
                        }
                        if view.review.canvas.backend.borrow().lifecycle()
                            != CanvasLifecycle::Absent
                        {
                            view.review.canvas.push_snapshot(&snapshot);
                        }
                        view.sync_review_code_overlays(cx);
                        view.update_review_status_bar();
                    }
                    ReviewRunOutcome::NoRepo => {
                        view.review.snapshot = None;
                        view.review.applied_overlays.clear();
                        if let Some(sb) = &view.review.sidebar {
                            sb.update(cx, |s, cx| s.set_no_repo(cx));
                        }
                        view.sync_review_code_overlays(cx);
                        view.update_review_status_bar();
                    }
                    ReviewRunOutcome::Error(err) => {
                        if !err.is_empty() {
                            if let Some(sb) = &view.review.sidebar {
                                sb.update(cx, |s, cx| s.set_error(err, cx));
                            }
                        }
                        view.update_review_status_bar();
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    // ------------------------------------------------------------------ Frame Sync (Lazy)

    pub(super) fn sync_review(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Lazy activation when the user opens the Review sidebar container via ActivityBar click.
        let review_sidebar_visible =
            self.shell.layout.sidebar_visible && self.shell.active_container() == rev::CONTAINER;
        if review_sidebar_visible && !self.review.activated {
            self.review.activated = true;
            let _ = self.ensure_review_sidebar(cx);
        }
        if self.review.activated && !self.review.analyzed_once && !self.review.analyzing {
            self.refresh_review(cx);
        }

        // Sync active file highlight in Review Sidebar.
        if let Some(sb) = self.review.sidebar.clone() {
            let active_rel = self
                .editor
                .active()
                .current()
                .and_then(|tab| match &tab.resource {
                    Resource::Workspace(p) => Some(p.as_str().to_owned()),
                    _ => None,
                });
            sb.update(cx, |s, cx| s.set_active_path(active_rel, cx));
        }

        // Sync Review Canvas WebView2 lifecycle & focus.
        self.sync_review_canvas(window, cx);

        // Sync F2 Heatmap & F3 Refactor Fold overlays on all open CodeViews.
        self.sync_review_code_overlays(cx);

        // Sync compact StatusLeft item (only shown when active or AI configured).
        self.update_review_status_bar();
    }

    pub(super) fn review_context(&self) -> String {
        let mut out = String::new();
        if self.review.is_review_mode_active() {
            out.push(' ');
            out.push_str(rev::context::REVIEW_MODE);
        }
        if !self.review.detour_stack.is_empty() {
            out.push(' ');
            out.push_str(rev::context::DETOUR_ACTIVE);
        }
        out
    }

    fn update_review_status_bar(&mut self) {
        let show = self.review.activated || self.review.ai_config.enabled;
        if !show {
            self.shell.status_bar.remove(rev::STATUS_ITEM);
            return;
        }
        let ai_status = self.review.ai_status_dot();
        let ai_enabled = self.review.ai_config.enabled;
        let ai_label = if ai_enabled {
            let name = self
                .review
                .ai_config
                .active_profile()
                .map(|p| p.display_name.clone())
                .unwrap_or_else(|| "AI".to_owned());
            match &ai_status {
                AiStatusDot::Connected(ms) => format!("{name} ({ms}ms)"),
                AiStatusDot::Error(e) => format!("{name} ({e})"),
                _ => name,
            }
        } else {
            tr(self.strings.as_ref(), "review.ai.offline", &[])
        };

        let (text, tooltip, kind) = if let Some(snap) = &self.review.snapshot {
            let remaining = self.review.remaining_unpeeled_count();
            let icon_part = if ai_enabled {
                format!("$(git-branch) {remaining} $(sparkle)")
            } else {
                format!("$(git-branch) {remaining}")
            };
            let tip = tr(
                self.strings.as_ref(),
                "review.status.tooltip",
                &[
                    ("range", self.review.range_label.clone()),
                    ("peeled", self.review.peeled_layer_count().to_string()),
                    (
                        "total",
                        snap.layers
                            .iter()
                            .filter(|l| l.is_visible())
                            .count()
                            .to_string(),
                    ),
                    ("remaining", remaining.to_string()),
                    ("ai", ai_label),
                ],
            );
            let kind = match ai_status {
                AiStatusDot::Error(_) => StatusKind::Warning,
                _ => StatusKind::Standard,
            };
            (icon_part, tip, kind)
        } else {
            let text = if ai_enabled {
                "$(git-branch) $(sparkle)".to_owned()
            } else {
                "$(git-branch)".to_owned()
            };
            let tip = tr(self.strings.as_ref(), "review.status.idleTooltip", &[]);
            (text, tip, StatusKind::Standard)
        };

        let _ = self.shell.status_bar.set(
            &self.shell.contributions,
            rev::STATUS_ITEM,
            StatusEntry {
                text,
                tooltip: Some(tooltip),
                command: Some(rev::OPEN.into()),
                kind,
            },
        );
    }

    // ------------------------------------------------------------------ CodeView F2 + F3 Overlays

    fn sync_review_code_overlays(&mut self, cx: &mut Context<Self>) {
        let active_snap = self
            .review
            .is_review_mode_active()
            .then(|| self.review.snapshot.clone())
            .flatten();
        let heatmap_enabled = self.review.heatmap_enabled;
        let refactor_enabled = self.review.refactor_fold_enabled;
        let heat_filter = self.review.heat_filter;

        let slots: Vec<(EditorGroupId, bool, Entity<CodeView>)> = self
            .views
            .iter()
            .flat_map(|(g, v)| {
                std::iter::once((*g, false, v.primary.code.clone()))
                    .chain(v.secondary.as_ref().map(|s| (*g, true, s.code.clone())))
            })
            .collect();

        let live_keys: BTreeSet<(EditorGroupId, bool)> =
            slots.iter().map(|(g, s, _)| (*g, *s)).collect();
        self.review
            .applied_overlays
            .retain(|k, _| live_keys.contains(k));

        for (group, secondary, code) in slots {
            let slot_key = (group, secondary);
            let doc = self.shown_document(group, secondary);
            let matched = active_snap
                .as_ref()
                .zip(doc.as_ref())
                .and_then(|(snap, doc)| {
                    let Resource::Workspace(rel) = &doc.resource else {
                        return None;
                    };
                    let rel_str = rel.as_str();
                    snap.changed_file(rel_str)?;
                    Some((snap, doc, rel_str.to_owned()))
                });

            match matched {
                Some((snap, doc, rel_str)) => {
                    let desired = AppliedCodeOverlay {
                        snapshot_gen: snap.generation,
                        document: doc.id,
                        version: doc.text.version(),
                        heatmap_enabled,
                        refactor_enabled,
                        heat_filter,
                    };
                    if self.review.applied_overlays.get(&slot_key) == Some(&desired) {
                        continue;
                    }
                    let strings = self.strings.as_ref();
                    let heat = heatmap_enabled
                        .then(|| {
                            snap.heat_index.file(&rel_str).cloned().map(|mut map| {
                                localize_heat_map(strings, &mut map);
                                Arc::new(map)
                            })
                        })
                        .flatten();
                    let folds = snap
                        .entity_diff(&rel_str)
                        .map(|d| localize_refactor_folds(strings, &d.folds))
                        .unwrap_or_default();
                    code.update(cx, |view, cx| {
                        view.set_review_heat(heat, cx);
                        view.set_heat_filter(heat_filter, cx);
                        view.set_review_refactor_folds(folds, refactor_enabled, cx);
                    });
                    self.review.applied_overlays.insert(slot_key, desired);
                }
                None => {
                    if self.review.applied_overlays.remove(&slot_key).is_some() {
                        code.update(cx, |view, cx| view.clear_review_overlay(cx));
                    }
                }
            }
        }
    }

    fn apply_review_heat_filter_to_views(&mut self, cx: &mut Context<Self>) {
        let filter = self.review.heat_filter;
        for code in self.code_views() {
            code.update(cx, |view, cx| view.set_heat_filter(filter, cx));
        }
        for state in self.review.applied_overlays.values_mut() {
            state.heat_filter = filter;
        }
    }

    fn apply_review_refactor_toggle_to_views(&mut self, cx: &mut Context<Self>) {
        let enabled = self.review.refactor_fold_enabled;
        for code in self.code_views() {
            code.update(cx, |view, cx| view.set_refactor_fold_enabled(enabled, cx));
        }
        for state in self.review.applied_overlays.values_mut() {
            state.refactor_enabled = enabled;
        }
    }

    /// EditorTitle pure-icon actions:
    /// - On Review Canvas tab: F1/F5/F6 mode switcher + contextual focus/trace controls
    /// - On changed code file during Review mode: `$(flame)` + 3-dot thermal step indicator and `$(fold)`
    pub(super) fn review_title_actions(
        &self,
        group: EditorGroupId,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let Some(tab) = self.editor.groups.get(&group).and_then(|g| g.current()) else {
            return Vec::new();
        };

        // Case 1: Review Canvas tab
        if is_review_canvas(&tab.kind) {
            let seq_src = self
                .review
                .snapshot
                .as_ref()
                .map(|s| &s.sequence_diff.source);
            return render_canvas_title_actions(
                group,
                self.review.canvas.mode,
                self.review.canvas.focus_mode,
                seq_src,
                self.shell.zoom(),
                self.theme.as_ref(),
                self.strings.as_ref(),
                cx,
                move |view, action, window, cx| {
                    view.editor.focus(group);
                    match action {
                        CanvasTitleAction::SetMode(mode) => {
                            view.review.canvas.set_mode(mode);
                            cx.notify();
                        }
                        CanvasTitleAction::ToggleFocusMode => {
                            view.toggle_review_canvas_focus(None, cx);
                        }
                        CanvasTitleAction::ImportTrace => {
                            view.review_command(rev::IMPORT_TRACE, window, cx);
                        }
                    }
                },
            );
        }

        // Case 2: Changed code file while Review mode is active
        if !self.review.is_review_mode_active() || tab.kind != EditorKind::Text {
            return Vec::new();
        }
        let Some(snap) = &self.review.snapshot else {
            return Vec::new();
        };
        let is_changed = match &tab.resource {
            Resource::Workspace(rel) => snap.changed_file(rel.as_str()).is_some(),
            _ => false,
        };
        if !is_changed {
            return Vec::new();
        }

        let z = self.shell.zoom().max(0.5);
        let theme = self.theme.as_ref();
        let muted = theme_color(theme, &["descriptionForeground", "tab.inactiveForeground"]);
        let dim = theme_color(theme, &["disabledForeground", "sideBar.border"]);
        let strong = theme_color(theme, &["tab.activeForeground"]);
        let hover_bg = theme_color(theme, &["toolbar.hoverBackground", "tab.hoverBackground"]);
        let accent = theme_color(theme, &["tab.activeBorderTop", "focusBorder"]);
        let accent_soft = with_alpha(accent, 0.18);
        let heat_mid = theme_color(theme, &[REVIEW_HEAT_MID_GUTTER, "editorWarning.foreground"]);
        let heat_high = theme_color(theme, &[REVIEW_HEAT_HIGH_GUTTER, "editorError.foreground"]);

        let filter = self.review.heat_filter;
        let heat_tip =
            crate::review::sidebar::heat_filter_tooltip(self.strings.as_ref(), filter, cx);
        let heat_color = match filter {
            HeatFilterLevel::All => muted,
            HeatFilterLevel::MidAndHigh => heat_mid,
            HeatFilterLevel::HighOnly => heat_high,
        };
        let dot = |color: Hsla| div().w(px(3.0 * z)).h(px(3.0 * z)).rounded_full().bg(color);
        let dot_colors = match filter {
            HeatFilterLevel::All => [dim, dim, dim],
            HeatFilterLevel::MidAndHigh => [heat_mid, heat_mid, dim],
            HeatFilterLevel::HighOnly => [heat_high, heat_high, heat_high],
        };

        let heat_btn = div()
            .id(SharedString::from(format!(
                "review-editor-heat-{}",
                group.0
            )))
            .debug_selector(|| "review-editor-heat".to_owned())
            .h(px(24.0 * z))
            .my_auto()
            .px(px(5.0 * z))
            .rounded(px(4.0 * z))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(3.0 * z))
            .cursor_pointer()
            .text_color(heat_color)
            .when(filter != HeatFilterLevel::All, |d| d.bg(accent_soft))
            .hover(move |s| s.bg(hover_bg).text_color(strong))
            .tooltip(native_tooltip(heat_tip, theme, z))
            .child(codicon("flame", px(14.0 * z)))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(2.0 * z))
                    .child(dot(dot_colors[0]))
                    .child(dot(dot_colors[1]))
                    .child(dot(dot_colors[2])),
            )
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |view, _, window, cx| {
                view.editor.focus(group);
                view.review_command(rev::CYCLE_HEAT_FILTER, window, cx);
            }))
            .into_any_element();

        let fold_on = self.review.refactor_fold_enabled;
        let fold_count = match &tab.resource {
            Resource::Workspace(rel) => snap.entity_diff(rel.as_str()).map_or(0, |d| d.folds.len()),
            _ => 0,
        };
        let fold_key = crate::keys::key_label(rev::TOGGLE_REFACTOR_FOLD, cx)
            .unwrap_or_else(|| "Alt+R".to_owned());
        let fold_tip = tr(
            self.strings.as_ref(),
            if fold_on {
                "review.editor.fold.on"
            } else {
                "review.editor.fold.off"
            },
            &[("key", fold_key), ("count", fold_count.to_string())],
        );
        let fold_btn = div()
            .id(SharedString::from(format!(
                "review-editor-fold-{}",
                group.0
            )))
            .debug_selector(|| "review-editor-fold".to_owned())
            .w(px(24.0 * z))
            .h(px(24.0 * z))
            .my_auto()
            .rounded(px(4.0 * z))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .text_color(if fold_on { accent } else { muted })
            .when(fold_on, |d| d.bg(accent_soft))
            .hover(move |s| s.bg(hover_bg).text_color(strong))
            .tooltip(native_tooltip(fold_tip, theme, z))
            .child(codicon("fold", px(14.0 * z)))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |view, _, window, cx| {
                view.editor.focus(group);
                view.review_command(rev::TOGGLE_REFACTOR_FOLD, window, cx);
            }))
            .into_any_element();

        vec![heat_btn, fold_btn]
    }

    // ------------------------------------------------------------------ Review Canvas Editor Tab

    pub(super) fn review_canvas_tab_title(&self, resource: &Resource) -> Option<String> {
        crate::editors::settings::is_review_canvas_resource(resource)
            .then(|| self.review.canvas.tab_title(self.strings.as_ref()))
    }

    pub(super) fn open_review_canvas(&mut self, mode: CanvasMode, cx: &mut Context<Self>) {
        self.review.activated = true;
        // A user-initiated open retries a previously failed WebView2 creation exactly once.
        if self.review.canvas.runtime_missing
            && self.review.canvas.backend.borrow().lifecycle() == CanvasLifecycle::Absent
        {
            self.review.canvas.runtime_missing = false;
        }
        if !self.review.analyzed_once && !self.review.analyzing {
            self.refresh_review(cx);
        }
        self.review.canvas.set_mode(mode);
        let resource = Resource::Virtual(rev::CANVAS_RESOURCE.into());
        let existing_canvas_group = self.editor.groups.iter().find_map(|(g, pane)| {
            pane.tabs
                .iter()
                .any(|t| is_review_canvas(&t.kind))
                .then_some(*g)
        });
        let target = if let Some(group) = existing_canvas_group {
            OpenTarget::Group(group)
        } else if self
            .editor
            .active()
            .current()
            .is_some_and(|t| t.kind == EditorKind::Text)
        {
            OpenTarget::Beside
        } else {
            OpenTarget::Active
        };
        let options = OpenOptions {
            target,
            source: OpenSource::Other,
            preview_tab: false,
            ..Default::default()
        };
        if let Err(err) = self
            .open_documents()
            .open(resource, options, Cancellation::default())
        {
            eprintln!("review canvas open: {err}");
        }
        self.update_review_status_bar();
        cx.notify();
    }

    fn find_review_canvas_tab(&self) -> Option<(EditorGroupId, TabId)> {
        let groups: Vec<EditorGroupId> = match self.editor.maximized {
            Some(group) => vec![group],
            None => self.editor.groups.keys().copied().collect(),
        };
        for group in groups {
            if let Some(tab) = self
                .editor
                .groups
                .get(&group)
                .and_then(|g| g.current())
                .filter(|t| is_review_canvas(&t.kind) && t.opened().is_some())
            {
                return Some((group, tab.id));
            }
        }
        None
    }

    fn any_review_canvas_tab_open(&self) -> bool {
        self.editor
            .groups
            .values()
            .flat_map(|g| g.tabs.iter())
            .any(|t| is_review_canvas(&t.kind))
    }

    fn review_canvas_listen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.review.canvas.focus.is_none() {
            self.review.canvas.focus = Some(cx.focus_handle());
        }
        let Some(receiver) = self.review.canvas.receiver.take() else {
            return;
        };
        cx.spawn_in(window, async move |this, cx| {
            while let Ok(event) = receiver.recv().await {
                if this
                    .update_in(cx, |view, window, cx| {
                        view.review_canvas_event(event, window, cx);
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    fn sync_review_canvas(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.review_canvas_listen(window, cx);
        let owner = self.find_review_canvas_tab();
        self.review.canvas.owner = owner;

        let Some((group, _)) = owner else {
            // Hidden or closed: hide + suspend WebView2 and arm idle recycle timer.
            let alive = self.review.canvas.backend.borrow().lifecycle() != CanvasLifecycle::Absent;
            if alive {
                self.review.canvas.visible.set(false);
                {
                    let mut backend = self.review.canvas.backend.borrow_mut();
                    backend.layout(None, window.scale_factor(), &[]);
                    backend.release_focus();
                    backend.suspend();
                }
                if !self.any_review_canvas_tab_open() {
                    // Tab was closed: dispose cleanly right away or arm recycle.
                    if !self.review.canvas.idle.is_pending() {
                        let token = self.review.canvas.idle.arm();
                        let timeout = self.review.canvas.idle.timeout();
                        cx.spawn(async move |this, cx| {
                            cx.background_executor().timer(timeout).await;
                            let _ = this.update(cx, |view, _| {
                                if view.review.canvas.idle.should_dispose(token)
                                    && view.review.canvas.owner.is_none()
                                {
                                    view.review.canvas.backend.borrow_mut().dispose();
                                    view.review.canvas.ready = false;
                                    view.review.canvas.pushed_generation = None;
                                }
                            });
                        })
                        .detach();
                    }
                }
            }
            return;
        };

        self.review.canvas.idle.cancel();
        if self.review.canvas.backend.borrow().lifecycle() == CanvasLifecycle::Absent
            && !self.review.canvas.runtime_missing
        {
            let kind = self.theme_service.current().kind();
            let bg = crate::review::canvas_assets::CanvasThemePalette::editor_background_rgba(
                self.theme.as_ref(),
                kind,
            );
            let mut backend = self.review.canvas.backend.borrow_mut();
            backend.set_background(bg);
            backend.create(window);
        }

        // Sync zoom factor.
        self.review
            .canvas
            .backend
            .borrow_mut()
            .set_zoom(f64::from(self.shell.zoom()));

        // Push latest snapshot if generation changed.
        if let Some(snap) = self.review.snapshot.clone() {
            if self.review.canvas.pushed_generation != Some(snap.generation) {
                self.review.canvas.push_snapshot(&snap);
            }
        }

        // Sync GPUI <-> Win32 focus cleanly.
        let is_focused = self
            .review
            .canvas
            .focus
            .as_ref()
            .is_some_and(|f| f.is_focused(window));
        if self.review.canvas.was_focused && !is_focused {
            self.review.canvas.backend.borrow_mut().release_focus();
        }
        self.review.canvas.was_focused = is_focused;
        let _ = group;
    }

    pub(super) fn sync_review_canvas_overlays(
        &mut self,
        covered: bool,
        window: &mut Window,
        _: &mut Context<Self>,
    ) {
        let should_show =
            self.review.canvas.owner.is_some() && !covered && !self.review.canvas.runtime_missing;
        self.review.canvas.visible.set(should_show);
        if !should_show
            && self.review.canvas.backend.borrow().lifecycle() != CanvasLifecycle::Absent
        {
            self.review
                .canvas
                .backend
                .borrow_mut()
                .layout(None, window.scale_factor(), &[]);
        }
    }

    pub(super) fn review_canvas_viewport(
        &self,
        group: EditorGroupId,
        tab: TabId,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        render_canvas_viewport(
            &self.review.canvas,
            group,
            tab,
            self.shell.zoom(),
            self.theme.as_ref(),
            self.strings.as_ref(),
            cx,
            |view, g, window, cx| {
                view.editor.focus(g);
                view.focus_group = Some(g);
                if let Some(focus) = view.review.canvas.focus.clone() {
                    window.focus(&focus);
                }
                cx.notify();
            },
            |view, reverse, _| {
                view.review.canvas.backend.borrow_mut().focus(reverse);
            },
        )
    }

    fn review_canvas_event(
        &mut self,
        event: CanvasBackendEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            CanvasBackendEvent::Created { .. } => {}
            CanvasBackendEvent::RuntimeMissing(_) => {
                self.review.canvas.runtime_missing = true;
                self.review.canvas.visible.set(false);
            }
            CanvasBackendEvent::Failed(_) => {
                self.review.canvas.backend.borrow_mut().dispose();
                self.review.canvas.ready = false;
                self.review.canvas.pushed_generation = None;
                // Same as a missing runtime: stop the per-frame sync from recreating the
                // WebView2 on every frame. Only an explicit "open canvas" retries.
                self.review.canvas.runtime_missing = true;
                self.review.canvas.visible.set(false);
            }
            CanvasBackendEvent::Message(msg) => {
                self.handle_review_canvas_message(msg, window, cx);
            }
            CanvasBackendEvent::Focus(true) if self.review.canvas.visible.get() => {
                if let Some((group, _)) = self.review.canvas.owner {
                    self.editor.focus(group);
                    self.focus_group = Some(group);
                }
                if let Some(focus) = self.review.canvas.focus.clone() {
                    window.focus(&focus);
                }
                self.review.canvas.was_focused = true;
            }
            CanvasBackendEvent::Focus(_) => {}
            CanvasBackendEvent::Key(keystroke) if self.review.canvas.visible.get() => {
                if let Some(focus) = self.review.canvas.focus.clone() {
                    if !focus.is_focused(window) {
                        window.focus(&focus);
                        self.review.canvas.was_focused = true;
                    }
                }
                window.defer(cx, move |window, cx| {
                    window.dispatch_keystroke(keystroke, cx);
                });
            }
            CanvasBackendEvent::Key(_)
            | CanvasBackendEvent::NavigateBlocked(_)
            | CanvasBackendEvent::RemoteBlocked(_) => {}
        }
        cx.notify();
    }

    fn handle_review_canvas_message(
        &mut self,
        msg: CanvasToHostMessage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match msg {
            CanvasToHostMessage::Ready => {
                self.review.canvas.ready = true;
                self.review_canvas_push_theme();
                if let Some(snap) = self.review.snapshot.clone() {
                    self.review.canvas.push_snapshot(&snap);
                }
                let pending = std::mem::take(&mut self.review.canvas.pending);
                let mut backend = self.review.canvas.backend.borrow_mut();
                for m in pending {
                    backend.post(&m);
                }
            }
            CanvasToHostMessage::OpenCode {
                path,
                line,
                col,
                push_detour,
            } => {
                let is_untouched = self
                    .review
                    .snapshot
                    .as_ref()
                    .is_some_and(|snap| snap.changed_file(&path).is_none());
                self.open_review_code_path(&path, line, col, push_detour || is_untouched, cx);
            }
            CanvasToHostMessage::PullDetourCard {
                path,
                line,
                symbol: _,
                from_card_id,
                col,
            } => {
                let Some(snap) = self.review.snapshot.clone() else {
                    return;
                };
                let root = self.root.clone();
                let cs_queries = self.nav.router.clone();
                let anchor = SourceAnchor::new(path, line, col);
                let existing = (*snap.canvas_graph).clone();
                let snapshot_generation = snap.generation;
                let target = snap.range.target.clone();
                let task = cx.background_executor().spawn(async move {
                    pull_detour_card(
                        &root,
                        &rove_review::TargetSource::for_target(&root, &target),
                        &anchor,
                        from_card_id.as_deref(),
                        CanvasEdgeKind::References,
                        Some(cs_queries.as_ref()),
                        &existing,
                        8,
                        &Cancellation::default(),
                    )
                });
                cx.spawn(async move |this, cx| {
                    if let Ok(detour) = task.await {
                        let _ = this.update(cx, |view, cx| {
                            // Drop cards computed against a snapshot that has since changed.
                            if view.review.snapshot.as_ref().map(|s| s.generation)
                                != Some(snapshot_generation)
                            {
                                return;
                            }
                            view.review
                                .canvas
                                .post_or_queue(HostToCanvasMessage::from_detour(detour));
                            cx.notify();
                        });
                    }
                })
                .detach();
            }
            CanvasToHostMessage::ToggleFocusMode { focused, card_id } => {
                self.review.canvas.focus_mode = focused;
                if card_id.is_some() {
                    self.review.canvas.focus_card_id = card_id;
                }
                if let Some(snap) = self.review.snapshot.clone() {
                    self.review.canvas.push_snapshot(&snap);
                }
            }
            CanvasToHostMessage::ImportTrace => {
                self.review_command(rev::IMPORT_TRACE, window, cx);
            }
            CanvasToHostMessage::SelectBlastSymbol { symbol_id } => {
                self.review.canvas.selected_blast_symbol_id = Some(symbol_id);
                if let Some(snap) = self.review.snapshot.clone() {
                    self.review.canvas.push_snapshot(&snap);
                }
            }
            CanvasToHostMessage::ExpandCluster { .. } => {
                self.review.canvas.focus_mode = false;
                if let Some(snap) = self.review.snapshot.clone() {
                    self.review.canvas.push_snapshot(&snap);
                }
            }
            CanvasToHostMessage::PointerDown => {
                if let Some((group, _)) = self.review.canvas.owner {
                    self.editor.focus(group);
                    self.focus_group = Some(group);
                }
            }
            CanvasToHostMessage::FocusExit { .. } => {
                self.review.canvas.backend.borrow_mut().release_focus();
                window.focus(&self.focus);
            }
        }
    }

    fn toggle_review_canvas_focus(&mut self, card_id: Option<String>, cx: &mut Context<Self>) {
        self.review.canvas.focus_mode = !self.review.canvas.focus_mode;
        if card_id.is_some() {
            self.review.canvas.focus_card_id = card_id;
        }
        if let Some(snap) = self.review.snapshot.clone() {
            self.review.canvas.push_snapshot(&snap);
        }
        cx.notify();
    }

    fn review_canvas_push_theme(&mut self) {
        let scope = Scope::default();
        let font_family = Key::<String>::new("editor.fontFamily")
            .read(&*self.settings, &scope)
            .unwrap_or_default();
        let font_size = Key::<f64>::new("editor.fontSize")
            .read(&*self.settings, &scope)
            .unwrap_or(13.0);
        let kind = self.theme_service.current().kind();
        self.review
            .canvas
            .push_theme(self.theme.as_ref(), kind, &font_family, font_size);
    }

    // ------------------------------------------------------------------ Detour Navigation & Return Pill

    fn capture_detour_anchor(&self) -> Option<DetourAnchor> {
        // Prefer the active or any visible non-canvas text tab as the anchor to return to.
        let candidate_groups: Vec<EditorGroupId> = std::iter::once(self.editor.focused)
            .chain(self.editor.groups.keys().copied())
            .collect();
        for &group in &candidate_groups {
            if let Some(tab) = self
                .editor
                .groups
                .get(&group)
                .and_then(|g| g.current())
                .filter(|t| t.kind == EditorKind::Text)
            {
                let label = self.editor_tab_title(tab);
                return Some(DetourAnchor {
                    resource: tab.resource.clone(),
                    label,
                    line: tab.view.cursor.line.0 as u32,
                    col: tab.view.cursor.column.0 as u32,
                    group,
                });
            }
        }
        // Next prefer any open text tab (even if temporarily behind the Canvas tab in the same group).
        for &group in &candidate_groups {
            if let Some(tab) = self
                .editor
                .groups
                .get(&group)
                .and_then(|g| g.tabs.iter().rev().find(|t| t.kind == EditorKind::Text))
            {
                let label = self.editor_tab_title(tab);
                return Some(DetourAnchor {
                    resource: tab.resource.clone(),
                    label,
                    line: tab.view.cursor.line.0 as u32,
                    col: tab.view.cursor.column.0 as u32,
                    group,
                });
            }
        }
        // Fallback: anchor back to the Review Canvas tab itself if no text file was open yet.
        let (group, _) = self.find_review_canvas_tab()?;
        Some(DetourAnchor {
            resource: Resource::Virtual(rev::CANVAS_RESOURCE.into()),
            label: self.review.canvas.tab_title(self.strings.as_ref()),
            line: 0,
            col: 0,
            group,
        })
    }

    fn open_review_code_path(
        &mut self,
        path: &str,
        line: u32,
        col: u32,
        push_detour: bool,
        cx: &mut Context<Self>,
    ) {
        if push_detour {
            if let Some(anchor) = self.capture_detour_anchor() {
                self.review.detour_stack.push(anchor);
            }
        }
        let normalized = path.replace('\\', "/");
        let resource = match WorkspacePath::new(&normalized) {
            Ok(ws) => Resource::Workspace(ws),
            Err(_) => Resource::File(PathBuf::from(path)),
        };

        // Pick a code group that keeps Review Canvas visible side-by-side when open.
        let target = if let Some((canvas_group, _)) = self.find_review_canvas_tab() {
            if let Some((&other_group, _)) =
                self.editor.groups.iter().find(|(g, _)| **g != canvas_group)
            {
                OpenTarget::Group(other_group)
            } else {
                OpenTarget::Beside
            }
        } else {
            OpenTarget::Active
        };

        let pos = Position {
            line: Line(u64::from(line)),
            column: Utf8Column(u64::from(col)),
        };
        let options = OpenOptions {
            target,
            source: OpenSource::CodeNavigation,
            preview_tab: false,
            location: Some(pos),
            ..Default::default()
        };
        if let Err(err) = self
            .open_documents()
            .open(resource, options, Cancellation::default())
        {
            eprintln!("review open code {path}: {err}");
        }
        self.sync_views(cx);
        cx.notify();
    }

    pub fn return_to_review_detour_anchor(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(anchor) = self.review.detour_stack.pop() else {
            return false;
        };
        let target = if self.editor.groups.contains_key(&anchor.group) {
            OpenTarget::Group(anchor.group)
        } else {
            OpenTarget::Active
        };
        let location = (!crate::editors::settings::is_review_canvas_resource(&anchor.resource))
            .then_some(Position {
                line: Line(u64::from(anchor.line)),
                column: Utf8Column(u64::from(anchor.col)),
            });
        let options = OpenOptions {
            target,
            source: OpenSource::CodeNavigation,
            preview_tab: false,
            location,
            ..Default::default()
        };
        if let Err(err) =
            self.open_documents()
                .open(anchor.resource, options, Cancellation::default())
        {
            eprintln!("review detour return: {err}");
        }
        self.sync_views(cx);
        cx.notify();
        true
    }

    /// Compact `$(arrow-left)` detour return pill rendered inside the editor breadcrumb bar.
    pub(super) fn render_detour_return_pill(
        &self,
        group: EditorGroupId,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let anchor = self.review.detour_stack.last()?;
        let z = self.shell.zoom().max(0.5);
        let theme = self.theme.as_ref();
        let accent = theme_color(theme, &["tab.activeBorderTop", "focusBorder"]);
        let accent_soft = with_alpha(accent, 0.18);
        let accent_hover = with_alpha(accent, 0.28);
        let tip = tr(
            self.strings.as_ref(),
            "review.detour.returnTooltip",
            &[
                ("path", anchor.label.clone()),
                ("line", anchor.line.saturating_add(1).to_string()),
            ],
        );
        let label = tr(self.strings.as_ref(), "review.detour.return", &[]);
        Some(
            div()
                .id(SharedString::from(format!(
                    "review-detour-return-{}",
                    group.0
                )))
                .debug_selector(|| "review-detour-return".to_owned())
                .ml_auto()
                .h(px(18.0 * z))
                .px(px(6.0 * z))
                .rounded(px(3.0 * z))
                .flex_shrink_0()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(4.0 * z))
                .bg(accent_soft)
                .text_color(accent)
                .text_size(px(11.0 * z))
                .cursor_pointer()
                .hover(move |s| s.bg(accent_hover))
                .tooltip(native_tooltip(tip, theme, z))
                .child(codicon("arrow-left", px(11.0 * z)))
                .child(label)
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|view, _, _, cx| {
                    view.return_to_review_detour_anchor(cx);
                }))
                .into_any_element(),
        )
    }

    // ------------------------------------------------------------------ CodeView Cursor -> Canvas Sync

    pub(super) fn review_code_event(
        &mut self,
        group: EditorGroupId,
        secondary: bool,
        event: &CodeViewEvent,
    ) {
        if self.review.canvas.backend.borrow().lifecycle() == CanvasLifecycle::Absent {
            return;
        }
        let CodeViewEvent::SelectionChanged { selection, .. } = event else {
            return;
        };
        let Some(doc) = self.shown_document(group, secondary) else {
            return;
        };
        let Resource::Workspace(rel) = &doc.resource else {
            return;
        };
        self.review
            .canvas
            .post_or_queue(HostToCanvasMessage::SyncFocus {
                path: rel.as_str().to_owned(),
                line: selection.active.line.0 as u32,
            });
    }

    // ------------------------------------------------------------------ Trace Import (F6 Channel A)

    /// Imports a `(before, after)` `.rove-trace.json` pair, switches F6 Sequence Diff to
    /// `SequenceSource::RecordedTrace`, and pushes the updated `SequencePayload` to Review Canvas.
    pub fn import_review_trace_pair(
        &mut self,
        before: PathBuf,
        after: PathBuf,
        cx: &mut Context<Self>,
    ) {
        self.review.activated = true;
        self.review.trace_pair = Some(TracePair {
            before_path: before.clone(),
            after_path: after.clone(),
        });
        // A newer import supersedes (and cancels) an older one still parsing.
        if let Some(prev) = self.review.trace_cancel.take() {
            prev.cancel();
        }
        self.review.trace_generation += 1;
        let generation = self.review.trace_generation;
        let cancel = Cancellation::default();
        self.review.trace_cancel = Some(cancel.clone());
        let task = cx
            .background_executor()
            .spawn(async move { diff_recorded_trace_files(&before, &after, &cancel) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |view, cx| {
                if view.review.trace_generation != generation {
                    return;
                }
                view.review.trace_cancel = None;
                view.apply_trace_import_result(result, cx);
            });
        })
        .detach();
    }

    fn apply_trace_import_result(
        &mut self,
        result: rove_base::Result<SequenceDiff>,
        cx: &mut Context<Self>,
    ) {
        {
            let view = self;
            match result {
                Ok(diff) => {
                    view.apply_recorded_sequence_diff(diff, cx);
                }
                Err(Error::Cancelled) => {}
                Err(err) => {
                    let _ = shell::view::report(
                        view,
                        "review.trace.failed",
                        Reason::Receipt,
                        Message {
                            key: "review.trace.failed".into(),
                            args: Arc::from([("error".into(), err.to_string().into())]),
                        },
                        Arc::from([]),
                        cx,
                    );
                }
            }
        }
    }

    fn apply_recorded_sequence_diff(&mut self, diff: SequenceDiff, cx: &mut Context<Self>) {
        let added = diff.added_count;
        let removed = diff.removed_count;
        if let Some(prev) = self.review.snapshot.clone() {
            let mut next = (*prev).clone();
            next.generation = next.generation.wrapping_add(1);
            next.sequence_diff = Arc::new(diff);
            let next = Arc::new(next);
            self.review.snapshot = Some(next.clone());
            self.review.canvas.set_mode(CanvasMode::Sequence);
            if self.review.canvas.backend.borrow().lifecycle() != CanvasLifecycle::Absent {
                self.review.canvas.push_snapshot(&next);
            }
        } else {
            self.review.canvas.set_mode(CanvasMode::Sequence);
            self.refresh_review(cx);
        }
        let _ = shell::view::report(
            self,
            "review.trace.imported",
            Reason::Receipt,
            Message {
                key: "review.trace.imported".into(),
                args: Arc::from([
                    ("added".into(), added.to_string().into()),
                    ("removed".into(), removed.to_string().into()),
                ]),
            },
            Arc::from([]),
            cx,
        );
        cx.notify();
    }

    fn prompt_import_review_trace(&mut self, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: None,
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(mut chosen))) = paths.await else {
                return;
            };
            if chosen.len() >= 2 {
                let before = chosen.remove(0);
                let after = chosen.remove(0);
                let _ = this.update(cx, |view, cx| {
                    view.import_review_trace_pair(before, after, cx);
                });
            }
        })
        .detach();
    }

    // ------------------------------------------------------------------ Local AI Config Modal & Probes

    fn open_review_ai_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(modal) = &self.review.ai_modal {
            window.focus(&modal.focus_handle(cx));
            return;
        }
        let config = self.review.ai_config.clone();
        let probe_states = self.review.probe_states.clone();
        // Listing saved keys decrypts ai-secrets.bin (DPAPI): done off the UI thread below.
        let saved_secrets = BTreeSet::new();
        let theme = self.theme.clone();
        let strings = self.strings.clone();
        let zoom = self.shell.zoom();

        let modal = cx.new(|cx| {
            AiConfigModal::new(
                config,
                probe_states,
                saved_secrets,
                theme,
                strings,
                zoom,
                cx,
            )
        });
        self.review.ai_modal_sub =
            Some(cx.subscribe(&modal, |this, _, event: &AiModalEvent, cx| {
                this.handle_ai_modal_event(event, cx);
            }));
        window.focus(&modal.focus_handle(cx));
        let secrets = self.review.ai_secrets.clone();
        let listing = cx
            .background_executor()
            .spawn(async move { secrets.list_profile_ids().unwrap_or_default() });
        let weak_modal = modal.downgrade();
        cx.spawn(async move |_, cx| {
            let ids = listing.await;
            let _ = weak_modal.update(cx, |m, cx| {
                for id in ids {
                    m.mark_secret_saved(&id, true, cx);
                }
            });
        })
        .detach();
        self.review.ai_modal = Some(modal);
        cx.notify();
    }

    pub(super) fn review_ai_modal_overlay(&self) -> Option<AnyElement> {
        self.review
            .ai_modal
            .as_ref()
            .map(|m| m.clone().into_any_element())
    }

    pub(super) fn dismiss_review_ai_modal(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(modal) = self.review.ai_modal.clone() else {
            return false;
        };
        modal.update(cx, |m, cx| m.confirm_and_close(cx));
        true
    }

    /// Applies a modal config change in memory and persists it (DPAPI secret + ai-config.json)
    /// on the background executor. The returned task completes once persistence finished, so a
    /// connectivity test can wait for a freshly typed key to be stored first.
    fn apply_ai_config_update(
        &mut self,
        config: AiConfig,
        pending_secret: Option<(String, String)>,
        cx: &mut Context<Self>,
    ) -> (bool, Task<()>) {
        let prev_enabled = self.review.ai_config.enabled;
        let prev_features = self.review.ai_config.features;
        let enrichment_changed = prev_enabled != config.enabled || prev_features != config.features;
        if prev_enabled != config.enabled {
            self.write_ai_enabled_setting(config.enabled, cx);
        }
        self.review.ai_config = config;
        self.update_review_status_bar();
        (
            enrichment_changed,
            self.persist_ai_config(pending_secret, cx),
        )
    }

    /// The modal's master switch is stored in `settings.json` (`rove.ai.enabled`), the single
    /// source of truth for the network gate; the change event echoes back harmlessly.
    fn write_ai_enabled_setting(&mut self, enabled: bool, cx: &mut Context<Self>) {
        let task = self.settings.write(
            rove_ai::SETTING_ENABLED.into(),
            Scope::default(),
            Value::Bool(enabled),
            Cancellation::default(),
        );
        let task = cx.background_executor().spawn(task);
        cx.spawn(async move |_, _| {
            if let Err(e) = task.await {
                // Read-only settings (e.g. tests): this window keeps the in-memory switch.
                eprintln!("{}: {e}", rove_ai::SETTING_ENABLED);
            }
        })
        .detach();
    }

    /// Hot reload of `rove.ai.enabled` from settings.json (e.g. the user set it to `false`).
    pub(super) fn review_ai_enabled_setting_changed(&mut self, cx: &mut Context<Self>) {
        let enabled = AiConfig::enabled_setting(&*self.settings);
        if self.review.ai_config.enabled == enabled {
            return;
        }
        self.review.ai_config.enabled = enabled;
        if !enabled {
            if let Some(cancel) = self.review.probe_cancel.take() {
                cancel.cancel();
            }
        }
        if let Some(modal) = &self.review.ai_modal {
            modal.update(cx, |m, cx| m.sync_enabled(enabled, cx));
        }
        self.persist_ai_config(None, cx).detach();
        self.update_review_status_bar();
        // Enrichment on/off changes the analysis result.
        if self.review.snapshot.is_some() {
            self.refresh_review(cx);
        }
        cx.notify();
    }

    fn persist_ai_config(
        &mut self,
        pending_secret: Option<(String, String)>,
        cx: &mut Context<Self>,
    ) -> Task<()> {
        self.review.ai_persist_seq += 1;
        let seq = self.review.ai_persist_seq;
        let written = self.review.ai_persist_written.clone();
        let secrets = self.review.ai_secrets.clone();
        let path = self.review.ai_config_path.clone();
        let mut config = self.review.ai_config.clone();
        let task = cx.background_executor().spawn(async move {
            // Serializes writers and drops a save that a newer one already superseded.
            let mut last = written.lock().unwrap_or_else(|e| e.into_inner());
            let mut stored = None;
            if let Some((profile_id, raw_input)) = pending_secret {
                match secrets.store_user_input(&profile_id, &raw_input) {
                    Ok(key_source) => {
                        let is_dpapi = matches!(key_source, rove_ai::KeySource::Dpapi);
                        if !is_dpapi {
                            let _ = secrets.remove(&profile_id);
                        }
                        if let Some(p) = config.profile_mut(&profile_id) {
                            p.key_source = key_source.clone();
                        }
                        stored = Some((profile_id, key_source, is_dpapi));
                    }
                    Err(err) => eprintln!("review ai secret store: {err}"),
                }
            }
            if *last < seq {
                if let Some(path) = &path {
                    if let Err(err) = config.save_to(path) {
                        eprintln!("review ai config save: {err}");
                    }
                }
                *last = seq;
            }
            stored
        });
        cx.spawn(async move |this, cx| {
            let Some((profile_id, key_source, is_dpapi)) = task.await else {
                return;
            };
            let _ = this.update(cx, |view, cx| {
                if let Some(p) = view.review.ai_config.profile_mut(&profile_id) {
                    p.key_source = key_source;
                }
                if let Some(modal) = &view.review.ai_modal {
                    modal.update(cx, |m, cx| m.mark_secret_saved(&profile_id, is_dpapi, cx));
                }
                // A newer save may have cloned the config before the key source landed.
                view.persist_ai_config(None, cx).detach();
            });
        })
    }

    fn handle_ai_modal_event(&mut self, event: &AiModalEvent, cx: &mut Context<Self>) {
        match event {
            AiModalEvent::ConfigChanged {
                config,
                pending_secret,
            } => {
                self.apply_ai_config_update(config.clone(), pending_secret.clone(), cx)
                    .1
                    .detach();
            }
            AiModalEvent::TestProfile {
                config,
                profile,
                pending_secret,
            } => {
                let (_, persisted) =
                    self.apply_ai_config_update(config.clone(), pending_secret.clone(), cx);
                if pending_secret.is_some() {
                    // Probe only after the typed key is stored, with the updated key source.
                    let fallback = profile.clone();
                    cx.spawn(async move |this, cx| {
                        persisted.await;
                        let _ = this.update(cx, |view, cx| {
                            let profile = view
                                .review
                                .ai_config
                                .profile(&fallback.id)
                                .cloned()
                                .unwrap_or(fallback);
                            view.run_ai_profile_probe(profile, cx);
                        });
                    })
                    .detach();
                } else {
                    persisted.detach();
                    self.run_ai_profile_probe(profile.clone(), cx);
                }
            }
            AiModalEvent::Closed {
                config,
                pending_secret,
            } => {
                let (enrichment_changed, persisted) =
                    self.apply_ai_config_update(config.clone(), pending_secret.clone(), cx);
                persisted.detach();
                self.review.ai_modal = None;
                self.review.ai_modal_sub = None;
                if enrichment_changed && self.review.snapshot.is_some() {
                    self.refresh_review(cx);
                }
            }
        }
        cx.notify();
    }

    /// Runs an asynchronous non-blocking connectivity probe for `profile` with `Cancellation`.
    pub(super) fn run_ai_profile_probe(&mut self, profile: AiProfile, cx: &mut Context<Self>) {
        if let Some(prev) = self.review.probe_cancel.take() {
            prev.cancel();
        }
        self.review.probe_generation = self.review.probe_generation.wrapping_add(1);
        let gen = self.review.probe_generation;
        let cancel = Cancellation::default();
        self.review.probe_cancel = Some(cancel.clone());

        let profile_id = profile.id.clone();
        self.review
            .probe_states
            .insert(profile_id.clone(), ProfileProbeState::Testing);
        if let Some(modal) = &self.review.ai_modal {
            modal.update(cx, |m, cx| {
                m.set_probe_state(&profile_id, ProfileProbeState::Testing, cx);
            });
        }
        self.update_review_status_bar();

        let service = self.review.ai_service_snapshot();
        let task = cx
            .background_executor()
            .spawn(async move { service.probe_profile(&profile, &cancel) });

        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |view, cx| {
                if view.review.probe_generation != gen {
                    return;
                }
                view.review.probe_cancel = None;
                let state = match result {
                    Ok(report) if report.ok => ProfileProbeState::Ok(report),
                    Ok(report) => ProfileProbeState::Err {
                        message: report
                            .diagnostic
                            .clone()
                            .unwrap_or_else(|| "probe failed".to_owned()),
                        report: Some(report),
                    },
                    Err(Error::Cancelled) => ProfileProbeState::Idle,
                    Err(err) => ProfileProbeState::Err {
                        message: err.to_string(),
                        report: None,
                    },
                };
                view.review
                    .probe_states
                    .insert(profile_id.clone(), state.clone());
                if let Some(modal) = &view.review.ai_modal {
                    modal.update(cx, |m, cx| m.set_probe_state(&profile_id, state, cx));
                }
                view.update_review_status_bar();
                cx.notify();
            });
        })
        .detach();
    }

    // ------------------------------------------------------------------ Base Commit QuickPick

    /// Reads the auto base and recent commits on the background executor (git2 on a cold,
    /// large repository can take long enough to stall the window), then shows the picker.
    fn show_review_base_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let root = self.root.clone();
        let default_base = rev::DEFAULT_BASE
            .read(&*self.settings, &Scope::default())
            .unwrap_or_else(|_| "auto".to_owned());
        let task = cx.background_executor().spawn(async move {
            let Ok((repo, _)) = workspace_repository(&root) else {
                return (None, Vec::new());
            };
            let base = detect_base_commit(&repo, Some(&default_base))
                .ok()
                .map(|rev| rev.as_str().chars().take(7).collect::<String>());
            let commits = list_branch_commits(&repo, None, 20).unwrap_or_default();
            (base, commits)
        });
        cx.spawn_in(window, async move |this, cx| {
            let (base, commits) = task.await;
            let _ = this.update_in(cx, |view, window, cx| {
                view.show_review_base_picker_rows(base, commits, window, cx);
            });
        })
        .detach();
    }

    fn show_review_base_picker_rows(
        &mut self,
        auto_base: Option<String>,
        commits: Vec<rove_review::CommitInfo>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut rows = vec![Row {
            id: ItemId("auto".into()),
            label: tr(
                self.strings.as_ref(),
                "review.base.auto",
                &[("base", auto_base.unwrap_or_else(|| "HEAD".to_owned()))],
            )
            .into(),
            detail: None,
            depth: 0,
            expandable: false,
            expanded: false,
            disabled: false,
        }];
        self.review.base_choices.clear();
        self.review
            .base_choices
            .insert("auto".to_owned(), BasePickChoice::Auto);

        for c in commits {
            let key = format!("commit:{}", c.oid);
            let detail = tr(
                self.strings.as_ref(),
                "review.base.commitDetail",
                &[("author", c.author.clone()), ("oid", c.short_oid.clone())],
            );
            rows.push(Row {
                id: ItemId(key.clone().into()),
                label: format!("{}  {}", c.short_oid, c.summary).into(),
                detail: Some(detail.into()),
                depth: 0,
                expandable: false,
                expanded: false,
                disabled: false,
            });
            self.review
                .base_choices
                .insert(key, BasePickChoice::Commit { oid: c.oid });
        }

        let picker = self.ensure_base_picker_view(cx);
        *self
            .review
            .base_picker_accepted
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
        let model = StaticList::new(rows, Version(1));
        if let Ok(id) = picker.update(cx, |q, cx| {
            q.show(
                QuickInputOptions {
                    placeholder: Message::key("review.base.placeholder"),
                    initial: "".into(),
                    items: Arc::new(model),
                    multi_select: false,
                },
                QuickPickConfig {
                    filter: Some(MatchType::Fuzzy),
                    ..Default::default()
                },
                window,
                cx,
            )
        }) {
            self.review.base_picker_id = Some(id);
        }
        cx.notify();
    }

    fn ensure_base_picker_view(&mut self, cx: &mut Context<Self>) -> Entity<QuickInputView> {
        if let Some(view) = &self.review.base_picker {
            return view.clone();
        }
        let service = QuickInputService::new(ListOptions::read(&*self.settings));
        let theme = self.theme.clone();
        let strings = self.strings.clone();
        let view = cx.new(|cx| QuickInputView::new(service, theme, strings, cx));
        let closed = cx.subscribe(&view, |this, _, event: &QuickInputViewEvent, cx| {
            let QuickInputViewEvent::Closed(id) = event;
            if this.review.base_picker_id == Some(*id) {
                this.review.base_picker_id = None;
                this.base_picker_closed(cx);
            }
        });
        let slot = self.review.base_picker_accepted.clone();
        let events = view
            .read(cx)
            .service
            .pick_events()
            .subscribe(Arc::new(move |e| {
                if matches!(e, QuickPickEvent::Accepted { .. }) {
                    *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(e);
                }
            }));
        self.review.base_picker_subs = vec![closed];
        self.review.base_picker_events = Some(events);
        self.review.base_picker = Some(view.clone());
        view
    }

    fn base_picker_closed(&mut self, cx: &mut Context<Self>) {
        let accepted = self
            .review
            .base_picker_accepted
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(QuickPickEvent::Accepted { items, .. }) = accepted {
            if let Some(choice) = items
                .first()
                .and_then(|id| self.review.base_choices.get(id.0.as_ref()))
                .cloned()
            {
                match choice {
                    BasePickChoice::Auto => {
                        self.review.range_override = None;
                    }
                    BasePickChoice::Commit { oid } => {
                        self.review.range_override = Some(ReviewRange {
                            base: GitRev::new(oid),
                            target: ReviewTarget::WorkingTree,
                        });
                    }
                }
                self.refresh_review(cx);
            }
        }
        cx.notify();
    }

    pub(super) fn review_base_picker_overlay(&self) -> Option<AnyElement> {
        self.review.base_picker_id?;
        let view = self.review.base_picker.as_ref()?;
        Some(
            gpui::deferred(
                div()
                    .id("review-base-picker-overlay")
                    .absolute()
                    .inset_0()
                    .flex()
                    .justify_center()
                    .pt(px(40.0 * self.shell.zoom()))
                    .child(view.clone()),
            )
            .with_priority(3)
            .into_any_element(),
        )
    }

    // ------------------------------------------------------------------ Theme, Settings, Zoom Sync

    pub(super) fn review_theme_changed(&mut self, cx: &mut Context<Self>) {
        let theme = self.theme.clone();
        let kind = self.theme_service.current().kind();
        let icons = cx
            .try_global::<super::theme_host::AppIcons>()
            .map(|a| a.0.clone());
        if let Some(sb) = &self.review.sidebar {
            sb.update(cx, |s, cx| {
                s.set_theme(theme.clone(), kind, cx);
                s.set_file_icons(icons, cx);
            });
        }
        if let Some(modal) = &self.review.ai_modal {
            modal.update(cx, |m, cx| m.set_theme(theme.clone(), cx));
        }
        if self.review.canvas.backend.borrow().lifecycle() != CanvasLifecycle::Absent {
            self.review_canvas_push_theme();
        }
    }

    pub(super) fn review_settings_changed(
        &mut self,
        keys: &BTreeSet<Arc<str>>,
        cx: &mut Context<Self>,
    ) {
        let scope = Scope::default();
        if keys.contains(rev::HEATMAP_ENABLED.id) {
            self.review.heatmap_enabled = rev::HEATMAP_ENABLED
                .read(&*self.settings, &scope)
                .unwrap_or(true);
            self.review.applied_overlays.clear();
            self.sync_review_code_overlays(cx);
        }
        if keys.contains(rev::REFACTOR_FOLD_ENABLED.id) {
            self.review.refactor_fold_enabled = rev::REFACTOR_FOLD_ENABLED
                .read(&*self.settings, &scope)
                .unwrap_or(true);
            self.apply_review_refactor_toggle_to_views(cx);
        }
        if self.review.activated
            && keys.iter().any(|k| {
                k.as_ref() == rev::DEFAULT_BASE.id
                    || k.as_ref() == rev::CANVAS_MAX_EXPANDED_CARDS.id
                    || k.as_ref() == rev::BLAST_MAX_OUTER_NODES.id
            })
        {
            self.refresh_review(cx);
        }
        if keys.iter().any(|k| k.starts_with("editor.font"))
            && self.review.canvas.backend.borrow().lifecycle() != CanvasLifecycle::Absent
        {
            self.review_canvas_push_theme();
        }
    }

    pub(super) fn review_zoom_changed(&mut self, cx: &mut Context<Self>) {
        let zoom = self.shell.zoom();
        if let Some(sb) = &self.review.sidebar {
            sb.update(cx, |s, cx| s.set_zoom(zoom, cx));
        }
        if let Some(modal) = &self.review.ai_modal {
            modal.update(cx, |m, cx| m.set_zoom(zoom, cx));
        }
    }
}

/// Formats an engine [`TextKey`] through the string registry.
fn tr_key(strings: &dyn Strings, text: &TextKey) -> String {
    let args: Vec<(&str, String)> = text
        .args
        .iter()
        .map(|(k, v)| (k.as_str(), v.clone()))
        .collect();
    tr(strings, &text.key, &args)
}

/// Replaces the engine's English heat tooltips with registered, localized text.
fn localize_heat_map(strings: &dyn Strings, map: &mut FileHeatMap) {
    for span in &mut map.spans {
        let factors: String = tooltip_factors(&span.factors)
            .map(|f| {
                let text = if f.text.is_empty() {
                    f.label.clone()
                } else {
                    tr_key(strings, &f.text)
                };
                format!(" · {text}")
            })
            .collect();
        span.tooltip = tr(
            strings,
            "review.heat.tooltip",
            &[("score", span.score.to_string()), ("factors", factors)],
        );
    }
}

/// Localizes refactor-fold capsule labels and hover tooltips.
fn localize_refactor_folds(strings: &dyn Strings, folds: &[RefactorFold]) -> Vec<RefactorFold> {
    folds
        .iter()
        .map(|fold| {
            let mut fold = fold.clone();
            if let Some(summary) = &fold.summary_text {
                fold.summary = tr_key(strings, summary);
            }
            if !fold.tooltip_text.is_empty() {
                fold.hover_tooltip = tr_key(strings, &fold.tooltip_text);
            }
            fold
        })
        .collect()
}
