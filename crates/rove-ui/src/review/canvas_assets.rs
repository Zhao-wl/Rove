//! Embedded zero-network Review Canvas assets and typed Host <-> Canvas protocol.
//!
//! All static assets (`index.html`, `canvas.css`, `canvas.js`) are DEFLATE-compressed at build
//! time in `crates/rove-ui/build.rs` and embedded directly into `rove.exe`. At runtime WebView2
//! serves them strictly from memory under `review-assets://app/` and returns HTTP 403 for any
//! remote URL.

use crate::code_view::colors::{
    REVIEW_BLAST_INNER_NODE, REVIEW_BLAST_OUTER_NODE, REVIEW_HEAT_HIGH_BACKGROUND,
    REVIEW_HEAT_HIGH_GUTTER, REVIEW_HEAT_MID_BACKGROUND, REVIEW_HEAT_MID_GUTTER,
    REVIEW_SEQUENCE_ADDED, REVIEW_SEQUENCE_REMOVED,
};
use rove_review::{
    BlastPayload, CanvasCard, CanvasEdge, CanvasPayload, DetourCardResult, PrecisionTag,
    ReviewSnapshot, SequencePayload,
};
use rove_theme::{Color, Theme, ThemeKind};
use serde::{Deserialize, Serialize};
use std::io::Read;
use std::sync::Arc;

/// Message envelope version enforced on both sides of the WebView2 bridge.
pub const PROTOCOL_VERSION: u32 = 1;

/// Custom WebView2 scheme registered exclusively for embedded Review Canvas assets.
pub const ASSET_SCHEME: &str = "review-assets";
/// Virtual host name under [`ASSET_SCHEME`].
pub const ASSET_HOST: &str = "app";
/// Origin without trailing slash (used for CSP and custom scheme allowlist).
pub const ASSET_ORIGIN_NO_SLASH: &str = "review-assets://app";
/// Origin prefix with trailing slash.
pub const ASSET_ORIGIN: &str = "review-assets://app/";
/// Only permitted top-level document URL for the Review Canvas WebView2 instance.
pub const INDEX_URL: &str = "review-assets://app/index.html";
/// Uncompressed asset budget (< 60 KiB total across `index.html`, `canvas.css`, `canvas.js`).
pub const MAX_UNCOMPRESSED_ASSET_BYTES: usize = 60 * 1024;

const NONCE_PLACEHOLDER: &str = "__ROVE_NONCE__";

macro_rules! review_asset {
    ($path:literal, $mime:literal) => {
        (
            $path,
            $mime,
            include_bytes!(concat!(env!("OUT_DIR"), "/review/", $path, ".deflate")) as &[u8],
        )
    };
}

/// Embedded Review Canvas assets: `(relative_path, mime_type, deflate_bytes)`.
pub const ASSETS: &[(&str, &str, &[u8])] = &[
    review_asset!("index.html", "text/html; charset=utf-8"),
    review_asset!("canvas.css", "text/css; charset=utf-8"),
    review_asset!("canvas.js", "text/javascript; charset=utf-8"),
];

/// Decompresses an embedded Review Canvas asset by relative path.
pub fn asset(path: &str) -> Option<(&'static str, Vec<u8>)> {
    let (_, mime, bytes) = ASSETS.iter().find(|(p, _, _)| *p == path)?;
    let mut out = Vec::with_capacity(bytes.len() * 3);
    flate2::read::DeflateDecoder::new(*bytes)
        .read_to_end(&mut out)
        .ok()?;
    Some((*mime, out))
}

/// Renders the embedded `index.html` with a fresh per-instance CSP script nonce.
pub fn index_html(nonce: &str) -> String {
    let (_, bytes) = asset("index.html").expect("embedded review index.html must decompress");
    let template = String::from_utf8(bytes).expect("embedded review index.html must be UTF-8");
    template.replace(NONCE_PLACEHOLDER, nonce)
}

/// Generates a fresh unpredictable 128-bit hex nonce for the Review Canvas CSP.
pub fn nonce() -> String {
    crate::markdown::page::nonce()
}

/// Validates a WebView2 request URI against the `review-assets://app/` allowlist.
///
/// Returns `Some(relative_path)` only for embedded Review Canvas URIs; returns `None` for every
/// remote URL (`http://`, `https://`, `ws://`, `file://`) or foreign host so the WebView2
/// handler responds with HTTP 403.
pub fn resolve_asset_uri(uri: &str) -> Option<&str> {
    let rest = uri.strip_prefix(ASSET_ORIGIN)?;
    let path = rest.split(['?', '#']).next().unwrap_or_default();
    if path.is_empty() || path.contains("..") || path.contains('\\') {
        return None;
    }
    Some(path)
}

// ------------------------------------------------------------------ Theme Sync

/// Active Review Canvas visual mode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CanvasMode {
    #[default]
    Canvas,
    Blast,
    Sequence,
}

/// Theme polarity tag sent to the Review Canvas frontend.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CanvasThemeKind {
    Dark,
    Light,
    HcDark,
    HcLight,
}

