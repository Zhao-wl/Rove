//! Configuration model and persistence for Rove local AI providers.
//!
//! All persisted configuration (`%APPDATA%\Rove\ai-config.json` and `rove.ai.*` settings)
//! stores only non-sensitive metadata (`id`, `kind`, `display_name`, `cli_path`, `model`,
//! `base_url`, and `key_source`). Plaintext API keys are **never** part of [`AiProfile`]
//! or [`AiConfig`] and are stored separately via Windows DPAPI in [`crate::secrets`].

use rove_base::{Error, Result, Value};
use rove_config::{Scope, Setting, SettingRegistry, Settings};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

/// Subdirectory under `%APPDATA%` where Rove stores user-scoped AI configuration.
pub const CONFIG_DIR_NAME: &str = "Rove";
/// Filename for non-sensitive AI profile configuration (`%APPDATA%\Rove\ai-config.json`).
pub const CONFIG_FILE_NAME: &str = "ai-config.json";

/// Default profile ID for Claude Code CLI.
pub const PROFILE_CLAUDE_CLI: &str = "claude-cli";
/// Default profile ID for Codex CLI.
pub const PROFILE_CODEX_CLI: &str = "codex-cli";
/// Default profile ID for Antigravity CLI (`agy`).
pub const PROFILE_AGY_CLI: &str = "agy-cli";
/// Default profile ID for Direct API.
pub const PROFILE_API_DEFAULT: &str = "api-default";

/// Settings registry keys (`docs/review/TECHNICAL_DESIGN.md` §5.2).
pub const SETTING_ENABLED: &str = "rove.ai.enabled";
pub const SETTING_ACTIVE_PROFILE: &str = "rove.ai.activeProfile";
pub const SETTING_PROFILES: &str = "rove.ai.profiles";
pub const SETTING_REVIEW_FEATURES: &str = "rove.ai.reviewFeatures";

/// Default OpenAI-compatible base URL.
pub const DEFAULT_OPENAI_BASE_URL: &str = "https://api.openai.com/v1";
/// Default Anthropic Messages base URL.
pub const DEFAULT_ANTHROPIC_BASE_URL: &str = "https://api.anthropic.com";
/// Default Google Gemini API base URL.
pub const DEFAULT_GEMINI_BASE_URL: &str = "https://generativelanguage.googleapis.com";

/// Default model hint for OpenAI-compatible endpoints.
pub const DEFAULT_OPENAI_MODEL: &str = "gpt-4o-mini";
/// Default model hint for Anthropic Messages endpoints.
pub const DEFAULT_ANTHROPIC_MODEL: &str = "claude-3-5-haiku-latest";
/// Default model hint for Google Gemini endpoints.
pub const DEFAULT_GEMINI_MODEL: &str = "gemini-2.5-flash";

/// Supported local AI engine kinds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AiProviderKind {
    ClaudeCodeCli,
    CodexCli,
    AgyCli,
    OpenAiCompatibleApi,
    AnthropicApi,
    GeminiApi,
}

impl AiProviderKind {
    /// Returns `true` when this provider executes a local CLI binary.
    pub const fn is_cli(self) -> bool {
        matches!(self, Self::ClaudeCodeCli | Self::CodexCli | Self::AgyCli)
    }

    /// Returns `true` when this provider calls a Direct HTTP/HTTPS API via WinHTTP.
    pub const fn is_api(self) -> bool {
        !self.is_cli()
    }

    /// Maps Direct API provider kinds to their wire [`ApiProtocol`].
    pub const fn api_protocol(self) -> Option<ApiProtocol> {
        match self {
            Self::OpenAiCompatibleApi => Some(ApiProtocol::OpenAiCompatible),
            Self::AnthropicApi => Some(ApiProtocol::Anthropic),
            Self::GeminiApi => Some(ApiProtocol::Gemini),
            Self::ClaudeCodeCli | Self::CodexCli | Self::AgyCli => None,
        }
    }

