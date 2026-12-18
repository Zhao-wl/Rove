//! Local AI Provider Configuration & Asynchronous Connectivity Test Modal.
//!
//! Minimalist Rove-native modal (`menu.background` + `1px menu.border`, zero hardcoded colors):
//! - Master toggle (`离线确定性` / `AI 增压`)
//! - 4 selectable provider rows (`Claude Code`, `Codex`, `AGY`, `自定义 API`) with live
//!   connectivity status (`✓ 392ms` / `✗` / testing / `—`) + independent `$(plug)` test button
//! - Compact detail form for the selected provider (CLI path + `$(search)` auto-detect + model
//!   override, or Direct API protocol + model + base URL + masked DPAPI/`env:` API key input)
//! - Footer with 4 icon-only AI scope toggles (F1 / F2 / F4 / F5) + primary `完成` button
//!
//! Security guarantee: plaintext API keys are NEVER written to `AiConfig` or `settings.json`;
//! they are emitted strictly as transient `pending_secret` payloads for `rove_ai::SecretStore`
//! (Windows DPAPI) or parsed as `KeySource::EnvVar(VAR_NAME)`.

use super::style::{codicon, native_tooltip, theme_color, tr, with_alpha};
use crate::list_widget::text_input::{TextInput, TextInputColors, TextInputEvent};
use gpui::{
    deferred, div, prelude::*, px, Context, Entity, EventEmitter, FocusHandle, Focusable,
    MouseButton, SharedString, Window,
};
use rove_ai::{
    discover_cli, AiConfig, AiProfile, ApiProtocol, KeySource, ProbeReport, PROFILE_AGY_CLI,
    PROFILE_API_DEFAULT, PROFILE_CLAUDE_CLI, PROFILE_CODEX_CLI,
};
use rove_i18n::Strings;
use rove_theme::Theme;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// Live connectivity test state for one AI profile row.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ProfileProbeState {
    #[default]
    Idle,
    Testing,
    Ok(ProbeReport),
    Err {
        message: String,
        report: Option<ProbeReport>,
    },
}

/// Events emitted by [`AiConfigModal`] to `ReviewHost` / `Workbench`.
#[derive(Clone, Debug)]
pub enum AiModalEvent {
    /// User toggled or edited config; `pending_secret` carries an optional newly-entered API key
    /// `(profile_id, raw_input)` to be encrypted via DPAPI (never persisted into settings JSON).
    ConfigChanged {
        config: AiConfig,
        pending_secret: Option<(String, String)>,
    },
    /// User triggered an asynchronous connectivity probe for a specific profile.
    TestProfile {
        config: AiConfig,
        profile: AiProfile,
        pending_secret: Option<(String, String)>,
    },
    /// User confirmed and closed the modal (`完成`, Esc, close button, or backdrop click).
    Closed {
        config: AiConfig,
        pending_secret: Option<(String, String)>,
    },
}

/// Native GPUI modal view for configuring local CLIs (`claude`/`codex`/`agy`) and Direct APIs.
pub struct AiConfigModal {
    theme: Arc<dyn Theme>,
    strings: Arc<dyn Strings>,
    zoom: f32,
    config: AiConfig,
    selected_id: String,
    probe_states: BTreeMap<String, ProfileProbeState>,
    saved_secret_profiles: BTreeSet<String>,
    detected_cli_paths: BTreeMap<String, Option<String>>,
    cli_path_input: Entity<TextInput>,
    model_input: Entity<TextInput>,
    base_url_input: Entity<TextInput>,
    api_key_input: Entity<TextInput>,
    focus: FocusHandle,
}

impl EventEmitter<AiModalEvent> for AiConfigModal {}

impl Focusable for AiConfigModal {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

impl AiConfigModal {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        config: AiConfig,
        probe_states: BTreeMap<String, ProfileProbeState>,
        saved_secret_profiles: BTreeSet<String>,
        theme: Arc<dyn Theme>,
        strings: Arc<dyn Strings>,
        zoom: f32,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut normalized = config;
        ensure_builtin_profiles(&mut normalized);
        let selected_id = normalized
            .active_profile()
            .map(|p| p.id.clone())
            .unwrap_or_else(|| PROFILE_CLAUDE_CLI.to_owned());

        let colors = input_colors(theme.as_ref());
        let cli_path_input = cx.new(|cx| TextInput::new(cx, colors));
        let model_input = cx.new(|cx| TextInput::new(cx, colors));
        let base_url_input = cx.new(|cx| TextInput::new(cx, colors));
        let api_key_input = cx.new(|cx| {
            let mut input = TextInput::new(cx, colors);
            input.masked = true;
            input
        });

        cx.subscribe(&cli_path_input, |this, _, event: &TextInputEvent, cx| {
            if matches!(event, TextInputEvent::Changed { .. }) {
                this.sync_inputs_to_selected_profile(cx);
            }
        })
        .detach();
        cx.subscribe(&model_input, |this, _, event: &TextInputEvent, cx| {
            if matches!(event, TextInputEvent::Changed { .. }) {
                this.sync_inputs_to_selected_profile(cx);
            }
        })
        .detach();
        cx.subscribe(&base_url_input, |this, _, event: &TextInputEvent, cx| {
            if matches!(event, TextInputEvent::Changed { .. }) {
                this.sync_inputs_to_selected_profile(cx);
            }
        })
        .detach();
        cx.subscribe(&api_key_input, |this, input, event: &TextInputEvent, cx| {
            if let TextInputEvent::Changed { text, .. } = event {
                let is_env = is_env_spec(text);
                input.update(cx, |inp, cx| inp.set_masked(!is_env, cx));
                this.sync_inputs_to_selected_profile(cx);
            }
        })
        .detach();