impl From<ThemeKind> for CanvasThemeKind {
    fn from(kind: ThemeKind) -> Self {
        match kind {
            ThemeKind::Dark => Self::Dark,
            ThemeKind::Light => Self::Light,
            ThemeKind::HighContrastDark => Self::HcDark,
            ThemeKind::HighContrastLight => Self::HcLight,
        }
    }
}

/// Full Rove theme token palette pushed to Review Canvas on theme change without recreating WebView2.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CanvasThemePalette {
    pub editor_bg: String,
    pub editor_fg: String,
    pub surface_bg: String,
    pub widget_bg: String,
    pub elevated_bg: String,
    pub border: String,
    pub input_border: String,
    pub fg: String,
    pub fg_strong: String,
    pub fg_muted: String,
    pub fg_dim: String,
    pub accent: String,
    pub accent_soft: String,
    pub list_hover: String,
    pub list_active: String,
    pub green: String,
    pub green_bg: String,
    pub amber: String,
    pub amber_bg: String,
    pub red: String,
    pub red_bg: String,
    pub heat_high_gutter: String,
    pub heat_high_bg: String,
    pub heat_mid_gutter: String,
    pub heat_mid_bg: String,
    pub blast_inner: String,
    pub blast_outer: String,
    pub sequence_added: String,
    pub sequence_removed: String,
    pub syntax_kw: String,
    pub syntax_ty: String,
    pub syntax_fn: String,
    pub syntax_id: String,
    pub syntax_cm: String,
    pub syntax_st: String,
    pub dot: String,
    pub editor_font_family: String,
    pub editor_font_size: String,
    pub ui_font_family: String,
}

fn css_hex(c: Color) -> String {
    if c.3 == 255 {
        format!("#{:02x}{:02x}{:02x}", c.0, c.1, c.2)
    } else {
        format!("#{:02x}{:02x}{:02x}{:02x}", c.0, c.1, c.2, c.3)
    }
}

fn with_alpha(c: Color, alpha: u8) -> Color {
    Color(c.0, c.1, c.2, alpha)
}

fn theme_color_or(theme: &dyn Theme, keys: &[&str], fallback: Color) -> Color {
    for key in keys {
        if let Ok(Some(color)) = theme.color(key) {
            return color;
        }
    }
    fallback
}

fn token_color_or(theme: &dyn Theme, scope: &str, fallback: Color) -> Color {
    let scopes = [Arc::<str>::from(scope)];
    theme.token_style(&scopes).foreground.unwrap_or(fallback)
}

impl CanvasThemePalette {
    /// Resolves the RGBA color for `editor.background` to pass to `CanvasBackend::set_background`
    /// before the Review Canvas page finishes loading (prevents white flashes on dark themes).
    pub fn editor_background_rgba(theme: &dyn Theme, kind: ThemeKind) -> (u8, u8, u8, u8) {
        let color = theme_color_or(
            theme,
            &["editor.background"],
            match kind {
                ThemeKind::Dark => Color(0x12, 0x13, 0x14, 0xFF),
                ThemeKind::Light | ThemeKind::HighContrastLight => Color(0xFF, 0xFF, 0xFF, 0xFF),
                ThemeKind::HighContrastDark => Color(0x00, 0x00, 0x00, 0xFF),
            },
        );
        (color.0, color.1, color.2, color.3)
    }