    /// Canonical executable stem for CLI provider kinds.
    pub const fn cli_binary_name(self) -> Option<&'static str> {
        match self {
            Self::ClaudeCodeCli => Some("claude"),
            Self::CodexCli => Some("codex"),
            Self::AgyCli => Some("agy"),
            Self::OpenAiCompatibleApi | Self::AnthropicApi | Self::GeminiApi => None,
        }
    }

    /// Default Base URL for API provider kinds.
    pub const fn default_base_url(self) -> Option<&'static str> {
        match self.api_protocol() {
            Some(protocol) => Some(protocol.default_base_url()),
            None => None,
        }
    }

    /// Default model name for API provider kinds.
    pub const fn default_model(self) -> Option<&'static str> {
        match self.api_protocol() {
            Some(protocol) => Some(protocol.default_model()),
            None => None,
        }
    }
}

/// Wire protocol templates supported by Direct API profiles.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ApiProtocol {
    OpenAiCompatible,
    Anthropic,
    Gemini,
}

impl ApiProtocol {
    /// Converts this protocol back to the corresponding [`AiProviderKind`].
    pub const fn into_provider_kind(self) -> AiProviderKind {
        match self {
            Self::OpenAiCompatible => AiProviderKind::OpenAiCompatibleApi,
            Self::Anthropic => AiProviderKind::AnthropicApi,
            Self::Gemini => AiProviderKind::GeminiApi,
        }
    }

    /// Default API base URL for this protocol.
    pub const fn default_base_url(self) -> &'static str {
        match self {
            Self::OpenAiCompatible => DEFAULT_OPENAI_BASE_URL,
            Self::Anthropic => DEFAULT_ANTHROPIC_BASE_URL,
            Self::Gemini => DEFAULT_GEMINI_BASE_URL,
        }
    }

    /// Default model name for this protocol.
    pub const fn default_model(self) -> &'static str {
        match self {
            Self::OpenAiCompatible => DEFAULT_OPENAI_MODEL,
            Self::Anthropic => DEFAULT_ANTHROPIC_MODEL,
            Self::Gemini => DEFAULT_GEMINI_MODEL,
        }
    }
}

/// Where a Direct API profile resolves its API key from.
///
/// Serializes cleanly as `"dpapi"` or `"env:VAR_NAME"` (matching `TECHNICAL_DESIGN.md` §4.7.3)
/// while also deserializing enum-tagged JSON (`{"EnvVar": "VAR_NAME"}`) for compatibility.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum KeySource {
    /// Encrypted in `%APPDATA%\Rove\ai-secrets.bin` using Windows DPAPI.
    #[default]
    Dpapi,
    /// Read dynamically from the named process environment variable.
    EnvVar(String),
}

impl KeySource {
    /// Parses a user-entered secret or key-source specification.
    ///
    /// Any input starting with `env:` (case-insensitive) is interpreted as [`KeySource::EnvVar`];
    /// all other inputs indicate that the secret is stored via [`KeySource::Dpapi`].
    pub fn from_user_input(input: &str) -> Self {
        match parse_env_prefix(input) {
            Some(var_name) => Self::EnvVar(var_name.to_string()),
            None => Self::Dpapi,
        }
    }

    /// Parses a persisted string representation (`"dpapi"` or `"env:VAR_NAME"`).
    pub fn parse_spec(spec: &str) -> Option<Self> {
        let trimmed = spec.trim();
        if trimmed.eq_ignore_ascii_case("dpapi") {
            return Some(Self::Dpapi);
        }
        if let Some(var) = parse_env_prefix(trimmed) {
            if !var.is_empty() {
                return Some(Self::EnvVar(var.to_string()));
            }
        }
        None
    }

    /// Formats this key source into its canonical string form (`"dpapi"` or `"env:VAR_NAME"`).
    pub fn to_spec_string(&self) -> String {
        match self {
            Self::Dpapi => "dpapi".to_string(),
            Self::EnvVar(name) => format!("env:{}", name.trim()),
        }
    }

