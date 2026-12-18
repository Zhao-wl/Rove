//! Shared hardened Windows WebView2 host primitives reused by Markdown preview (#29)
//! and Review Canvas (F1 / F5 / F6).
//!
//! Guarantees enforced for every host built on this layer:
//! - Chromium background networking, component updates, SmartScreen, telemetry, and autofill
//!   are disabled via [`BROWSER_ARGUMENTS`] and [`apply_hardened_settings`].
//! - Shared [`environment_options`] registers Rove's `review-assets` custom scheme so Markdown
//!   preview and Review Canvas share one WebView2 environment cleanly without option-mismatch
//!   conflicts (`ERROR_INVALID_STATE`), while each host's own `WebResourceRequested` strictly
//!   enforces its own allowlist and returns 403 for all remote URLs.
//! - [`PreviewWindow`] owns the native Win32 child HWND and applies GDI `SetWindowRgn` hole
//!   cutting so GPUI menus, tooltips, and popovers are never occluded by WebView2 without
//!   mutating WebView2 viewport dimensions or mouse coordinates.
//! - Explicit STA initialization check (`CoInitializeEx`), `RasterizationScale` DPI sync,
//!   and host keyboard focus restoration (`release_host_focus`).

use gpui::{Bounds, Keystroke, Modifiers, Pixels};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::path::PathBuf;
use webview2_com::{Microsoft::Web::WebView2::Win32::*, *};
use windows::{
    core::{Interface, HSTRING, PCWSTR, PWSTR},
    Win32::{
        Foundation::{HWND, RECT, RPC_E_CHANGED_MODE},
        Graphics::Gdi::{
            CombineRgn, CreateRectRgn, DeleteObject, SetWindowRgn, HGDIOBJ, HRGN, RGN_DIFF,
            RGN_ERROR,
        },
        System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED},
        UI::{
            Input::KeyboardAndMouse::{
                GetFocus, GetKeyState, SetFocus, VK_CONTROL, VK_MENU, VK_SHIFT,
            },
            Shell::SHCreateMemStream,
            WindowsAndMessaging::{
                CreateWindowExW, DestroyWindow, IsChild, SetWindowPos, ShowWindow, SWP_NOACTIVATE,
                SWP_NOZORDER, SW_HIDE, SW_SHOWNA, WINDOW_EX_STYLE, WS_CHILD, WS_CLIPCHILDREN,
                WS_CLIPSIBLINGS,
            },
        },
    },
};

/// Disables Chromium / WebView2 built-in background networking: component/experiment updates,
/// crash reporting, domain reliability, sync, Safe Browsing / SmartScreen, prefetch, translate,
/// and autofill server communication. Page resources are additionally intercepted by each host's
/// `WebResourceRequested` handler.
pub(crate) const BROWSER_ARGUMENTS: &str =
    "--disable-background-networking --disable-component-update \
--disable-domain-reliability --disable-client-side-phishing-detection --disable-sync \
--disable-default-apps --disable-breakpad --no-pings --no-first-run --metrics-recording-only \
--disable-features=msSmartScreenProtection,msEdgeEnhancedSecurityMode,Translate,OptimizationHints,\
MediaRouter,NetworkTimeServiceQuerying,AutofillServerCommunication,InterestFeedContentSuggestions,\
CalculateNativeWinOcclusion,msEdgeTranslate,msAutofillEdgeServiceCommunication";

pub(crate) fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

pub(crate) fn browser_folder() -> Option<PathBuf> {
    std::env::var_os("ROVE_WEBVIEW_BROWSER_FOLDER").map(PathBuf::from)
}