    /// Builds a complete Review Canvas palette from Rove's active `Theme` service and editor font
    /// settings, supporting Dark (`2026 Dark`), Light, High Contrast Dark, and High Contrast Light.
    pub fn from_theme(
        theme: &dyn Theme,
        kind: ThemeKind,
        editor_font_family: &str,
        editor_font_size: f64,
    ) -> Self {
        let is_light = matches!(kind, ThemeKind::Light | ThemeKind::HighContrastLight);
        let is_hc = matches!(
            kind,
            ThemeKind::HighContrastDark | ThemeKind::HighContrastLight
        );

        let editor_bg_c = theme_color_or(
            theme,
            &["editor.background"],
            match kind {
                ThemeKind::Dark => Color(0x12, 0x13, 0x14, 0xFF),
                ThemeKind::Light | ThemeKind::HighContrastLight => Color(0xFF, 0xFF, 0xFF, 0xFF),
                ThemeKind::HighContrastDark => Color(0x00, 0x00, 0x00, 0xFF),
            },
        );
        let editor_fg_c = theme_color_or(
            theme,
            &["editor.foreground", "foreground"],
            match kind {
                ThemeKind::Dark => Color(0xBB, 0xBE, 0xBF, 0xFF),
                ThemeKind::Light => Color(0x2B, 0x2D, 0x30, 0xFF),
                ThemeKind::HighContrastDark => Color(0xFF, 0xFF, 0xFF, 0xFF),
                ThemeKind::HighContrastLight => Color(0x00, 0x00, 0x00, 0xFF),
            },
        );
        let surface_bg_c = theme_color_or(
            theme,
            &["sideBar.background", "editorGroupHeader.tabsBackground"],
            match kind {
                ThemeKind::Dark => Color(0x19, 0x1A, 0x1B, 0xFF),
                ThemeKind::Light => Color(0xF3, 0xF4, 0xF6, 0xFF),
                ThemeKind::HighContrastDark => Color(0x0C, 0x0C, 0x0C, 0xFF),
                ThemeKind::HighContrastLight => Color(0xF8, 0xF8, 0xF8, 0xFF),
            },
        );
        let widget_bg_c = theme_color_or(
            theme,
            &["menu.background", "editorWidget.background"],
            match kind {
                ThemeKind::Dark => Color(0x20, 0x21, 0x22, 0xFF),
                ThemeKind::Light | ThemeKind::HighContrastLight => Color(0xFF, 0xFF, 0xFF, 0xFF),
                ThemeKind::HighContrastDark => Color(0x0C, 0x0C, 0x0C, 0xFF),
            },
        );
        let elevated_bg_c = theme_color_or(
            theme,
            &[
                "editor.lineHighlightBackground",
                "menubar.selectionBackground",
            ],
            match kind {
                ThemeKind::Dark => Color(0x24, 0x25, 0x26, 0xFF),
                ThemeKind::Light => Color(0xEA, 0xEC, 0xEF, 0xFF),
                ThemeKind::HighContrastDark => Color(0x18, 0x18, 0x18, 0xFF),
                ThemeKind::HighContrastLight => Color(0xEC, 0xEC, 0xEC, 0xFF),
            },
        );
        let border_c = theme_color_or(
            theme,
            &[
                "contrastBorder",
                "menu.border",
                "editorWidget.border",
                "editorGroup.border",
                "sideBar.border",
            ],
            match kind {
                ThemeKind::Dark => Color(0x2A, 0x2B, 0x2C, 0xFF),
                ThemeKind::Light => Color(0xDC, 0xDF, 0xE4, 0xFF),
                ThemeKind::HighContrastDark => Color(0x6F, 0xC3, 0xDF, 0xFF),
                ThemeKind::HighContrastLight => Color(0x0F, 0x4A, 0x85, 0xFF),
            },
        );
        let input_border_c = theme_color_or(
            theme,
            &["input.border", "contrastBorder"],
            match kind {
                ThemeKind::Dark => Color(0x33, 0x35, 0x36, 0xFF),
                ThemeKind::Light => Color(0xCF, 0xD4, 0xDC, 0xFF),
                ThemeKind::HighContrastDark => Color(0x6F, 0xC3, 0xDF, 0xFF),
                ThemeKind::HighContrastLight => Color(0x0F, 0x4A, 0x85, 0xFF),
            },
        );
        let fg_c = theme_color_or(
            theme,
            &["foreground", "sideBar.foreground"],
            if is_light {
                Color(0x3B, 0x3E, 0x42, 0xFF)
            } else {
                Color(0xBF, 0xBF, 0xBF, 0xFF)
            },
        );
        let fg_strong_c = theme_color_or(
            theme,
            &["list.activeSelectionForeground", "tab.activeForeground"],
            if is_light {
                Color(0x1A, 0x1C, 0x1E, 0xFF)
            } else {
                Color(0xED, 0xED, 0xED, 0xFF)
            },
        );
        let fg_muted_c = theme_color_or(
            theme,
            &["descriptionForeground", "tab.inactiveForeground"],
            if is_light {
                Color(0x6C, 0x72, 0x7A, 0xFF)
            } else {
                Color(0x8C, 0x8C, 0x8C, 0xFF)
            },
        );
        let fg_dim_c = theme_color_or(
            theme,
            &["disabledForeground", "editorLineNumber.foreground"],
            if is_light {
                Color(0x9A, 0xA0, 0xA8, 0xFF)
            } else {
                Color(0x55, 0x55, 0x55, 0xFF)
            },
        );
        let accent_c = theme_color_or(
            theme,
            &[
                "tab.activeBorderTop",
                "panelTitle.activeBorder",
                "focusBorder",
            ],
            match kind {
                ThemeKind::Dark => Color(0x39, 0x94, 0xBC, 0xFF),
                ThemeKind::Light => Color(0x29, 0x7A, 0xA0, 0xFF),
                ThemeKind::HighContrastDark => Color(0x6F, 0xC3, 0xDF, 0xFF),
                ThemeKind::HighContrastLight => Color(0x0F, 0x4A, 0x85, 0xFF),
            },
        );
        let list_hover_c = theme_color_or(
            theme,
            &["list.hoverBackground"],
            if is_light {
                Color(0x00, 0x00, 0x00, 0x0D)
            } else {
                Color(0xFF, 0xFF, 0xFF, 0x14)
            },
        );
        let list_active_c = theme_color_or(
            theme,
            &["list.activeSelectionBackground"],
            if is_light {
                Color(0x00, 0x00, 0x00, 0x17)
            } else {
                Color(0xFF, 0xFF, 0xFF, 0x22)
            },
        );

        let green_c = theme_color_or(
            theme,
            &[
                REVIEW_BLAST_INNER_NODE,
                "gitDecoration.addedResourceForeground",
            ],
            if is_light {
                Color(0x22, 0x86, 0x3A, 0xFF)
            } else {
                Color(0x73, 0xC9, 0x91, 0xFF)
            },
        );
        let amber_c = theme_color_or(
            theme,
            &[
                REVIEW_BLAST_OUTER_NODE,
                "gitDecoration.modifiedResourceForeground",
            ],
            if is_light {
                Color(0xB0, 0x78, 0x00, 0xFF)
            } else {
                Color(0xE5, 0xBA, 0x7D, 0xFF)
            },
        );
        let red_c = theme_color_or(
            theme,
            &[
                REVIEW_HEAT_HIGH_GUTTER,
                "gitDecoration.deletedResourceForeground",
                "errorForeground",
            ],
            if is_light {
                Color(0xCB, 0x24, 0x31, 0xFF)
            } else {
                Color(0xF4, 0x87, 0x71, 0xFF)
            },
        );
        let green_bg_c = theme_color_or(
            theme,
            &["diffEditor.insertedLineBackground"],
            with_alpha(green_c, 0x24),
        );
        let amber_bg_c = theme_color_or(
            theme,
            &[REVIEW_HEAT_MID_BACKGROUND],
            with_alpha(amber_c, 0x1C),
        );
        let red_bg_c = theme_color_or(
            theme,
            &[
                REVIEW_HEAT_HIGH_BACKGROUND,
                "diffEditor.removedLineBackground",
            ],
            with_alpha(red_c, 0x24),
        );

        let heat_high_gutter_c = theme_color_or(theme, &[REVIEW_HEAT_HIGH_GUTTER], red_c);
        let heat_high_bg_c = theme_color_or(theme, &[REVIEW_HEAT_HIGH_BACKGROUND], red_bg_c);
        let heat_mid_gutter_c = theme_color_or(theme, &[REVIEW_HEAT_MID_GUTTER], amber_c);
        let heat_mid_bg_c = theme_color_or(theme, &[REVIEW_HEAT_MID_BACKGROUND], amber_bg_c);
        let blast_inner_c = theme_color_or(theme, &[REVIEW_BLAST_INNER_NODE], green_c);
        let blast_outer_c = theme_color_or(theme, &[REVIEW_BLAST_OUTER_NODE], amber_c);
        let seq_added_c = theme_color_or(theme, &[REVIEW_SEQUENCE_ADDED], green_c);
        let seq_removed_c = theme_color_or(theme, &[REVIEW_SEQUENCE_REMOVED], red_c);

        let dot_c = if is_hc {
            with_alpha(fg_c, 0x28)
        } else if is_light {
            Color(0x00, 0x00, 0x00, 0x1A)
        } else {
            Color(0x8C, 0x8C, 0x8C, 0x26)
        };

        let syntax_kw = token_color_or(
            theme,
            "keyword",
            if is_light {
                Color(0x00, 0x5C, 0xC5, 0xFF)
            } else {
                Color(0x56, 0x9C, 0xD6, 0xFF)
            },
        );
        let syntax_ty = token_color_or(
            theme,
            "entity.name.type",
            if is_light {
                Color(0x0B, 0x72, 0x85, 0xFF)
            } else {
                Color(0x4E, 0xC9, 0xB0, 0xFF)
            },
        );
        let syntax_fn = token_color_or(
            theme,
            "entity.name.function",
            if is_light {
                Color(0x6F, 0x42, 0xC1, 0xFF)
            } else {
                Color(0xDC, 0xDC, 0xAA, 0xFF)
            },
        );
        let syntax_id = token_color_or(
            theme,
            "variable",
            if is_light {
                Color(0x24, 0x29, 0x2E, 0xFF)
            } else {
                Color(0x9C, 0xDC, 0xFE, 0xFF)
            },
        );
        let syntax_cm = token_color_or(
            theme,
            "comment",
            if is_light {
                Color(0x6A, 0x73, 0x7D, 0xFF)
            } else {
                Color(0x8B, 0x94, 0x9E, 0xFF)
            },
        );
        let syntax_st = token_color_or(
            theme,
            "string",
            if is_light {
                Color(0x03, 0x2F, 0x62, 0xFF)
            } else {
                Color(0xCE, 0x91, 0x78, 0xFF)
            },
        );

        let font_family = if editor_font_family.trim().is_empty() {
            "\"Cascadia Code\", \"JetBrains Mono\", Consolas, monospace".to_owned()
        } else {
            editor_font_family.to_owned()
        };
        let font_size = format!("{}px", editor_font_size.clamp(9.0, 20.0));

        Self {
            editor_bg: css_hex(editor_bg_c),
            editor_fg: css_hex(editor_fg_c),
            surface_bg: css_hex(surface_bg_c),
            widget_bg: css_hex(widget_bg_c),
            elevated_bg: css_hex(elevated_bg_c),
            border: css_hex(border_c),
            input_border: css_hex(input_border_c),
            fg: css_hex(fg_c),
            fg_strong: css_hex(fg_strong_c),
            fg_muted: css_hex(fg_muted_c),
            fg_dim: css_hex(fg_dim_c),
            accent: css_hex(accent_c),
            accent_soft: css_hex(with_alpha(accent_c, 0x29)),
            list_hover: css_hex(list_hover_c),
            list_active: css_hex(list_active_c),
            green: css_hex(green_c),
            green_bg: css_hex(green_bg_c),
            amber: css_hex(amber_c),
            amber_bg: css_hex(amber_bg_c),
            red: css_hex(red_c),
            red_bg: css_hex(red_bg_c),
            heat_high_gutter: css_hex(heat_high_gutter_c),
            heat_high_bg: css_hex(heat_high_bg_c),
            heat_mid_gutter: css_hex(heat_mid_gutter_c),
            heat_mid_bg: css_hex(heat_mid_bg_c),
            blast_inner: css_hex(blast_inner_c),
            blast_outer: css_hex(blast_outer_c),
            sequence_added: css_hex(seq_added_c),
            sequence_removed: css_hex(seq_removed_c),
            syntax_kw: css_hex(syntax_kw),
            syntax_ty: css_hex(syntax_ty),
            syntax_fn: css_hex(syntax_fn),
            syntax_id: css_hex(syntax_id),
            syntax_cm: css_hex(syntax_cm),
            syntax_st: css_hex(syntax_st),
            dot: css_hex(dot_c),
            editor_font_family: font_family,
            editor_font_size: font_size,
            ui_font_family: "\"Segoe UI\", -apple-system, BlinkMacSystemFont, \"Microsoft YaHei UI\", sans-serif".to_owned(),
        }
    }
}