    /// Human-readable non-sensitive summary suitable for `ProbeReport::auth_summary`.
    pub fn summary(&self) -> String {
        match self {
            Self::Dpapi => "dpapi".to_string(),
            Self::EnvVar(name) => format!("env:{}", name.trim()),
        }
    }
}

pub(crate) fn parse_env_prefix(input: &str) -> Option<&str> {
    let trimmed = input.trim();
    if trimmed.len() >= 4 && trimmed[..4].eq_ignore_ascii_case("env:") {
        Some(trimmed[4..].trim())
    } else {
        None
    }
}

impl Serialize for KeySource {
    fn serialize<S>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&self.to_spec_string())
    }
}

impl<'de> Deserialize<'de> for KeySource {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum KeySourceRepr {
            Spec(String),
            Tagged {
                #[serde(rename = "EnvVar")]
                env_var: String,
            },
        }

        match KeySourceRepr::deserialize(deserializer)? {
            KeySourceRepr::Spec(spec) => {
                if spec.trim().eq_ignore_ascii_case("dpapi") {
                    Ok(Self::Dpapi)
                } else if let Some(var) = parse_env_prefix(&spec) {
                    Ok(Self::EnvVar(var.to_string()))
                } else {
                    Err(serde::de::Error::custom(format!(
                        "invalid key_source `{spec}`; expected \"dpapi\" or \"env:VAR_NAME\""
                    )))
                }
            }
            KeySourceRepr::Tagged { env_var } => {
                let normalized = parse_env_prefix(&env_var).unwrap_or(env_var.trim());
                Ok(Self::EnvVar(normalized.to_string()))
            }
        }
    }
}

/// Non-sensitive configuration for a single local AI provider profile.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiProfile {
    pub id: String,
    pub kind: AiProviderKind,
    pub display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cli_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    #[serde(default)]
    pub key_source: KeySource,
}

impl AiProfile {
    /// Returns the default Claude Code CLI profile.
    pub fn default_claude_cli() -> Self {
        Self {
            id: PROFILE_CLAUDE_CLI.into(),
            kind: AiProviderKind::ClaudeCodeCli,
            display_name: "Claude Code CLI".into(),
            cli_path: None,
            model: None,
            base_url: None,
            key_source: KeySource::Dpapi,
        }
    }

    /// Returns the default Codex CLI profile.
    pub fn default_codex_cli() -> Self {
        Self {
            id: PROFILE_CODEX_CLI.into(),
            kind: AiProviderKind::CodexCli,
            display_name: "Codex CLI".into(),
            cli_path: None,
            model: None,
            base_url: None,
            key_source: KeySource::Dpapi,
        }
    }

    /// Returns the default Antigravity CLI (`agy`) profile.
    pub fn default_agy_cli() -> Self {
        Self {
            id: PROFILE_AGY_CLI.into(),
            kind: AiProviderKind::AgyCli,
            display_name: "Antigravity CLI".into(),
            cli_path: None,
            model: None,
            base_url: None,
            key_source: KeySource::Dpapi,
        }
    }

    /// Returns the default Direct API profile (OpenAI-compatible template).
    pub fn default_api() -> Self {
        Self {
            id: PROFILE_API_DEFAULT.into(),
            kind: AiProviderKind::OpenAiCompatibleApi,
            display_name: "Custom API".into(),
            cli_path: None,
            model: Some(DEFAULT_OPENAI_MODEL.into()),
            base_url: Some(DEFAULT_OPENAI_BASE_URL.into()),
            key_source: KeySource::Dpapi,
        }
    }

    /// Returns the wire [`ApiProtocol`] when this profile uses a Direct API.
    pub const fn api_protocol(&self) -> Option<ApiProtocol> {
        self.kind.api_protocol()
    }