pub(crate) fn user_data_folder() -> PathBuf {
    std::env::var_os("ROVE_WEBVIEW_USER_DATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("Rove")))
        .unwrap_or_else(std::env::temp_dir)
        .join("WebView2")
}

/// Checks whether a usable WebView2 runtime is installed (reads registry / fixed folder without
/// spawning a browser process). Setting `ROVE_WEBVIEW_BROWSER_FOLDER` to a non-existent folder
/// simulates a missing runtime.
pub(crate) fn runtime_version() -> std::result::Result<String, String> {
    let folder = browser_folder();
    let folder = folder.as_ref().map(|f| HSTRING::from(f.as_os_str()));
    let mut version = PWSTR::null();
    let result = unsafe {
        GetAvailableCoreWebView2BrowserVersionString(
            folder
                .as_ref()
                .map_or(PCWSTR::null(), |f| PCWSTR(f.as_ptr())),
            &mut version,
        )
    };
    let version = CoTaskMemPWSTR::from(version).to_string();
    match result {
        Ok(()) if !version.is_empty() => Ok(version),
        Ok(()) => Err("WebView2 runtime not found".into()),
        Err(e) => Err(e.to_string()),
    }
}

pub(crate) fn hwnd_of(window: &gpui::Window) -> Option<HWND> {
    match HasWindowHandle::window_handle(window).ok()?.as_raw() {
        RawWindowHandle::Win32(raw) => Some(HWND(raw.hwnd.get() as *mut _)),
        _ => None,
    }
}

/// Explicitly initializes COM STA without assuming GPUI always initialized it beforehand.
pub(crate) fn ensure_sta() -> std::result::Result<(), &'static str> {
    let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    if com == RPC_E_CHANGED_MODE {
        Err("UI thread is not a single-threaded apartment")
    } else {
        Ok(())
    }
}

/// Builds consistent `ICoreWebView2EnvironmentOptions` shared across Rove's WebView2 hosts so
/// they safely share the same `user_data_folder()` without triggering `ERROR_INVALID_STATE`.
pub(crate) fn environment_options() -> ICoreWebView2EnvironmentOptions {
    let options = CoreWebView2EnvironmentOptions::default();
    let review_scheme = CoreWebView2CustomSchemeRegistration::new(
        crate::review::canvas_assets::ASSET_SCHEME.to_owned(),
    );
    unsafe {
        review_scheme.set_treat_as_secure(true);
        review_scheme.set_has_authority_component(true);
        review_scheme.set_allowed_origins(vec![
            crate::review::canvas_assets::ASSET_ORIGIN_NO_SLASH.to_owned(),
        ]);
        options.set_additional_browser_arguments(BROWSER_ARGUMENTS.into());
        options.set_language("zh-CN".into());
        options.set_scheme_registrations(vec![Some(review_scheme.into())]);
    }
    options.into()
}

pub(crate) fn uri_of(get: impl FnOnce(&mut PWSTR) -> windows::core::Result<()>) -> String {
    let mut raw = PWSTR::null();
    if get(&mut raw).is_err() {
        return String::new();
    }
    CoTaskMemPWSTR::from(raw).to_string()
}

pub(crate) fn scale_bounds_to_rect(bounds: Bounds<Pixels>, scale: f32) -> RECT {
    RECT {
        left: (f32::from(bounds.left()) * scale).round() as i32,
        top: (f32::from(bounds.top()) * scale).round() as i32,
        right: (f32::from(bounds.right()) * scale).round() as i32,
        bottom: (f32::from(bounds.bottom()) * scale).round() as i32,
    }
}

pub(crate) fn show_preview_window(hwnd: HWND, visible: bool) {
    unsafe {
        let _ = ShowWindow(hwnd, if visible { SW_SHOWNA } else { SW_HIDE });
    }
}

pub(crate) fn release_host_focus(host: Option<HWND>, preview: Option<&PreviewWindow>) {
    if let (Some(host), Some(preview)) = (host, preview) {
        unsafe {
            let focused = GetFocus();
            if focused == preview.hwnd() || IsChild(preview.hwnd(), focused).as_bool() {
                let _ = SetFocus(Some(host));
            }
        }
    }
}

pub(crate) fn browser_process_ids(webview: Option<&ICoreWebView2>) -> Vec<u32> {
    let mut ids = Vec::new();
    if let Some(webview) = webview {
        let mut pid = 0u32;
        if unsafe { webview.BrowserProcessId(&mut pid) }.is_ok() && pid != 0 {
            ids.push(pid);
        }
    }
    ids
}

pub(crate) unsafe fn current_modifiers() -> Modifiers {
    Modifiers {
        control: GetKeyState(VK_CONTROL.0 as i32) < 0,
        alt: GetKeyState(VK_MENU.0 as i32) < 0,
        shift: GetKeyState(VK_SHIFT.0 as i32) < 0,
        ..Default::default()
    }
}