        // Auto-detect hints scan every PATH directory, so they are filled in on the background
        // executor after the modal opens (never in tests).
        let mut detected_cli_paths = BTreeMap::new();
        let mut cli_kinds = Vec::new();
        for profile in &normalized.profiles {
            if profile.is_cli() {
                detected_cli_paths.insert(profile.id.clone(), None);
                cli_kinds.push((profile.id.clone(), profile.kind));
            }
        }
        if !cfg!(test) && !cli_kinds.is_empty() {
            let task = cx.background_executor().spawn(async move {
                cli_kinds
                    .into_iter()
                    .map(|(id, kind)| (id, discover_cli(kind).map(|p| p.display().to_string())))
                    .collect::<Vec<_>>()
            });
            cx.spawn(async move |this, cx| {
                let found = task.await;
                let _ = this.update(cx, |modal, cx| {
                    for (id, path) in found {
                        modal.detected_cli_paths.insert(id, path);
                    }
                    cx.notify();
                });
            })
            .detach();
        }

        let mut modal = Self {
            theme,
            strings,
            zoom,
            config: normalized,
            selected_id,
            probe_states,
            saved_secret_profiles,
            detected_cli_paths,
            cli_path_input,
            model_input,
            base_url_input,
            api_key_input,
            focus: cx.focus_handle(),
        };
        modal.load_selected_into_inputs(cx);
        modal
    }

    pub fn set_theme(&mut self, theme: Arc<dyn Theme>, cx: &mut Context<Self>) {
        let colors = input_colors(theme.as_ref());
        self.theme = theme;
        for input in [
            &self.cli_path_input,
            &self.model_input,
            &self.base_url_input,
            &self.api_key_input,
        ] {
            input.update(cx, |inp, cx| {
                inp.colors = colors;
                cx.notify();
            });
        }
        cx.notify();
    }

    pub fn set_zoom(&mut self, zoom: f32, cx: &mut Context<Self>) {
        if (self.zoom - zoom).abs() > f32::EPSILON {
            self.zoom = zoom;
            cx.notify();
        }
    }

    pub fn current_config(&self) -> &AiConfig {
        &self.config
    }

    pub fn selected_profile_id(&self) -> &str {
        &self.selected_id
    }

    pub fn probe_state(&self, profile_id: &str) -> &ProfileProbeState {
        self.probe_states
            .get(profile_id)
            .unwrap_or(&ProfileProbeState::Idle)
    }

    pub fn set_probe_state(
        &mut self,
        profile_id: &str,
        state: ProfileProbeState,
        cx: &mut Context<Self>,
    ) {
        self.probe_states.insert(profile_id.to_owned(), state);
        cx.notify();
    }

    pub fn mark_secret_saved(&mut self, profile_id: &str, saved: bool, cx: &mut Context<Self>) {
        if saved {
            self.saved_secret_profiles.insert(profile_id.to_owned());
        } else {
            self.saved_secret_profiles.remove(profile_id);
        }
        if self.selected_id == profile_id {
            let ph = self.api_key_placeholder(profile_id);
            self.api_key_input
                .update(cx, |inp, _| inp.set_placeholder(ph));
        }
        cx.notify();
    }

    /// Programmatic profile selection (also called when clicking a provider row).
    pub fn select_profile(&mut self, profile_id: &str, cx: &mut Context<Self>) {
        if self.selected_id == profile_id || self.config.profile(profile_id).is_none() {
            return;
        }
        let pending = self.commit_current_form(cx);
        self.selected_id = profile_id.to_owned();
        self.config.active_profile = profile_id.to_owned();
        self.load_selected_into_inputs(cx);
        cx.emit(AiModalEvent::ConfigChanged {
            config: self.config.clone(),
            pending_secret: pending,
        });
        cx.notify();
    }