    /// Returns `true` when this profile runs a local CLI binary.
    pub const fn is_cli(&self) -> bool {
        self.kind.is_cli()
    }

    /// Returns `true` when this profile uses a Direct HTTP/HTTPS API.
    pub const fn is_api(&self) -> bool {
        self.kind.is_api()
    }

    /// Returns the effective base URL (explicit non-empty override or protocol default),
    /// trimmed of trailing slashes.
    pub fn effective_base_url(&self) -> Option<String> {
        let raw = self
            .base_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| self.kind.default_base_url())?;
        Some(raw.trim_end_matches('/').to_string())
    }

    /// Returns the explicit non-empty model override, if configured.
    pub fn explicit_model(&self) -> Option<&str> {
        self.model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }

    /// Returns the effective model for API profiles (explicit override or protocol default)
    /// or only the explicit model for CLI profiles.
    pub fn effective_model(&self) -> Option<String> {
        if let Some(model) = self.explicit_model() {
            return Some(model.to_string());
        }
        self.kind.default_model().map(str::to_string)
    }

    /// Returns the explicit non-empty CLI path override, if configured.
    pub fn explicit_cli_path(&self) -> Option<&str> {
        self.cli_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }
}

fn default_true() -> bool {
    true
}

/// Fine-grained Review Workbench AI enhancement feature switches.
///
/// All four switches default to `true` when AI enhancement is enabled (`PRD.md` §3.8.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewAiFeatures {
    #[serde(default = "default_true")]
    pub canvas_selection: bool,
    #[serde(default = "default_true")]
    pub semantic_heat: bool,
    #[serde(default = "default_true")]
    pub core_sublayers: bool,
    #[serde(default = "default_true")]
    pub blast_ranking: bool,
}

impl Default for ReviewAiFeatures {
    fn default() -> Self {
        Self {
            canvas_selection: true,
            semantic_heat: true,
            core_sublayers: true,
            blast_ranking: true,
        }
    }
}

impl ReviewAiFeatures {
    /// Returns `true` if at least one AI review enhancement switch is turned on.
    pub const fn any_enabled(&self) -> bool {
        self.canvas_selection || self.semantic_heat || self.core_sublayers || self.blast_ranking
    }
}

/// Top-level local AI configuration persisted at `%APPDATA%\Rove\ai-config.json`.
///
/// Plaintext API keys are structurally excluded from this type.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_active_profile")]
    pub active_profile: String,
    #[serde(default = "AiConfig::default_profiles")]
    pub profiles: Vec<AiProfile>,
    #[serde(default)]
    pub features: ReviewAiFeatures,
}

fn default_active_profile() -> String {
    PROFILE_CLAUDE_CLI.to_string()
}

impl Default for AiConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            active_profile: default_active_profile(),
            profiles: Self::default_profiles(),
            features: ReviewAiFeatures::default(),
        }
    }
}

impl AiConfig {
    /// Returns the 4 built-in profiles: `claude-cli`, `codex-cli`, `agy-cli`, and `api-default`.
    pub fn default_profiles() -> Vec<AiProfile> {
        vec![
            AiProfile::default_claude_cli(),
            AiProfile::default_codex_cli(),
            AiProfile::default_agy_cli(),
            AiProfile::default_api(),
        ]
    }

    /// Resolves `%APPDATA%\Rove\ai-config.json` from an injectable environment lookup.
    pub fn config_path_from_env(env: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
        let appdata = env("APPDATA").filter(|v| !v.is_empty())?;
        Some(
            PathBuf::from(appdata)
                .join(CONFIG_DIR_NAME)
                .join(CONFIG_FILE_NAME),
        )
    }

    /// Returns the default configuration path (`%APPDATA%\Rove\ai-config.json`).
    pub fn default_config_path() -> Option<PathBuf> {
        Self::config_path_from_env(|key| std::env::var_os(key))
    }