// ------------------------------------------------------------------ Typed Message Protocol

/// Combined JSON payload sent to Review Canvas via `setSnapshot`.
/// Each mode payload is optional so callers can push a full snapshot or update one mode.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CanvasSnapshotPayload {
    pub generation: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canvas: Option<CanvasPayload>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blast: Option<BlastPayload>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sequence: Option<SequencePayload>,
}

impl CanvasSnapshotPayload {
    /// Builds a full 3-mode canvas payload directly from a `rove_review::ReviewSnapshot`.
    pub fn from_snapshot(
        snapshot: &ReviewSnapshot,
        focus_node_id: Option<&str>,
        focus_hops: Option<usize>,
        selected_blast_symbol_id: Option<&str>,
    ) -> Self {
        Self {
            generation: snapshot.generation,
            canvas: Some(snapshot.canvas_payload(focus_node_id, focus_hops)),
            blast: Some(snapshot.blast_payload(selected_blast_symbol_id)),
            sequence: Some(snapshot.sequence_payload()),
        }
    }
}

/// Messages sent from the Rust GPUI host into the Review Canvas WebView2 (`PostWebMessageAsJson`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum HostToCanvasMessage {
    #[serde(rename_all = "camelCase")]
    SetTheme {
        kind: CanvasThemeKind,
        palette: Box<CanvasThemePalette>,
    },
    #[serde(rename_all = "camelCase")]
    SetMode { mode: CanvasMode },
    #[serde(rename_all = "camelCase")]
    SetSnapshot {
        #[serde(flatten)]
        payload: Box<CanvasSnapshotPayload>,
    },
    #[serde(rename_all = "camelCase")]
    SyncFocus { path: String, line: u32 },
    #[serde(rename_all = "camelCase")]
    AppendDetourCard {
        card: Box<CanvasCard>,
        edge: Option<CanvasEdge>,
        precision: PrecisionTag,
    },
}