    /// Reflects an external `rove.ai.enabled` change (settings.json edit) without emitting.
    pub fn sync_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.config.enabled != enabled {
            self.config.enabled = enabled;
            cx.notify();
        }
    }

    /// Toggles the master AI enable switch (`离线确定性` <-> `AI 增压`).
    pub fn set_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.config.enabled == enabled {
            return;
        }
        self.config.enabled = enabled;
        let pending = self.commit_current_form(cx);
        cx.emit(AiModalEvent::ConfigChanged {
            config: self.config.clone(),
            pending_secret: pending,
        });
        cx.notify();
    }

    /// Sets the CLI executable path input for the selected CLI profile.
    pub fn set_cli_path_input(&mut self, value: &str, cx: &mut Context<Self>) {
        self.cli_path_input
            .update(cx, |inp, cx| inp.set_text(value, cx));
        self.sync_inputs_to_selected_profile(cx);
    }

    /// Sets the model input for the selected profile.
    pub fn set_model_input(&mut self, value: &str, cx: &mut Context<Self>) {
        self.model_input
            .update(cx, |inp, cx| inp.set_text(value, cx));
        self.sync_inputs_to_selected_profile(cx);
    }

    /// Sets the base URL input for the selected Direct API profile.
    pub fn set_base_url_input(&mut self, value: &str, cx: &mut Context<Self>) {
        self.base_url_input
            .update(cx, |inp, cx| inp.set_text(value, cx));
        self.sync_inputs_to_selected_profile(cx);
    }

    /// Sets the API key input (automatically masking raw keys and unmasking `env:VAR_NAME`).
    pub fn set_api_key_input(&mut self, value: &str, cx: &mut Context<Self>) {
        let masked = !is_env_spec(value);
        self.api_key_input.update(cx, |inp, cx| {
            inp.set_masked(masked, cx);
            inp.set_text(value, cx);
        });
        self.sync_inputs_to_selected_profile(cx);
    }

    /// Returns whether the API key input currently masks characters with `•`.
    pub fn is_api_key_masked(&self, cx: &gpui::App) -> bool {
        self.api_key_input.read(cx).masked
    }

    /// Switches wire protocol template for the selected Direct API profile.
    pub fn set_api_protocol(&mut self, protocol: ApiProtocol, cx: &mut Context<Self>) {
        let Some(profile) = self.config.profile_mut(&self.selected_id) else {
            return;
        };
        if !profile.is_api() {
            return;
        }
        let prev_default_url = profile.kind.default_base_url();
        let prev_default_model = profile.kind.default_model();
        profile.kind = protocol.into_provider_kind();

        let cur_url = self.base_url_input.read(cx).text().trim().to_owned();
        if cur_url.is_empty() || prev_default_url == Some(cur_url.as_str()) {
            let next_url = protocol.default_base_url();
            profile.base_url = Some(next_url.to_owned());
            self.base_url_input
                .update(cx, |inp, cx| inp.set_text(next_url, cx));
        }

        let cur_model = self.model_input.read(cx).text().trim().to_owned();
        if cur_model.is_empty() || prev_default_model == Some(cur_model.as_str()) {
            let next_model = protocol.default_model();
            profile.model = Some(next_model.to_owned());
            self.model_input
                .update(cx, |inp, cx| inp.set_text(next_model, cx));
        }

        let pending = self.commit_current_form(cx);
        cx.emit(AiModalEvent::ConfigChanged {
            config: self.config.clone(),
            pending_secret: pending,
        });
        cx.notify();
    }

    /// Triggers an asynchronous connectivity probe for `profile_id`.
    pub fn trigger_test(&mut self, profile_id: &str, cx: &mut Context<Self>) {
        let pending = self.commit_current_form(cx);
        let Some(profile) = self.config.profile(profile_id).cloned() else {
            return;
        };
        self.probe_states
            .insert(profile_id.to_owned(), ProfileProbeState::Testing);
        cx.emit(AiModalEvent::TestProfile {
            config: self.config.clone(),
            profile,
            pending_secret: pending,
        });
        cx.notify();
    }

    /// Commits pending form changes and emits [`AiModalEvent::Closed`].
    pub fn confirm_and_close(&mut self, cx: &mut Context<Self>) {
        let pending = self.commit_current_form(cx);
        cx.emit(AiModalEvent::Closed {
            config: self.config.clone(),
            pending_secret: pending,
        });
    }

    fn auto_detect_selected_cli(&mut self, cx: &mut Context<Self>) {
        let Some(kind) = self
            .config
            .profile(&self.selected_id)
            .filter(|p| p.is_cli())
            .map(|p| p.kind)
        else {
            return;
        };
        let detected = discover_cli(kind).map(|p| p.display().to_string());
        self.detected_cli_paths
            .insert(self.selected_id.clone(), detected.clone());
        if let Some(path) = detected {
            self.cli_path_input
                .update(cx, |inp, cx| inp.set_text(&path, cx));
            self.sync_inputs_to_selected_profile(cx);
        }
        cx.notify();
    }

    fn toggle_scope(&mut self, scope: ScopeSwitch, cx: &mut Context<Self>) {
        match scope {
            ScopeSwitch::Canvas => {
                self.config.features.canvas_selection = !self.config.features.canvas_selection
            }
            ScopeSwitch::Heat => {
                self.config.features.semantic_heat = !self.config.features.semantic_heat
            }
            ScopeSwitch::Sublayers => {
                self.config.features.core_sublayers = !self.config.features.core_sublayers
            }
            ScopeSwitch::Blast => {
                self.config.features.blast_ranking = !self.config.features.blast_ranking
            }
        }
        let pending = self.commit_current_form(cx);
        cx.emit(AiModalEvent::ConfigChanged {
            config: self.config.clone(),
            pending_secret: pending,
        });
        cx.notify();
    }

    fn sync_inputs_to_selected_profile(&mut self, cx: &mut Context<Self>) {
        let cli_path = non_empty(self.cli_path_input.read(cx).text());
        let model = non_empty(self.model_input.read(cx).text());
        let base_url = non_empty(self.base_url_input.read(cx).text());
        let api_key_raw = self.api_key_input.read(cx).text().trim().to_owned();

        if let Some(profile) = self.config.profile_mut(&self.selected_id) {
            if profile.is_cli() {
                profile.cli_path = cli_path;
                profile.model = model;
            } else {
                profile.model = model;
                profile.base_url = base_url;
                if !api_key_raw.is_empty() {
                    profile.key_source = KeySource::from_user_input(&api_key_raw);
                }
            }
        }
        cx.notify();
    }

    fn commit_current_form(&mut self, cx: &mut Context<Self>) -> Option<(String, String)> {
        self.sync_inputs_to_selected_profile(cx);
        let is_api = self
            .config
            .profile(&self.selected_id)
            .is_some_and(AiProfile::is_api);
        if !is_api {
            return None;
        }
        let raw = self.api_key_input.read(cx).text().trim().to_owned();
        if raw.is_empty() {
            return None;
        }
        if is_env_spec(&raw) {
            if let Some(profile) = self.config.profile_mut(&self.selected_id) {
                profile.key_source = KeySource::from_user_input(&raw);
            }
            return Some((self.selected_id.clone(), raw));
        }
        // Raw API key: hand off for DPAPI encryption and wipe the UI input buffer immediately.
        if let Some(profile) = self.config.profile_mut(&self.selected_id) {
            profile.key_source = KeySource::Dpapi;
        }
        self.saved_secret_profiles.insert(self.selected_id.clone());
        let ph = self.api_key_placeholder(&self.selected_id);
        self.api_key_input.update(cx, |inp, cx| {
            inp.set_text("", cx);
            inp.set_masked(true, cx);
            inp.set_placeholder(ph);
        });
        Some((self.selected_id.clone(), raw))
    }

    fn load_selected_into_inputs(&mut self, cx: &mut Context<Self>) {
        let Some(profile) = self.config.profile(&self.selected_id).cloned() else {
            return;
        };
        let cli_ph = tr(
            self.strings.as_ref(),
            "review.ai.field.cliPathPlaceholder",
            &[],
        );
        let model_ph = tr(
            self.strings.as_ref(),
            "review.ai.field.modelOverridePlaceholder",
            &[],
        );
        let key_ph = self.api_key_placeholder(&profile.id);

        self.cli_path_input.update(cx, |inp, cx| {
            inp.set_placeholder(cli_ph);
            inp.set_text(profile.cli_path.as_deref().unwrap_or(""), cx);
        });
        self.model_input.update(cx, |inp, cx| {
            inp.set_placeholder(model_ph);
            inp.set_text(profile.model.as_deref().unwrap_or(""), cx);
        });
        self.base_url_input.update(cx, |inp, cx| {
            inp.set_placeholder(profile.kind.default_base_url().unwrap_or(""));
            inp.set_text(profile.base_url.as_deref().unwrap_or(""), cx);
        });
        let (key_text, masked) = match &profile.key_source {
            KeySource::EnvVar(var) if !var.trim().is_empty() => {
                (format!("env:{}", var.trim()), false)
            }
            _ => (String::new(), true),
        };
        self.api_key_input.update(cx, |inp, cx| {
            inp.set_placeholder(key_ph);
            inp.set_masked(masked, cx);
            inp.set_text(&key_text, cx);
        });
    }

    fn api_key_placeholder(&self, profile_id: &str) -> String {
        if self.saved_secret_profiles.contains(profile_id) {
            tr(
                self.strings.as_ref(),
                "review.ai.field.apiKeySavedPlaceholder",
                &[],
            )
        } else {
            tr(
                self.strings.as_ref(),
                "review.ai.field.apiKeyPlaceholder",
                &[],
            )
        }
    }

    fn profile_short_name(&self, profile: &AiProfile) -> String {
        let key = match profile.id.as_str() {
            PROFILE_CLAUDE_CLI => Some("review.ai.provider.claude"),
            PROFILE_CODEX_CLI => Some("review.ai.provider.codex"),
            PROFILE_AGY_CLI => Some("review.ai.provider.agy"),
            PROFILE_API_DEFAULT => Some("review.ai.provider.api"),
            _ => None,
        };
        match key {
            Some(k) => tr(self.strings.as_ref(), k, &[]),
            None => profile.display_name.clone(),
        }
    }

    fn profile_row_tooltip(&self, profile: &AiProfile) -> String {
        let key = match profile.id.as_str() {
            PROFILE_CLAUDE_CLI => "review.ai.provider.claudeTip",
            PROFILE_CODEX_CLI => "review.ai.provider.codexTip",
            PROFILE_AGY_CLI => "review.ai.provider.agyTip",
            _ => "review.ai.provider.apiTip",
        };
        tr(self.strings.as_ref(), key, &[])
    }

    fn profile_summary(&self, profile: &AiProfile) -> String {
        if profile.is_cli() {
            if let Some(explicit) = profile.explicit_cli_path() {
                return compact_path(explicit);
            }
            if let Some(Some(detected)) = self.detected_cli_paths.get(&profile.id) {
                return compact_path(detected);
            }
            if let Some(model) = profile.explicit_model() {
                return model.to_owned();
            }
            tr(
                self.strings.as_ref(),
                "review.ai.sub.autoDetect",
                &[(
                    "bin",
                    profile.kind.cli_binary_name().unwrap_or("cli").to_owned(),
                )],
            )
        } else {
            let model = profile.effective_model().unwrap_or_default();
            let proto = match profile
                .api_protocol()
                .unwrap_or(ApiProtocol::OpenAiCompatible)
            {
                ApiProtocol::OpenAiCompatible => "OpenAI",
                ApiProtocol::Anthropic => "Anthropic",
                ApiProtocol::Gemini => "Gemini",
            };
            if model.is_empty() {
                proto.to_owned()
            } else {
                format!("{proto} · {model}")
            }
        }
    }

    fn probe_display(&self, profile_id: &str) -> (String, String, StatusTone) {
        match self.probe_state(profile_id) {
            ProfileProbeState::Idle => (
                tr(self.strings.as_ref(), "review.ai.status.idle", &[]),
                tr(self.strings.as_ref(), "review.ai.status.idleTooltip", &[]),
                StatusTone::Idle,
            ),
            ProfileProbeState::Testing => (
                tr(self.strings.as_ref(), "review.ai.status.testing", &[]),
                tr(self.strings.as_ref(), "review.ai.status.testing", &[]),
                StatusTone::Busy,
            ),
            ProfileProbeState::Ok(report) => {
                let text = tr(
                    self.strings.as_ref(),
                    "review.ai.status.ok",
                    &[("ms", report.latency_ms.to_string())],
                );
                let tip = tr(
                    self.strings.as_ref(),
                    "review.ai.status.okTooltip",
                    &[
                        ("ms", report.latency_ms.to_string()),
                        ("target", report.resolved_path_or_url.clone()),
                        (
                            "model",
                            report
                                .detected_model
                                .clone()
                                .unwrap_or_else(|| "default".to_owned()),
                        ),
                        ("auth", report.auth_summary.clone()),
                    ],
                );
                (text, tip, StatusTone::Ok)
            }
            ProfileProbeState::Err { message, report } => {
                let diag = report
                    .as_ref()
                    .and_then(|r| r.diagnostic.clone())
                    .unwrap_or_else(|| message.clone());
                let target = report
                    .as_ref()
                    .map(|r| r.resolved_path_or_url.clone())
                    .filter(|t| !t.is_empty())
                    .unwrap_or_else(|| "-".to_owned());
                let text = tr(self.strings.as_ref(), "review.ai.status.err", &[]);
                let tip = tr(
                    self.strings.as_ref(),
                    "review.ai.status.errTooltip",
                    &[("diagnostic", diag), ("target", target)],
                );
                (text, tip, StatusTone::Err)
            }
        }
    }
}