    /// Loads [`AiConfig`] from `path`. Returns [`AiConfig::default`] when the file does not exist.
    pub fn load_from(path: &Path) -> Result<Self> {
        match fs::read_to_string(path) {
            Ok(text) => {
                let mut config: Self =
                    serde_json::from_str(&text).map_err(|_| Error::InvalidInput)?;
                config.normalize();
                Ok(config)
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(err) => Err(err.into()),
        }
    }

    /// Loads [`AiConfig`] from `path`, falling back to [`AiConfig::default`] on missing or
    /// corrupted files.
    pub fn load_or_default(path: &Path) -> Self {
        Self::load_from(path).unwrap_or_default()
    }

    /// Loads [`AiConfig`] from `%APPDATA%\Rove\ai-config.json`.
    pub fn load_default() -> Result<Self> {
        let path = Self::default_config_path().ok_or(Error::NotFound)?;
        Self::load_from(&path)
    }

    /// Saves [`AiConfig`] as pretty JSON to `path` (creating parent directories as needed).
    ///
    /// Writes to a sibling temporary file first and renames into place to avoid partial files.
    pub fn save_to(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }
        let json = serde_json::to_string_pretty(self).map_err(|_| Error::InvalidInput)?;
        let tmp_name = format!(
            ".{}.{}.tmp",
            path.file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(CONFIG_FILE_NAME),
            std::process::id()
        );
        let tmp_path = path.with_file_name(tmp_name);
        fs::write(&tmp_path, format!("{json}\n"))?;
        if let Err(err) = fs::rename(&tmp_path, path) {
            // Fall back to direct write if target replacement is blocked, then clean temp file.
            let write_res = fs::write(path, format!("{json}\n"));
            let _ = fs::remove_file(&tmp_path);
            write_res.map_err(|_| Error::from(err))?;
        }
        Ok(())
    }

    /// Saves [`AiConfig`] to `%APPDATA%\Rove\ai-config.json`.
    pub fn save_default(&self) -> Result<()> {
        let path = Self::default_config_path().ok_or(Error::NotFound)?;
        self.save_to(&path)
    }

    /// Looks up a profile by ID.
    pub fn profile(&self, id: &str) -> Option<&AiProfile> {
        self.profiles.iter().find(|p| p.id == id)
    }

    /// Looks up a mutable profile by ID.
    pub fn profile_mut(&mut self, id: &str) -> Option<&mut AiProfile> {
        self.profiles.iter_mut().find(|p| p.id == id)
    }

    /// Returns the currently active profile, falling back to the first configured profile.
    pub fn active_profile(&self) -> Option<&AiProfile> {
        self.profile(&self.active_profile)
            .or_else(|| self.profiles.first())
    }

    /// Returns a mutable reference to the currently active profile.
    pub fn active_profile_mut(&mut self) -> Option<&mut AiProfile> {
        let active_id = self.active_profile.clone();
        if self.profiles.iter().any(|p| p.id == active_id) {
            self.profiles.iter_mut().find(|p| p.id == active_id)
        } else {
            self.profiles.first_mut()
        }
    }

    /// Inserts a new profile or replaces an existing profile with the same `id`.
    pub fn upsert_profile(&mut self, profile: AiProfile) {
        if let Some(existing) = self.profile_mut(&profile.id) {
            *existing = profile;
        } else {
            self.profiles.push(profile);
        }
    }

    /// Removes a profile by `id`, updating `active_profile` if the removed profile was active.
    pub fn remove_profile(&mut self, id: &str) -> bool {
        let before = self.profiles.len();
        self.profiles.retain(|p| p.id != id);
        let removed = self.profiles.len() < before;
        if removed && self.active_profile == id {
            self.active_profile = self
                .profiles
                .first()
                .map(|p| p.id.clone())
                .unwrap_or_default();
        }
        removed
    }