pub(crate) unsafe fn respond(
    env: &ICoreWebView2Environment,
    args: &ICoreWebView2WebResourceRequestedEventArgs,
    status: i32,
    mime: &str,
    body: &[u8],
) -> windows::core::Result<()> {
    let stream = SHCreateMemStream(Some(body));
    let headers = HSTRING::from(format!(
        "Content-Type: {mime}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff"
    ));
    let reason = HSTRING::from(match status {
        200 => "OK",
        404 => "Not Found",
        _ => "Blocked by Rove",
    });
    let response = env.CreateWebResourceResponse(stream.as_ref(), status, &reason, &headers)?;
    args.SetResponse(&response)
}

/// Applies Rove's hardened WebView2 settings: disables default dialogs, context menus,
/// autofill, pinch zoom, swipe navigation, SmartScreen reputation checking, and DevTools
/// (unless `ROVE_WEBVIEW_DEVTOOLS` is set).
pub(crate) unsafe fn apply_hardened_settings(web: &ICoreWebView2) -> windows::core::Result<()> {
    let settings = web.Settings()?;
    settings.SetIsScriptEnabled(true)?;
    settings.SetIsWebMessageEnabled(true)?;
    settings.SetAreDefaultScriptDialogsEnabled(false)?;
    settings.SetAreDevToolsEnabled(std::env::var_os("ROVE_WEBVIEW_DEVTOOLS").is_some())?;
    settings.SetAreDefaultContextMenusEnabled(false)?;
    settings.SetIsStatusBarEnabled(false)?;
    settings.SetIsZoomControlEnabled(false)?;
    settings.SetIsBuiltInErrorPageEnabled(false)?;
    if let Ok(s3) = settings.cast::<ICoreWebView2Settings3>() {
        s3.SetAreBrowserAcceleratorKeysEnabled(false)?;
    }
    if let Ok(s4) = settings.cast::<ICoreWebView2Settings4>() {
        let _ = s4.SetIsPasswordAutosaveEnabled(false);
        let _ = s4.SetIsGeneralAutofillEnabled(false);
    }
    if let Ok(s5) = settings.cast::<ICoreWebView2Settings5>() {
        let _ = s5.SetIsPinchZoomEnabled(false);
    }
    if let Ok(s6) = settings.cast::<ICoreWebView2Settings6>() {
        let _ = s6.SetIsSwipeNavigationEnabled(false);
    }
    // SmartScreen reputation checking triggers outbound network requests.
    if let Ok(s8) = settings.cast::<ICoreWebView2Settings8>() {
        let _ = s8.SetIsReputationCheckingRequired(false);
    }
    Ok(())
}

/// Cancels child frame navigation, denies all permission requests, cancels downloads,
/// external URI scheme launches, and HTTP basic auth prompts.
pub(crate) unsafe fn attach_common_security_guards(
    web: &ICoreWebView2,
) -> windows::core::Result<()> {
    let mut token = 0i64;
    web.add_FrameNavigationStarting(
        &NavigationStartingEventHandler::create(Box::new(|_, args| {
            if let Some(args) = args {
                args.SetCancel(true)?;
            }
            Ok(())
        })),
        &mut token,
    )?;
    web.add_PermissionRequested(
        &PermissionRequestedEventHandler::create(Box::new(|_, args| {
            if let Some(args) = args {
                args.SetState(COREWEBVIEW2_PERMISSION_STATE_DENY)?;
            }
            Ok(())
        })),
        &mut token,
    )?;
    if let Ok(w4) = web.cast::<ICoreWebView2_4>() {
        w4.add_DownloadStarting(
            &DownloadStartingEventHandler::create(Box::new(|_, args| {
                if let Some(args) = args {
                    args.SetCancel(true)?;
                    args.SetHandled(true)?;
                }
                Ok(())
            })),
            &mut token,
        )?;
    }
    if let Ok(w18) = web.cast::<ICoreWebView2_18>() {
        w18.add_LaunchingExternalUriScheme(
            &LaunchingExternalUriSchemeEventHandler::create(Box::new(|_, args| {
                if let Some(args) = args {
                    args.SetCancel(true)?;
                }
                Ok(())
            })),
            &mut token,
        )?;
    }
    if let Ok(w10) = web.cast::<ICoreWebView2_10>() {
        w10.add_BasicAuthenticationRequested(
            &BasicAuthenticationRequestedEventHandler::create(Box::new(|_, args| {
                if let Some(args) = args {
                    args.SetCancel(true)?;
                }
                Ok(())
            })),
            &mut token,
        )?;
    }
    Ok(())
}