#[derive(Clone, Copy)]
enum StatusTone {
    Idle,
    Busy,
    Ok,
    Err,
}

#[derive(Clone, Copy)]
enum ScopeSwitch {
    Canvas,
    Heat,
    Sublayers,
    Blast,
}

impl Render for AiConfigModal {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let z = self.zoom.max(0.5);
        let theme = self.theme.as_ref();

        let backdrop_bg = with_alpha(theme_color(theme, &["editor.background"]), 0.55);
        let modal_bg = theme_color(theme, &["menu.background", "editorWidget.background"]);
        let surface_bg = theme_color(theme, &["sideBar.background", "editorWidget.background"]);
        let editor_bg = theme_color(theme, &["input.background", "editor.background"]);
        let fg = theme_color(
            theme,
            &["menu.foreground", "sideBar.foreground", "foreground"],
        );
        let strong = theme_color(
            theme,
            &["tab.activeForeground", "list.activeSelectionForeground"],
        );
        let muted = theme_color(theme, &["descriptionForeground", "tab.inactiveForeground"]);
        let dim = theme_color(theme, &["disabledForeground", "descriptionForeground"]);
        let border = theme_color(
            theme,
            &["menu.border", "editorWidget.border", "sideBar.border"],
        );
        let input_border = theme_color(theme, &["input.border", "menu.border"]);
        let hover_bg = theme_color(theme, &["list.hoverBackground", "toolbar.hoverBackground"]);
        let active_bg = theme_color(
            theme,
            &["list.activeSelectionBackground", "toolbar.activeBackground"],
        );
        let accent = theme_color(theme, &["tab.activeBorderTop", "focusBorder"]);
        let accent_soft = with_alpha(accent, 0.18);
        let btn_bg = theme_color(theme, &["button.background", "tab.activeBorderTop"]);
        let btn_fg = theme_color(theme, &["button.foreground", "tab.activeForeground"]);
        let btn_hover = theme_color(theme, &["button.hoverBackground", "button.background"]);
        let sec_btn_bg = theme_color(
            theme,
            &["button.secondaryBackground", "editorWidget.background"],
        );
        let sec_btn_fg = theme_color(theme, &["button.secondaryForeground", "foreground"]);
        let ok_fg = theme_color(
            theme,
            &[
                "testing.iconPassed",
                "gitDecoration.addedResourceForeground",
            ],
        );
        let err_fg = theme_color(theme, &["editorError.foreground", "errorForeground"]);