impl HostToCanvasMessage {
    pub fn set_theme(kind: CanvasThemeKind, palette: CanvasThemePalette) -> Self {
        Self::SetTheme {
            kind,
            palette: Box::new(palette),
        }
    }

    pub fn set_snapshot(payload: CanvasSnapshotPayload) -> Self {
        Self::SetSnapshot {
            payload: Box::new(payload),
        }
    }

    pub fn from_detour(detour: DetourCardResult) -> Self {
        Self::AppendDetourCard {
            card: Box::new(detour.card),
            edge: detour.edge,
            precision: detour.precision,
        }
    }

    /// Serializes this message as a versioned protocol JSON object (`{ "version": 1, "type": ... }`).
    pub fn to_json(&self) -> serde_json::Value {
        let mut val = serde_json::to_value(self).expect("HostToCanvasMessage is JSON-serializable");
        if let Some(obj) = val.as_object_mut() {
            obj.insert("version".into(), serde_json::Value::from(PROTOCOL_VERSION));
        }
        val
    }

    /// Parses a versioned protocol JSON object back into a [`HostToCanvasMessage`].
    pub fn from_json(value: &serde_json::Value) -> Option<Self> {
        if value.get("version").and_then(|v| v.as_u64()) != Some(u64::from(PROTOCOL_VERSION)) {
            return None;
        }
        serde_json::from_value(value.clone()).ok()
    }
}

/// Messages emitted from the Review Canvas WebView2 back to the Rust GPUI host (`postMessage`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum CanvasToHostMessage {
    Ready,
    #[serde(rename_all = "camelCase")]
    OpenCode {
        path: String,
        line: u32,
        #[serde(default)]
        col: u32,
        #[serde(default)]
        push_detour: bool,
    },
    #[serde(rename_all = "camelCase")]
    PullDetourCard {
        path: String,
        line: u32,
        symbol: String,
        #[serde(default)]
        from_card_id: Option<String>,
        #[serde(default)]
        col: u32,
    },
    #[serde(rename_all = "camelCase")]
    ToggleFocusMode {
        focused: bool,
        #[serde(default)]
        card_id: Option<String>,
    },
    ImportTrace,
    #[serde(rename_all = "camelCase")]
    SelectBlastSymbol {
        symbol_id: String,
    },
    #[serde(rename_all = "camelCase")]
    ExpandCluster {
        cluster_id: String,
    },
    PointerDown,
    #[serde(rename_all = "camelCase")]
    FocusExit {
        #[serde(default)]
        shift: bool,
    },
}