/// Native Win32 child HWND owned by Rove to host a WebView2 controller.
/// Uses GDI `SetWindowRgn` hole-cutting so GPUI popovers/menus remain visible above the WebView2
/// without changing the WebView2 viewport bounds or mouse coordinate mapping.
pub(crate) struct PreviewWindow {
    hwnd: HWND,
    bounds: RECT,
    holes: Vec<RECT>,
    clip_size: (i32, i32),
}

impl PreviewWindow {
    pub(crate) fn new(parent: HWND) -> windows::core::Result<Self> {
        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                windows::core::w!("Static"),
                PCWSTR::null(),
                WS_CHILD | WS_CLIPCHILDREN | WS_CLIPSIBLINGS,
                0,
                0,
                0,
                0,
                Some(parent),
                None,
                None,
                None,
            )?
        };
        Ok(Self {
            hwnd,
            bounds: RECT::default(),
            holes: Vec::new(),
            clip_size: (0, 0),
        })
    }

    pub(crate) fn hwnd(&self) -> HWND {
        self.hwnd
    }

    pub(crate) fn hole_count(&self) -> usize {
        self.holes.len()
    }

    pub(crate) fn layout(
        &mut self,
        bounds: RECT,
        occlusions: &[Bounds<Pixels>],
        scale: f32,
    ) -> Option<RECT> {
        let width = bounds.right - bounds.left;
        let height = bounds.bottom - bounds.top;
        if width <= 0 || height <= 0 {
            return None;
        }
        let holes: Vec<_> = occlusions
            .iter()
            .filter_map(|overlay| {
                let left = (f32::from(overlay.left()) * scale).floor() as i32 - bounds.left;
                let top = (f32::from(overlay.top()) * scale).floor() as i32 - bounds.top;
                let right = (f32::from(overlay.right()) * scale).ceil() as i32 - bounds.left;
                let bottom = (f32::from(overlay.bottom()) * scale).ceil() as i32 - bounds.top;
                let rect = RECT {
                    left: left.max(0),
                    top: top.max(0),
                    right: right.min(width),
                    bottom: bottom.min(height),
                };
                (rect.left < rect.right && rect.top < rect.bottom).then_some(rect)
            })
            .collect();
        if self.holes != holes || (!holes.is_empty() && self.clip_size != (width, height)) {
            if !self.apply_region(width, height, &holes) {
                // Hide for this frame so overlays are never obscured; retry on next paint.
                return None;
            }
            self.holes = holes;
            self.clip_size = (width, height);
        }
        if self.bounds != bounds {
            unsafe {
                SetWindowPos(
                    self.hwnd,
                    None,
                    bounds.left,
                    bounds.top,
                    width,
                    height,
                    SWP_NOACTIVATE | SWP_NOZORDER,
                )
                .ok()?;
            }
            self.bounds = bounds;
        }
        Some(RECT {
            left: 0,
            top: 0,
            right: width,
            bottom: height,
        })
    }

    fn apply_region(&self, width: i32, height: i32, holes: &[RECT]) -> bool {
        if holes.is_empty() {
            return unsafe { SetWindowRgn(self.hwnd, None, true) } != 0;
        }
        let Some(region) = Region::new(0, 0, width, height) else {
            return false;
        };
        for hole in holes {
            let Some(cut) = Region::new(hole.left, hole.top, hole.right, hole.bottom) else {
                return false;
            };
            let result =
                unsafe { CombineRgn(Some(region.0), Some(region.0), Some(cut.0), RGN_DIFF) };
            if result == RGN_ERROR {
                return false;
            }
        }
        if unsafe { SetWindowRgn(self.hwnd, Some(region.0), true) } == 0 {
            return false;
        }
        // System takes ownership of HRGN after a successful SetWindowRgn.
        std::mem::forget(region);
        true
    }
}