    /// Ensures non-empty defaults and a valid `active_profile` after deserialization.
    pub fn normalize(&mut self) {
        if self.profiles.is_empty() {
            self.profiles = Self::default_profiles();
        }
        if self.profile(&self.active_profile).is_none() {
            self.active_profile = self
                .profiles
                .first()
                .map(|p| p.id.clone())
                .unwrap_or_else(default_active_profile);
        }
    }

    /// Registers `rove.ai.*` settings keys into `SettingRegistry` (`TECHNICAL_DESIGN.md` §5.2).
    pub fn register_settings(registry: &mut SettingRegistry) -> Result<()> {
        let defaults = Self::default();
        let default_features = Value::Object(Arc::new(BTreeMap::from([
            (
                "canvasSelection".into(),
                Value::Bool(defaults.features.canvas_selection),
            ),
            (
                "semanticHeat".into(),
                Value::Bool(defaults.features.semantic_heat),
            ),
            (
                "coreSublayers".into(),
                Value::Bool(defaults.features.core_sublayers),
            ),
            (
                "blastRanking".into(),
                Value::Bool(defaults.features.blast_ranking),
            ),
        ])));

        let entries = [
            (
                SETTING_ENABLED,
                Setting {
                    default: Value::Bool(false),
                    rove_default: None,
                    language_overridable: false,
                },
            ),
            (
                SETTING_ACTIVE_PROFILE,
                Setting {
                    default: Value::String(Arc::from(PROFILE_CLAUDE_CLI)),
                    rove_default: None,
                    language_overridable: false,
                },
            ),
            (
                SETTING_PROFILES,
                Setting {
                    default: Value::Array(Arc::from([])),
                    rove_default: None,
                    language_overridable: false,
                },
            ),
            (
                SETTING_REVIEW_FEATURES,
                Setting {
                    default: default_features,
                    rove_default: None,
                    language_overridable: false,
                },
            ),
        ];

        for (key, setting) in entries {
            if registry.get(key).is_none() {
                registry.register(key, setting)?;
            }
        }
        Ok(())
    }

    /// Current value of `rove.ai.enabled` (missing or malformed reads as `false`: offline).
    pub fn enabled_setting(settings: &dyn Settings) -> bool {
        matches!(
            settings.read(SETTING_ENABLED, &Scope::default()),
            Ok(Value::Bool(true))
        )
    }

    /// Applies non-sensitive overrides from `settings.json` on top of `self` (loaded from
    /// `ai-config.json`, which the AI modal writes).
    ///
    /// `rove.ai.enabled` is the single source of truth for the network gate (charter §2.1):
    /// it always wins, so an explicit (or default) `false` keeps AI off whatever
    /// `ai-config.json` says; the modal's switch writes this setting. For the other keys
    /// `Settings::read` cannot tell a user value from the registered default, so only values
    /// that differ from the defaults override the modal's choices.
    pub fn apply_settings(&mut self, settings: &dyn Settings) {
        let scope = Scope::default();
        let defaults = Self::default();
        self.enabled = Self::enabled_setting(settings);
        if let Ok(Value::String(active)) = settings.read(SETTING_ACTIVE_PROFILE, &scope) {
            let trimmed = active.trim();
            if !trimmed.is_empty() && trimmed != defaults.active_profile {
                self.active_profile = trimmed.to_string();
            }
        }
        if let Ok(Value::Object(map)) = settings.read(SETTING_REVIEW_FEATURES, &scope) {
            let flag = |name: &str, default: bool| match map.get(name) {
                Some(Value::Bool(v)) => *v,
                _ => default,
            };
            let from_settings = ReviewAiFeatures {
                canvas_selection: flag("canvasSelection", defaults.features.canvas_selection),
                semantic_heat: flag("semanticHeat", defaults.features.semantic_heat),
                core_sublayers: flag("coreSublayers", defaults.features.core_sublayers),
                blast_ranking: flag("blastRanking", defaults.features.blast_ranking),
            };
            if from_settings != defaults.features {
                self.features = from_settings;
            }
        }
        if let Ok(Value::Array(items)) = settings.read(SETTING_PROFILES, &scope) {
            let mut parsed = Vec::new();
            for item in items.iter() {
                if let Some(profile) = profile_from_setting_value(item) {
                    parsed.push(profile);
                }
            }
            if !parsed.is_empty() {
                for profile in parsed {
                    self.upsert_profile(profile);
                }
            }
        }
        self.normalize();
    }
}