impl CanvasToHostMessage {
    /// Serializes this message as a versioned protocol JSON object (`{ "version": 1, "type": ... }`).
    pub fn to_json(&self) -> serde_json::Value {
        let mut val = serde_json::to_value(self).expect("CanvasToHostMessage is JSON-serializable");
        if let Some(obj) = val.as_object_mut() {
            obj.insert("version".into(), serde_json::Value::from(PROTOCOL_VERSION));
        }
        val
    }

    /// Parses a versioned protocol JSON object received from WebView2.
    pub fn from_json(value: &serde_json::Value) -> Option<Self> {
        if value.get("version").and_then(|v| v.as_u64()) != Some(u64::from(PROTOCOL_VERSION)) {
            return None;
        }
        serde_json::from_value(value.clone()).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rove_review::{
        ActorId, BlastGraph, BlastNode, BlastRelation, BlastRing, BlastSymbolSummary,
        CanvasCodeLine, CanvasEdgeKind, CardLineKind, EntityKind, HeatLevel, LayerId, LineSpan,
        SequenceActor, SequenceDelta, SequenceDiff, SequenceEdge, SequenceSource, SourceAnchor,
    };
    use rove_theme::DefaultTheme;

    #[test]
    fn embedded_assets_decompress_losslessly_and_fit_within_60kb_budget() {
        let mut total_uncompressed = 0usize;
        for (path, mime, _) in ASSETS {
            let (resolved_mime, bytes) = asset(path).expect("asset should decompress");
            assert_eq!(resolved_mime, *mime);
            let disk = std::fs::read(format!(
                "{}/assets/review/{path}",
                env!("CARGO_MANIFEST_DIR")
            ))
            .expect("source asset should exist on disk");
            assert_eq!(bytes, disk, "decompressed bytes mismatch for {path}");
            total_uncompressed += bytes.len();
        }
        assert!(
            total_uncompressed < MAX_UNCOMPRESSED_ASSET_BYTES,
            "Review Canvas uncompressed assets ({total_uncompressed} bytes) exceeded 60 KB budget"
        );
        assert!(asset("nonexistent.js").is_none());
    }

    #[test]
    fn embedded_assets_have_zero_external_urls_and_strict_csp() {
        let page = index_html("deadbeef01234567");
        assert!(page.contains("default-src 'none'"));
        assert!(page.contains("script-src 'nonce-deadbeef01234567'"));
        assert!(page.contains("connect-src 'none'"));
        assert!(page.contains("frame-src 'none'"));
        assert!(page.contains("href=\"review-assets://app/canvas.css\""));
        assert!(page.contains("src=\"review-assets://app/canvas.js\""));
        assert!(!page.contains(NONCE_PLACEHOLDER));

        for (path, _, _) in ASSETS {
            let (_, bytes) = asset(path).unwrap();
            let text = String::from_utf8(bytes).unwrap();
            for url in text.split("src=\"").skip(1) {
                let target = url.split('"').next().unwrap();
                let rel = resolve_asset_uri(target).expect("script/media src must be bundled");
                assert!(asset(rel).is_some(), "missing bundled asset {rel}");
            }
            for url in text.split("href=\"").skip(1) {
                let target = url.split('"').next().unwrap();
                let rel = resolve_asset_uri(target).expect("stylesheet href must be bundled");
                assert!(asset(rel).is_some(), "missing bundled asset {rel}");
            }
            // Only XML SVG namespace URI is permitted; zero external CDN/network hosts.
            let stripped = text.replace("http://www.w3.org/2000/svg", "");
            assert!(
                !stripped.contains("http://") && !stripped.contains("https://"),
                "{path} must not contain external HTTP/HTTPS URLs"
            );
        }
        assert_ne!(nonce(), nonce());
    }

    #[test]
    fn resolve_asset_uri_allows_only_embedded_review_origin() {
        assert_eq!(
            resolve_asset_uri("review-assets://app/index.html"),
            Some("index.html")
        );
        assert_eq!(
            resolve_asset_uri("review-assets://app/canvas.css?v=1#top"),
            Some("canvas.css")
        );
        assert_eq!(
            resolve_asset_uri("review-assets://app/canvas.js"),
            Some("canvas.js")
        );
        // Reject remote origins, file paths, traversal, and foreign hosts.
        assert_eq!(resolve_asset_uri("https://cdn.example.com/lib.js"), None);
        assert_eq!(resolve_asset_uri("http://localhost:8080/x.js"), None);
        assert_eq!(resolve_asset_uri("file:///C:/Windows/win.ini"), None);
        assert_eq!(resolve_asset_uri("review-assets://evil/index.html"), None);
        assert_eq!(resolve_asset_uri("review-assets://app/../secret"), None);
        assert_eq!(resolve_asset_uri("review-assets://app/"), None);
    }

    #[test]
    fn theme_palette_resolves_registered_colors_for_dark_light_and_hc() {
        let dark_theme = DefaultTheme {
            colors: crate::code_view::colors::theme_registry(),
            kind: ThemeKind::Dark,
        };
        let dark =
            CanvasThemePalette::from_theme(&dark_theme, ThemeKind::Dark, "Cascadia Code", 12.0);
        assert_eq!(dark.heat_high_gutter, "#f48771");
        assert_eq!(dark.blast_inner, "#73c991");
        assert_eq!(dark.blast_outer, "#e5ba7d");
        assert_eq!(dark.editor_font_size, "12px");

        let light_theme = DefaultTheme {
            colors: crate::code_view::colors::theme_registry(),
            kind: ThemeKind::Light,
        };
        let light = CanvasThemePalette::from_theme(&light_theme, ThemeKind::Light, "", 11.0);
        assert_ne!(dark.editor_bg, light.editor_bg);
        assert_eq!(light.blast_inner, "#2e8b57");

        let hc_theme = DefaultTheme {
            colors: crate::code_view::colors::theme_registry(),
            kind: ThemeKind::HighContrastDark,
        };
        let hc = CanvasThemePalette::from_theme(
            &hc_theme,
            ThemeKind::HighContrastDark,
            "Consolas",
            13.0,
        );
        assert_eq!(hc.editor_bg, "#000000");
        assert_eq!(hc.sequence_added, "#89d185");
    }

    #[test]
    fn host_to_canvas_protocol_round_trips_all_variants() {
        let colors = crate::code_view::colors::theme_registry();
        let theme = DefaultTheme {
            colors,
            kind: ThemeKind::Dark,
        };
        let palette = CanvasThemePalette::from_theme(&theme, ThemeKind::Dark, "Consolas", 11.0);

        let card = CanvasCard {
            id: "ent::1".into(),
            title: "UIResearchTree.OnShow".into(),
            subtitle: "Scripts/UIResearchTree.cs".into(),
            kind: EntityKind::Method,
            signature: "public override void OnShow()".into(),
            anchor: SourceAnchor::new("Scripts/UIResearchTree.cs", 119, 4),
            lines: LineSpan::new(115, 130),
            heat_score: 92,
            heat_level: HeatLevel::High,
            is_detour: false,
            layer: LayerId::CoreLogic,
            module_group: "Research".into(),
            excerpt: vec![CanvasCodeLine {
                line: 119,
                kind: CardLineKind::Added,
                text: "if (IsCityBlessing) return;".into(),
            }],
            x: 40.0,
            y: 60.0,
            width: 320.0,
            height: 112.0,
        };
        let edge = CanvasEdge {
            id: "e::1".into(),
            from: "ent::1".into(),
            to: "detour::Utils.cs::42".into(),
            kind: CanvasEdgeKind::Calls,
            label: "calls".into(),
        };

        let snapshot = CanvasSnapshotPayload {
            generation: 7,
            canvas: Some(CanvasPayload {
                generation: 7,
                mode: "canvas".into(),
                cards: vec![card.clone()],
                edges: vec![edge.clone()],
                clusters: Vec::new(),
                focus_node_id: None,
                focus_hops: None,
                total_changed_entities: 14,
                expanded_cap: 12,
            }),
            blast: Some(BlastPayload {
                generation: 7,
                mode: "blast".into(),
                selected_symbol_id: Some("sym::enum".into()),
                available_symbols: vec![BlastSymbolSummary {
                    symbol_id: "sym::enum".into(),
                    symbol_name: "ResearchType".into(),
                    path: "Scripts/ResearchType.cs".into(),
                    inner_count: 1,
                    outer_count: 2,
                    untouched_test_count: 1,
                    max_outer_risk: 85,
                    precision: PrecisionTag::Exact,
                }],
                graph: Some(BlastGraph {
                    symbol_id: "sym::enum".into(),
                    symbol_name: "ResearchType".into(),
                    symbol_kind: EntityKind::Enum,
                    center_anchor: SourceAnchor::new("Scripts/ResearchType.cs", 4, 12),
                    derived_type_count: 0,
                    inner_nodes: Vec::new(),
                    outer_nodes: vec![BlastNode {
                        id: "n::1".into(),
                        path: "Scripts/CombatPowerMgr.cs".into(),
                        display_name: "CombatPowerMgr.cs".into(),
                        ring: BlastRing::Outer,
                        relation: BlastRelation::References,
                        anchor: SourceAnchor::new("Scripts/CombatPowerMgr.cs", 183, 8),
                        is_test_file: false,
                        risk_score: 85,
                        risk_tags: Vec::new(),
                        snippet: "switch (researchType)".into(),
                        tooltip: "Risk 85 · switch missing CityBlessing".into(),
                    }],
                    total_outer_count: 2,
                    overflow_outer_count: 0,
                    untouched_test_paths: vec!["Tests/ResearchTests.cs".into()],
                    precision: PrecisionTag::Exact,
                    approximation_reason: None,
                }),
            }),
            sequence: Some(SequencePayload {
                generation: 7,
                mode: "sequence".into(),
                diff: SequenceDiff {
                    source: SequenceSource::StaticInferred {
                        precision: PrecisionTag::Exact,
                    },
                    entry_label: "UIResearchTree.OnShow".into(),
                    actors: vec![SequenceActor {
                        id: ActorId("UIResearchTree".into()),
                        name: "UIResearchTree".into(),
                        path: Some("Scripts/UIResearchTree.cs".into()),
                    }],
                    edges: vec![SequenceEdge {
                        seq: 1,
                        from: ActorId("UIResearchTree".into()),
                        to: ActorId("UIResearchTree".into()),
                        label: "RegisterBaseEvents()".into(),
                        kind: SequenceDelta::RemovedOrShortCircuited,
                        location: Some(SourceAnchor::new("Scripts/UIResearchTree.cs", 120, 8)),
                        detail_tooltip: "- Removed / short-circuited call".into(),
                    }],
                    added_count: 0,
                    removed_count: 1,
                    unchanged_count: 0,
                },
            }),
        };

        let messages = [
            HostToCanvasMessage::set_theme(CanvasThemeKind::Dark, palette),
            HostToCanvasMessage::SetMode {
                mode: CanvasMode::Blast,
            },
            HostToCanvasMessage::set_snapshot(snapshot),
            HostToCanvasMessage::SyncFocus {
                path: "Scripts/UIResearchTree.cs".into(),
                line: 119,
            },
            HostToCanvasMessage::from_detour(DetourCardResult {
                card,
                edge: Some(edge),
                precision: PrecisionTag::Exact,
            }),
        ];

        for msg in messages {
            let json = msg.to_json();
            assert_eq!(json["version"], PROTOCOL_VERSION);
            let decoded = HostToCanvasMessage::from_json(&json).expect("must round-trip");
            assert_eq!(decoded, msg);
        }

        // Verify exact expected wire keys for JS bridge compatibility.
        let mode_json = HostToCanvasMessage::SetMode {
            mode: CanvasMode::Sequence,
        }
        .to_json();
        assert_eq!(mode_json["type"], "setMode");
        assert_eq!(mode_json["mode"], "sequence");

        let focus_json = HostToCanvasMessage::SyncFocus {
            path: "a.cs".into(),
            line: 12,
        }
        .to_json();
        assert_eq!(focus_json["type"], "syncFocus");
        assert_eq!(focus_json["path"], "a.cs");
        assert_eq!(focus_json["line"], 12);
    }

    #[test]
    fn canvas_to_host_protocol_round_trips_and_rejects_wrong_version() {
        let cases = [
            (
                serde_json::json!({"version": 1, "type": "ready"}),
                CanvasToHostMessage::Ready,
            ),
            (
                serde_json::json!({
                    "version": 1,
                    "type": "openCode",
                    "path": "Scripts/Utils.cs",
                    "line": 42,
                    "col": 8,
                    "pushDetour": true
                }),
                CanvasToHostMessage::OpenCode {
                    path: "Scripts/Utils.cs".into(),
                    line: 42,
                    col: 8,
                    push_detour: true,
                },
            ),
            (
                serde_json::json!({
                    "version": 1,
                    "type": "pullDetourCard",
                    "path": "Scripts/Tree.cs",
                    "line": 18,
                    "symbol": "ResearchType"
                }),
                CanvasToHostMessage::PullDetourCard {
                    path: "Scripts/Tree.cs".into(),
                    line: 18,
                    symbol: "ResearchType".into(),
                    from_card_id: None,
                    col: 0,
                },
            ),
            (
                serde_json::json!({
                    "version": 1,
                    "type": "toggleFocusMode",
                    "focused": true
                }),
                CanvasToHostMessage::ToggleFocusMode {
                    focused: true,
                    card_id: None,
                },
            ),
            (
                serde_json::json!({"version": 1, "type": "importTrace"}),
                CanvasToHostMessage::ImportTrace,
            ),
            (
                serde_json::json!({
                    "version": 1,
                    "type": "selectBlastSymbol",
                    "symbolId": "sym::1"
                }),
                CanvasToHostMessage::SelectBlastSymbol {
                    symbol_id: "sym::1".into(),
                },
            ),
            (
                serde_json::json!({
                    "version": 1,
                    "type": "expandCluster",
                    "clusterId": "cluster::Research"
                }),
                CanvasToHostMessage::ExpandCluster {
                    cluster_id: "cluster::Research".into(),
                },
            ),
        ];

        for (raw, expected) in cases {
            let parsed = CanvasToHostMessage::from_json(&raw).expect("valid message must parse");
            assert_eq!(parsed, expected);
            let reencoded = parsed.to_json();
            assert_eq!(CanvasToHostMessage::from_json(&reencoded), Some(expected));
        }

        // Wrong or missing protocol version must be rejected.
        assert!(CanvasToHostMessage::from_json(
            &serde_json::json!({"version": 2, "type": "ready"})
        )
        .is_none());
        assert!(CanvasToHostMessage::from_json(&serde_json::json!({"type": "ready"})).is_none());
    }
}