impl Drop for PreviewWindow {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

pub(crate) struct Region(pub(crate) HRGN);

impl Region {
    pub(crate) fn new(left: i32, top: i32, right: i32, bottom: i32) -> Option<Self> {
        let handle = unsafe { CreateRectRgn(left, top, right, bottom) };
        if handle.is_invalid() {
            None
        } else {
            Some(Self(handle))
        }
    }
}

impl Drop for Region {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(HGDIOBJ((self.0).0));
        }
    }
}

/// Keys pressed inside a hosted WebView2 that should be forwarded to Rove's keybinding service:
/// Ctrl/Alt chords (except native copy/select-all), F1–F12, and Esc. Arrow/page scrolling stays
/// inside the web page.
pub fn forwarded_key(vk: u32, modifiers: Modifiers) -> Option<Keystroke> {
    let key: String = match vk {
        0x41..=0x5A => ((vk as u8 - 0x41 + b'a') as char).to_string(),
        0x30..=0x39 => ((vk as u8 - 0x30 + b'0') as char).to_string(),
        0x70..=0x7B => format!("f{}", vk - 0x6F),
        0x1B => "escape".into(),
        0x0D => "enter".into(),
        0x20 => "space".into(),
        0x09 => "tab".into(),
        0x08 => "backspace".into(),
        0x2E => "delete".into(),
        0x2D => "insert".into(),
        0x24 => "home".into(),
        0x23 => "end".into(),
        0x21 => "pageup".into(),
        0x22 => "pagedown".into(),
        0x25 => "left".into(),
        0x26 => "up".into(),
        0x27 => "right".into(),
        0x28 => "down".into(),
        0xBA => ";".into(),
        0xBB => "=".into(),
        0xBC => ",".into(),
        0xBD => "-".into(),
        0xBE => ".".into(),
        0xBF => "/".into(),
        0xC0 => "`".into(),
        0xDB => "[".into(),
        0xDC => "\\".into(),
        0xDD => "]".into(),
        0xDE => "'".into(),
        _ => return None,
    };
    let function = key.starts_with('f') && key.len() > 1 && key[1..].parse::<u32>().is_ok();
    let chord = modifiers.control || modifiers.alt;
    let forward = function || key == "escape" || chord;
    if !forward {
        return None;
    }
    if modifiers.control
        && !modifiers.alt
        && !modifiers.shift
        && matches!(key.as_str(), "c" | "a" | "insert")
    {
        return None;
    }
    if !function
        && matches!(
            key.as_str(),
            "left" | "right" | "up" | "down" | "home" | "end" | "pageup" | "pagedown"
        )
        && !modifiers.alt
    {
        return None;
    }
    Some(Keystroke {
        modifiers,
        key,
        key_char: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_preview_region_excludes_only_overlays_and_can_be_reset() {
        use windows::Win32::{
            Graphics::Gdi::{GetWindowRgn, PtInRegion},
            UI::WindowsAndMessaging::WS_POPUP,
        };

        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                windows::core::w!("Static"),
                PCWSTR::null(),
                WS_POPUP,
                0,
                0,
                300,
                300,
                None,
                None,
                None,
                None,
            )
            .unwrap()
        };
        let parent = PreviewWindow {
            hwnd,
            bounds: RECT::default(),
            holes: Vec::new(),
            clip_size: (0, 0),
        };
        let mut preview = PreviewWindow::new(parent.hwnd).unwrap();
        let bounds = RECT {
            left: 100,
            top: 50,
            right: 300,
            bottom: 250,
        };
        let overlay = Bounds::new(
            gpui::point(gpui::px(100.0), gpui::px(50.0)),
            gpui::size(gpui::px(40.0), gpui::px(24.0)),
        );
        let viewport = preview.layout(bounds, &[overlay], 1.25).unwrap();
        assert_eq!((viewport.right, viewport.bottom), (200, 200));
        assert_eq!(preview.hole_count(), 1);
        let region = Region::new(0, 0, 0, 0).unwrap();
        unsafe {
            assert_ne!(GetWindowRgn(preview.hwnd, region.0), RGN_ERROR);
            assert!(!PtInRegion(region.0, 50, 20).as_bool());
            assert!(PtInRegion(region.0, 150, 20).as_bool());
        }
        assert_eq!(preview.layout(bounds, &[], 1.25), Some(viewport));
        assert_eq!(preview.hole_count(), 0);
        unsafe {
            assert_eq!(GetWindowRgn(preview.hwnd, region.0), RGN_ERROR);
        }
    }
}