fn profile_from_setting_value(value: &Value) -> Option<AiProfile> {
    let Value::Object(map) = value else {
        return None;
    };
    let str_field = |key: &str| match map.get(key) {
        Some(Value::String(s)) if !s.trim().is_empty() => Some(s.trim().to_string()),
        _ => None,
    };
    let id = str_field("id")?;
    let kind_str = str_field("kind")?;
    let kind: AiProviderKind = serde_json::from_value(serde_json::Value::String(kind_str)).ok()?;
    let display_name = str_field("displayName")
        .or_else(|| str_field("display_name"))
        .unwrap_or_else(|| id.clone());
    let cli_path = str_field("cliPath").or_else(|| str_field("cli_path"));
    let model = str_field("model");
    let base_url = str_field("baseUrl").or_else(|| str_field("base_url"));
    let key_source = str_field("keySource")
        .or_else(|| str_field("key_source"))
        .and_then(|s| KeySource::parse_spec(&s))
        .unwrap_or(KeySource::Dpapi);
    Some(AiProfile {
        id,
        kind,
        display_name,
        cli_path,
        model,
        base_url,
        key_source,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_contains_four_expected_profiles_and_defaults_disabled() {
        let cfg = AiConfig::default();
        assert!(!cfg.enabled);
        assert_eq!(cfg.active_profile, PROFILE_CLAUDE_CLI);
        assert_eq!(cfg.profiles.len(), 4);
        let ids: Vec<&str> = cfg.profiles.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                PROFILE_CLAUDE_CLI,
                PROFILE_CODEX_CLI,
                PROFILE_AGY_CLI,
                PROFILE_API_DEFAULT
            ]
        );
        assert!(cfg.features.canvas_selection);
        assert!(cfg.features.semantic_heat);
        assert!(cfg.features.core_sublayers);
        assert!(cfg.features.blast_ranking);
        assert!(cfg.features.any_enabled());
    }

    #[test]
    fn key_source_parses_env_and_dpapi_and_roundtrips() {
        assert_eq!(
            KeySource::from_user_input("env:OPENAI_API_KEY"),
            KeySource::EnvVar("OPENAI_API_KEY".into())
        );
        assert_eq!(
            KeySource::from_user_input("  ENV: ANTHROPIC_API_KEY  "),
            KeySource::EnvVar("ANTHROPIC_API_KEY".into())
        );
        assert_eq!(
            KeySource::from_user_input("sk-secret-123"),
            KeySource::Dpapi
        );

        let dpapi_json = serde_json::to_string(&KeySource::Dpapi).unwrap();
        assert_eq!(dpapi_json, "\"dpapi\"");
        assert_eq!(
            serde_json::from_str::<KeySource>(&dpapi_json).unwrap(),
            KeySource::Dpapi
        );

        let env_source = KeySource::EnvVar("GEMINI_API_KEY".into());
        let env_json = serde_json::to_string(&env_source).unwrap();
        assert_eq!(env_json, "\"env:GEMINI_API_KEY\"");
        assert_eq!(
            serde_json::from_str::<KeySource>(&env_json).unwrap(),
            env_source
        );
        // Tagged enum form is also accepted on deserialize.
        assert_eq!(
            serde_json::from_str::<KeySource>(r#"{"EnvVar":"GEMINI_API_KEY"}"#).unwrap(),
            env_source
        );
    }

    #[test]
    fn config_json_save_and_load_roundtrip_without_plaintext_secrets() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Rove").join(CONFIG_FILE_NAME);

        // Missing file loads defaults cleanly.
        assert_eq!(AiConfig::load_from(&path).unwrap(), AiConfig::default());

        let mut cfg = AiConfig {
            enabled: true,
            active_profile: PROFILE_API_DEFAULT.into(),
            ..AiConfig::default()
        };
        cfg.features.blast_ranking = false;
        cfg.profile_mut(PROFILE_API_DEFAULT).unwrap().key_source =
            KeySource::EnvVar("ROVE_TEST_API_KEY".into());

        cfg.save_to(&path).unwrap();
        let raw = fs::read_to_string(&path).unwrap();
        assert!(!raw.contains("api_key"));
        assert!(!raw.contains("sk-"));
        assert!(raw.contains("env:ROVE_TEST_API_KEY"));

        let loaded = AiConfig::load_from(&path).unwrap();
        assert_eq!(loaded, cfg);
    }

    #[test]
    fn config_path_follows_appdata_convention() {
        let path = AiConfig::config_path_from_env(|key| {
            (key == "APPDATA").then(|| OsString::from(r"C:\Users\Dev\AppData\Roaming"))
        })
        .unwrap();
        assert_eq!(
            path,
            PathBuf::from(r"C:\Users\Dev\AppData\Roaming")
                .join("Rove")
                .join("ai-config.json")
        );
        assert!(AiConfig::config_path_from_env(|_| None).is_none());
    }

    #[test]
    fn settings_registry_registration_and_apply_work() {
        let mut registry = SettingRegistry::default();
        AiConfig::register_settings(&mut registry).unwrap();
        // Idempotent re-registration does not fail.
        AiConfig::register_settings(&mut registry).unwrap();
        assert!(registry.get(SETTING_ENABLED).is_some());
        assert!(registry.get(SETTING_ACTIVE_PROFILE).is_some());
        assert!(registry.get(SETTING_PROFILES).is_some());
        assert!(registry.get(SETTING_REVIEW_FEATURES).is_some());

        let defaults = rove_config::DefaultSettings(registry);
        let mut cfg = AiConfig::default();
        cfg.apply_settings(&defaults);
        assert!(!cfg.enabled);
        assert_eq!(cfg.active_profile, PROFILE_CLAUDE_CLI);
        assert!(cfg.features.semantic_heat);

        // Default-valued profile/feature settings never override what the AI modal saved to
        // ai-config.json, but `rove.ai.enabled` is authoritative: its `false` turns AI off.
        let mut from_modal = AiConfig {
            enabled: true,
            active_profile: "codex-cli".into(),
            ..AiConfig::default()
        };
        from_modal.features.semantic_heat = false;
        from_modal.apply_settings(&defaults);
        assert!(
            !from_modal.enabled,
            "settings.json false must switch AI off"
        );
        assert_eq!(from_modal.active_profile, "codex-cli");
        assert!(!from_modal.features.semantic_heat);
    }

    #[test]
    fn explicit_settings_json_values_enable_ai_and_override_profile() {
        struct User;
        impl Settings for User {
            fn read(&self, key: &str, _: &Scope) -> Result<Value> {
                match key {
                    SETTING_ENABLED => Ok(Value::Bool(true)),
                    SETTING_ACTIVE_PROFILE => Ok(Value::String("agy-cli".into())),
                    _ => Err(Error::NotFound),
                }
            }
            fn write(
                &self,
                _: std::sync::Arc<str>,
                _: Scope,
                _: Value,
                _: rove_base::Cancellation,
            ) -> rove_base::Task<()> {
                Box::pin(async { Err(Error::Unsupported) })
            }
            fn changes(&self) -> &dyn rove_base::Events<rove_config::SettingsChange> {
                &rove_base::NoEvents
            }
        }
        let mut cfg = AiConfig::default();
        assert!(!cfg.enabled, "AI must be off by default");
        cfg.apply_settings(&User);
        assert!(cfg.enabled);
        assert_eq!(cfg.active_profile, "agy-cli");
    }
}
