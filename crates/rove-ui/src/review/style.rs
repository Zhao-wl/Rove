//! Shared theme-only styling, Codicon, i18n, and native hover tooltip helpers for Review Workbench UI.
//!
//! Strict invariant: ZERO hardcoded raw hex/RGB colors — every visual token resolves through
//! Rove's active `Theme` service so `2026 Dark`, Light, and High Contrast themes work seamlessly.

use crate::shell::icons;
use gpui::{
    div, prelude::*, px, rgba, AnyView, App, Context, Div, Hsla, Pixels, SharedString, Window,
};
use rove_i18n::{Message, Strings};
use rove_theme::{Color, Theme};
use std::sync::Arc;

/// Converts a `rove_theme::Color` into a GPUI `Hsla`.
pub fn hsla(c: Color) -> Hsla {
    rgba(((c.0 as u32) << 24) | ((c.1 as u32) << 16) | ((c.2 as u32) << 8) | c.3 as u32).into()
}

/// Resolves the first available registered color key from `theme`, returning `None` if absent.
pub fn opt_theme_color(theme: &dyn Theme, keys: &[&str]) -> Option<Hsla> {
    for key in keys {
        if let Ok(Some(c)) = theme.color(key) {
            return Some(hsla(c));
        }
    }
    None
}

/// Resolves the first available registered color key from `theme`, falling back to `foreground`
/// and finally transparent (never a hardcoded color literal).
pub fn theme_color(theme: &dyn Theme, keys: &[&str]) -> Hsla {
    opt_theme_color(theme, keys)
        .or_else(|| opt_theme_color(theme, &["foreground"]))
        .unwrap_or_else(Hsla::transparent_black)
}

/// Multiplies a theme color's alpha channel while preserving hue/saturation/lightness.
pub fn with_alpha(mut c: Hsla, factor: f32) -> Hsla {
    c.a = (c.a * factor).clamp(0.0, 1.0);
    c
}

/// Renders a single embedded Codicon glyph at the requested pixel size.
pub fn codicon(name: &str, size: Pixels) -> Div {
    let glyph = icons::codepoint(name)
        .map(|c| c.to_string())
        .unwrap_or_else(|| format!("$({name})"));
    div()
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .font_family(icons::FONT_FAMILY)
        .text_size(size)
        .line_height(size)
        .child(glyph)
}

/// Formats a registered localized string from `Strings` with optional placeholder arguments.
pub fn tr(strings: &dyn Strings, key: &str, args: &[(&str, String)]) -> String {
    let args: Vec<(Arc<str>, Arc<str>)> = args
        .iter()
        .map(|(k, v)| (Arc::from(*k), Arc::from(v.as_str())))
        .collect();
    let msg = Message {
        key: Arc::from(key),
        args: args.into(),
    };
    let text = strings.text(&msg);
    // A key that is unregistered or whose `{placeholder}` the caller did not supply would show
    // the raw key to the user; fail loudly in debug builds and tests.
    debug_assert!(
        text.is_ok(),
        "review string `{key}` failed to format (unregistered key or missing argument)"
    );
    text.unwrap_or_else(|_| key.to_owned())
}

/// Builds a Rove-native hover tooltip (`menu.background` + `1px menu.border` + `menu.foreground`)
/// with WebView2 occlusion marking so tooltips stay sharp over Review Canvas or Markdown previews.
pub fn native_tooltip(
    text: impl Into<SharedString>,
    theme: &dyn Theme,
    zoom: f32,
) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let text = text.into();
    let bg = theme_color(
        theme,
        &[
            "menu.background",
            "editorHoverWidget.background",
            "editorWidget.background",
        ],
    );
    let fg = theme_color(
        theme,
        &[
            "menu.foreground",
            "editorHoverWidget.foreground",
            "editorWidget.foreground",
            "foreground",
        ],
    );
    let border = opt_theme_color(
        theme,
        &[
            "menu.border",
            "editorHoverWidget.border",
            "editorWidget.border",
            "contrastBorder",
        ],
    );
    move |_, cx| {
        cx.new(|_| ReviewNativeTooltip {
            text: text.clone(),
            bg,
            fg,
            border,
            zoom,
        })
        .into()
    }
}

struct ReviewNativeTooltip {
    text: SharedString,
    bg: Hsla,
    fg: Hsla,
    border: Option<Hsla>,
    zoom: f32,
}

impl Render for ReviewNativeTooltip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let z = self.zoom.max(0.5);
        div()
            .id("review-native-tooltip")
            .debug_selector(|| "review-native-tooltip".to_owned())
            .relative()
            .max_w(px(340.0 * z))
            .px(px(8.0 * z))
            .py(px(5.0 * z))
            .rounded(px(3.0 * z))
            .bg(self.bg)
            .text_color(self.fg)
            .text_size(px(12.0 * z))
            .line_height(px(16.0 * z))
            .whitespace_normal()
            .shadow_md()
            .when_some(self.border, |d, b| d.border_1().border_color(b))
            .child(self.text.clone())
            .child(crate::markdown::occlusion_marker())
    }
}