        let enabled = self.config.enabled;
        let mode_label = tr(
            self.strings.as_ref(),
            if enabled {
                "review.ai.modeBoost"
            } else {
                "review.ai.modeOffline"
            },
            &[],
        );

        // ---------------------------------------------------------------- Header (36px)
        let header = div()
            .id("ai-modal-header")
            .h(px(36.0 * z))
            .px(px(12.0 * z))
            .flex_shrink_0()
            .bg(surface_bg)
            .border_b_1()
            .border_color(border)
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0 * z))
                    .text_size(px(12.0 * z))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(strong)
                    .child(
                        div()
                            .text_color(accent)
                            .child(codicon("sparkle", px(14.0 * z))),
                    )
                    .child(tr(self.strings.as_ref(), "review.ai.title", &[])),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0 * z))
                    .child(
                        div()
                            .id("ai-master-toggle")
                            .debug_selector(|| "ai-master-toggle".to_owned())
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.0 * z))
                            .cursor_pointer()
                            .tooltip(native_tooltip(
                                tr(self.strings.as_ref(), "review.ai.masterTooltip", &[]),
                                theme,
                                z,
                            ))
                            .child(
                                div()
                                    .text_size(px(11.0 * z))
                                    .text_color(if enabled { strong } else { muted })
                                    .child(mode_label),
                            )
                            .child(
                                div()
                                    .w(px(28.0 * z))
                                    .h(px(15.0 * z))
                                    .rounded_full()
                                    .border_1()
                                    .border_color(if enabled { btn_bg } else { input_border })
                                    .bg(if enabled { btn_bg } else { editor_bg })
                                    .flex()
                                    .items_center()
                                    .px(px(1.5 * z))
                                    .when(enabled, |d| d.justify_end())
                                    .when(!enabled, |d| d.justify_start())
                                    .child(
                                        div()
                                            .w(px(10.0 * z))
                                            .h(px(10.0 * z))
                                            .rounded_full()
                                            .bg(if enabled { btn_fg } else { muted }),
                                    ),
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.set_enabled(!this.config.enabled, cx);
                            })),
                    )
                    .child(
                        div()
                            .id("ai-modal-close")
                            .debug_selector(|| "ai-modal-close".to_owned())
                            .w(px(22.0 * z))
                            .h(px(22.0 * z))
                            .rounded(px(4.0 * z))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .text_color(muted)
                            .hover(move |s| s.bg(hover_bg).text_color(strong))
                            .tooltip(native_tooltip(
                                tr(self.strings.as_ref(), "review.ai.closeTooltip", &[]),
                                theme,
                                z,
                            ))
                            .child(codicon("close", px(14.0 * z)))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.confirm_and_close(cx);
                            })),
                    ),
            );

        // ---------------------------------------------------------------- Provider Rows (4)
        let mut prov_list = div()
            .id("ai-provider-list")
            .debug_selector(|| "ai-provider-list".to_owned())
            .flex()
            .flex_col()
            .rounded(px(4.0 * z))
            .border_1()
            .border_color(border)
            .bg(surface_bg)
            .overflow_hidden();

        let profiles = self.config.profiles.clone();
        let last_idx = profiles.len().saturating_sub(1);
        for (idx, profile) in profiles.iter().enumerate() {
            let pid = profile.id.clone();
            let pid_select = pid.clone();
            let pid_test = pid.clone();
            let selected = self.selected_id == pid;
            let short_name = self.profile_short_name(profile);
            let summary = self.profile_summary(profile);
            let row_tip = self.profile_row_tooltip(profile);
            let (st_text, st_tip, st_tone) = self.probe_display(&pid);
            let st_color = match st_tone {
                StatusTone::Ok => ok_fg,
                StatusTone::Err => err_fg,
                StatusTone::Busy => accent,
                StatusTone::Idle => dim,
            };
            let test_tip = tr(self.strings.as_ref(), "review.ai.testTooltip", &[]);

            let radio = div()
                .w(px(12.0 * z))
                .h(px(12.0 * z))
                .rounded_full()
                .flex_shrink_0()
                .border_1()
                .border_color(if selected { accent } else { muted })
                .flex()
                .items_center()
                .justify_center()
                .when(selected, |d| {
                    d.child(
                        div()
                            .w(px(6.0 * z))
                            .h(px(6.0 * z))
                            .rounded_full()
                            .bg(accent),
                    )
                });

            let row = div()
                .id(SharedString::from(format!("ai-row-{pid}")))
                .debug_selector(move || format!("ai-row-{pid}"))
                .h(px(32.0 * z))
                .px(px(10.0 * z))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0 * z))
                .cursor_pointer()
                .text_size(px(12.0 * z))
                .when(idx < last_idx, |d| d.border_b_1().border_color(border))
                .when(selected, |d| d.bg(active_bg).text_color(strong))
                .when(!selected, |d| d.hover(move |s| s.bg(hover_bg)))
                .tooltip(native_tooltip(row_tip, theme, z))
                .child(radio)
                .child(
                    div()
                        .min_w(px(84.0 * z))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .child(short_name),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .truncate()
                        .text_size(px(11.0 * z))
                        .text_color(muted)
                        .child(summary),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("ai-status-{}", profile.id)))
                        .debug_selector({
                            let id = profile.id.clone();
                            move || format!("ai-status-{id}")
                        })
                        .min_w(px(58.0 * z))
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_end()
                        .gap(px(3.0 * z))
                        .text_size(px(11.0 * z))
                        .text_color(st_color)
                        .tooltip(native_tooltip(st_tip, theme, z))
                        .when(matches!(st_tone, StatusTone::Busy), |d| {
                            d.child(codicon("sync", px(11.0 * z)))
                        })
                        .child(st_text),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("ai-test-{}", profile.id)))
                        .debug_selector({
                            let id = profile.id.clone();
                            move || format!("ai-test-{id}")
                        })
                        .w(px(22.0 * z))
                        .h(px(22.0 * z))
                        .rounded(px(4.0 * z))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .text_color(muted)
                        .hover(move |s| s.bg(hover_bg).text_color(strong))
                        .tooltip(native_tooltip(test_tip, theme, z))
                        .child(codicon("plug", px(13.0 * z)))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.select_profile(&pid_test, cx);
                            this.trigger_test(&pid_test, cx);
                            cx.stop_propagation();
                        })),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.select_profile(&pid_select, cx);
                }));

            prov_list = prov_list.child(row);
        }

        // ---------------------------------------------------------------- Compact Detail Form
        let selected_profile = self
            .config
            .profile(&self.selected_id)
            .cloned()
            .unwrap_or_else(AiProfile::default_claude_cli);

        let form_box = |input: Entity<TextInput>| {
            div()
                .flex_1()
                .min_w_0()
                .h(px(24.0 * z))
                .px(px(6.0 * z))
                .rounded(px(3.0 * z))
                .bg(editor_bg)
                .border_1()
                .border_color(input_border)
                .flex()
                .items_center()
                .text_size(px(11.5 * z))
                .child(input)
        };

        let form_label = |key: &str| {
            div()
                .w(px(62.0 * z))
                .flex_shrink_0()
                .text_size(px(11.5 * z))
                .text_color(muted)
                .child(tr(self.strings.as_ref(), key, &[]))
        };

        let test_btn_id = self.selected_id.clone();
        let detail_test_btn = div()
            .id("ai-detail-test")
            .debug_selector(|| "ai-detail-test".to_owned())
            .h(px(24.0 * z))
            .px(px(9.0 * z))
            .rounded(px(3.0 * z))
            .border_1()
            .border_color(input_border)
            .bg(sec_btn_bg)
            .text_color(sec_btn_fg)
            .text_size(px(11.5 * z))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(5.0 * z))
            .flex_shrink_0()
            .cursor_pointer()
            .hover(move |s| s.bg(hover_bg).text_color(strong))
            .tooltip(native_tooltip(
                tr(self.strings.as_ref(), "review.ai.testTooltip", &[]),
                theme,
                z,
            ))
            .child(codicon("plug", px(12.0 * z)))
            .child(tr(self.strings.as_ref(), "review.ai.testButton", &[]))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.trigger_test(&test_btn_id, cx);
            }));

        let mut detail = div()
            .id("ai-provider-detail")
            .debug_selector(|| "ai-provider-detail".to_owned())
            .flex()
            .flex_col()
            .gap(px(8.0 * z))
            .p(px(10.0 * z))
            .rounded(px(4.0 * z))
            .border_1()
            .border_color(border)
            .bg(surface_bg);

        if selected_profile.is_cli() {
            detail = detail
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0 * z))
                        .child(form_label("review.ai.field.cliPath"))
                        .child(form_box(self.cli_path_input.clone()))
                        .child(
                            div()
                                .id("ai-auto-detect")
                                .debug_selector(|| "ai-auto-detect".to_owned())
                                .w(px(24.0 * z))
                                .h(px(24.0 * z))
                                .rounded(px(3.0 * z))
                                .border_1()
                                .border_color(input_border)
                                .bg(sec_btn_bg)
                                .text_color(muted)
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .hover(move |s| s.bg(hover_bg).text_color(strong))
                                .tooltip(native_tooltip(
                                    tr(self.strings.as_ref(), "review.ai.autoDetectTooltip", &[]),
                                    theme,
                                    z,
                                ))
                                .child(codicon("search", px(13.0 * z)))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.auto_detect_selected_cli(cx);
                                })),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0 * z))
                        .child(form_label("review.ai.field.modelOverride"))
                        .child(form_box(self.model_input.clone()))
                        .child(detail_test_btn),
                );
        } else {
            let current_proto = selected_profile
                .api_protocol()
                .unwrap_or(ApiProtocol::OpenAiCompatible);
            let proto_pill =
                |id: &'static str, label: String, proto: ApiProtocol, cx: &mut Context<Self>| {
                    let active = current_proto == proto;
                    div()
                        .id(id)
                        .debug_selector(move || id.to_owned())
                        .h(px(22.0 * z))
                        .px(px(8.0 * z))
                        .rounded(px(3.0 * z))
                        .border_1()
                        .border_color(if active { accent } else { input_border })
                        .bg(if active { accent_soft } else { editor_bg })
                        .text_color(if active { accent } else { muted })
                        .text_size(px(11.0 * z))
                        .flex()
                        .items_center()
                        .cursor_pointer()
                        .hover(move |s| s.text_color(strong))
                        .child(label)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.set_api_protocol(proto, cx);
                        }))
                };

            detail = detail
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0 * z))
                        .child(form_label("review.ai.field.protocol"))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(5.0 * z))
                                .child(proto_pill(
                                    "ai-proto-openai",
                                    tr(
                                        self.strings.as_ref(),
                                        "review.ai.proto.openaiCompatible",
                                        &[],
                                    ),
                                    ApiProtocol::OpenAiCompatible,
                                    cx,
                                ))
                                .child(proto_pill(
                                    "ai-proto-anthropic",
                                    "Anthropic".to_owned(),
                                    ApiProtocol::Anthropic,
                                    cx,
                                ))
                                .child(proto_pill(
                                    "ai-proto-gemini",
                                    "Gemini".to_owned(),
                                    ApiProtocol::Gemini,
                                    cx,
                                )),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0 * z))
                        .child(form_label("review.ai.field.modelOverride"))
                        .child(form_box(self.model_input.clone())),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0 * z))
                        .child(form_label("review.ai.field.baseUrl"))
                        .child(form_box(self.base_url_input.clone())),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0 * z))
                        .child(form_label("review.ai.field.apiKey"))
                        .child(form_box(self.api_key_input.clone()))
                        .child(
                            div()
                                .id("ai-dpapi-lock")
                                .debug_selector(|| "ai-dpapi-lock".to_owned())
                                .w(px(22.0 * z))
                                .h(px(22.0 * z))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_color(ok_fg)
                                .tooltip(native_tooltip(
                                    tr(self.strings.as_ref(), "review.ai.dpapiTooltip", &[]),
                                    theme,
                                    z,
                                ))
                                .child(codicon("lock", px(13.0 * z))),
                        )
                        .child(detail_test_btn),
                );
        }

        // ---------------------------------------------------------------- Footer (36px)
        let scope_btn = |id: &'static str,
                         icon_name: &'static str,
                         tip_key: &'static str,
                         on: bool,
                         scope: ScopeSwitch,
                         cx: &mut Context<Self>| {
            let state_text = tr(
                self.strings.as_ref(),
                if on {
                    "review.ai.state.on"
                } else {
                    "review.ai.state.off"
                },
                &[],
            );
            let tip = tr(self.strings.as_ref(), tip_key, &[("state", state_text)]);
            div()
                .id(id)
                .debug_selector(move || id.to_owned())
                .w(px(24.0 * z))
                .h(px(24.0 * z))
                .rounded(px(4.0 * z))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .text_color(if on { accent } else { dim })
                .when(on, |d| d.bg(accent_soft))
                .hover(move |s| s.bg(hover_bg).text_color(strong))
                .tooltip(native_tooltip(tip, theme, z))
                .child(codicon(icon_name, px(14.0 * z)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.toggle_scope(scope, cx);
                }))
        };

        let footer = div()
            .id("ai-modal-footer")
            .h(px(36.0 * z))
            .px(px(12.0 * z))
            .flex_shrink_0()
            .bg(surface_bg)
            .border_t_1()
            .border_color(border)
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(4.0 * z))
                    .child(scope_btn(
                        "ai-scope-canvas",
                        "layout",
                        "review.ai.scope.canvas",
                        self.config.features.canvas_selection,
                        ScopeSwitch::Canvas,
                        cx,
                    ))
                    .child(scope_btn(
                        "ai-scope-heat",
                        "flame",
                        "review.ai.scope.heat",
                        self.config.features.semantic_heat,
                        ScopeSwitch::Heat,
                        cx,
                    ))
                    .child(scope_btn(
                        "ai-scope-sublayers",
                        "layers",
                        "review.ai.scope.sublayers",
                        self.config.features.core_sublayers,
                        ScopeSwitch::Sublayers,
                        cx,
                    ))
                    .child(scope_btn(
                        "ai-scope-blast",
                        "radio-tower",
                        "review.ai.scope.blast",
                        self.config.features.blast_ranking,
                        ScopeSwitch::Blast,
                        cx,
                    )),
            )
            .child(
                div()
                    .id("ai-done-btn")
                    .debug_selector(|| "ai-done-btn".to_owned())
                    .h(px(24.0 * z))
                    .px(px(14.0 * z))
                    .rounded(px(3.0 * z))
                    .bg(btn_bg)
                    .text_color(btn_fg)
                    .text_size(px(12.0 * z))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .hover(move |s| s.bg(btn_hover))
                    .child(tr(self.strings.as_ref(), "review.ai.done", &[]))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.confirm_and_close(cx);
                    })),
            );

        let body = div()
            .p(px(10.0 * z))
            .flex()
            .flex_col()
            .gap(px(10.0 * z))
            .when(!enabled, |d| d.opacity(0.68))
            .child(prov_list)
            .child(detail);

        deferred(
            div()
                .id("review-ai-modal-backdrop")
                .debug_selector(|| "review-ai-modal-backdrop".to_owned())
                .occlude()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(backdrop_bg)
                .track_focus(&self.focus)
                .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                    if event.keystroke.key == "escape" && !event.keystroke.modifiers.modified() {
                        this.confirm_and_close(cx);
                        cx.stop_propagation();
                    }
                }))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.confirm_and_close(cx);
                }))
                .child(
                    div()
                        .id("review-ai-modal")
                        .debug_selector(|| "review-ai-modal".to_owned())
                        .occlude()
                        .w(px(510.0 * z))
                        .max_w(gpui::relative(0.94))
                        .rounded(px(5.0 * z))
                        .bg(modal_bg)
                        .text_color(fg)
                        .border_1()
                        .border_color(border)
                        .shadow_lg()
                        .overflow_hidden()
                        .flex()
                        .flex_col()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .child(header)
                        .child(body)
                        .child(footer)
                        .child(crate::markdown::occlusion_marker()),
                ),
        )
        .with_priority(4)
    }
}

fn ensure_builtin_profiles(config: &mut AiConfig) {
    config.normalize();
    for default in AiConfig::default_profiles() {
        if config.profile(&default.id).is_none() {
            config.profiles.push(default);
        }
    }
}

fn input_colors(theme: &dyn Theme) -> TextInputColors {
    TextInputColors {
        text: theme_color(
            theme,
            &["input.foreground", "editor.foreground", "foreground"],
        ),
        placeholder: theme_color(
            theme,
            &["input.placeholderForeground", "descriptionForeground"],
        ),
        caret: theme_color(
            theme,
            &["editorCursor.foreground", "input.foreground", "foreground"],
        ),
        selection: with_alpha(
            theme_color(theme, &["tab.activeBorderTop", "focusBorder"]),
            0.35,
        ),
    }
}

fn non_empty(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

fn is_env_spec(raw: &str) -> bool {
    let trimmed = raw.trim();
    // `get` instead of slicing: the input may start with multi-byte characters (e.g. 中文).
    trimmed
        .get(..4)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("env:"))
}

fn compact_path(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() <= 34 {
        return trimmed.to_owned();
    }
    if let Some(name) = std::path::Path::new(trimmed)
        .file_name()
        .and_then(|n| n.to_str())
    {
        format!("…\\{name}")
    } else {
        trimmed.chars().take(34).collect()
    }
}
