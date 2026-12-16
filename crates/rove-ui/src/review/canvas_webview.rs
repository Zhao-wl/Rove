//! Hardened zero-network Windows WebView2 backend for the Review Canvas visual stage.
//!
//! Reuses [`crate::webview_host`] (identical hardened recipe to Markdown preview):
//! - Chromium background networking / telemetry / SmartScreen disabled via `BROWSER_ARGUMENTS`
//!   and `apply_hardened_settings`.
//! - GDI `SetWindowRgn` occlusion hole-cutting via `PreviewWindow` so GPUI overlays and menus
//!   are never covered by WebView2.
//! - `WebResourceRequested` serves **ONLY** embedded `review-assets://app/` resources from memory
//!   and rejects every remote or foreign URL with HTTP 403 (`CanvasBackendEvent::RemoteBlocked`).
//! - `TrySuspend` when hidden, automatic `Resume` when shown again, and explicit `RasterizationScale`
//!   DPI synchronization.

use super::{
    canvas_assets::{self, CanvasToHostMessage},
    canvas_backend::{CanvasBackend, CanvasBackendEvent, CanvasEventSender, CanvasLifecycle},
};
use crate::webview_host::{
    self, apply_hardened_settings, attach_common_security_guards, browser_folder,
    browser_process_ids, current_modifiers, ensure_sta, environment_options, forwarded_key,
    hwnd_of, release_host_focus, respond, scale_bounds_to_rect, show_preview_window, uri_of,
    user_data_folder, wide, PreviewWindow,
};
use gpui::{Bounds, Pixels};
use std::{cell::RefCell, rc::Rc, time::Instant};
use webview2_com::{Microsoft::Web::WebView2::Win32::*, *};
use windows::{
    core::{Interface, HSTRING, PCWSTR},
    Win32::Foundation::{HWND, RECT},
};

#[derive(Default)]
struct Inner {
    environment: Option<ICoreWebView2Environment>,
    controller: Option<ICoreWebView2Controller>,
    webview: Option<ICoreWebView2>,
    creating: bool,
    /// Monotonic generation token; late async COM callbacks with stale generation are discarded.
    generation: u64,
    bounds: Option<RECT>,
    visible: bool,
    suspended: bool,
    scale: f64,
    zoom: f64,
    focused: bool,
    background: Option<COREWEBVIEW2_COLOR>,
    nonce: String,
}

/// Windows WebView2 implementation of [`CanvasBackend`].
pub struct CanvasWebView2Backend {
    inner: Rc<RefCell<Inner>>,
    events: CanvasEventSender,
    hwnd: Option<HWND>,
    preview_window: Option<PreviewWindow>,
}

impl CanvasWebView2Backend {
    pub fn new(events: CanvasEventSender) -> Self {
        Self {
            inner: Rc::new(RefCell::new(Inner {
                scale: 1.0,
                zoom: 1.0,
                ..Default::default()
            })),
            events,
            hwnd: None,
            preview_window: None,
        }
    }

    pub fn runtime_version() -> std::result::Result<String, String> {
        webview_host::runtime_version()
    }
}

fn send(events: &CanvasEventSender, event: CanvasBackendEvent) {
    let _ = events.try_send(event);
}

impl CanvasBackend for CanvasWebView2Backend {
    fn lifecycle(&self) -> CanvasLifecycle {
        let inner = self.inner.borrow();
        if inner.controller.is_some() {
            CanvasLifecycle::Alive
        } else if inner.creating {
            CanvasLifecycle::Creating
        } else {
            CanvasLifecycle::Absent
        }
    }

    fn create(&mut self, window: &mut gpui::Window) {
        if self.lifecycle() != CanvasLifecycle::Absent {
            return;
        }
        let Some(hwnd) = hwnd_of(window) else {
            send(
                &self.events,
                CanvasBackendEvent::Failed("no window handle".into()),
            );
            return;
        };
        self.hwnd = Some(hwnd);
        if let Err(error) = ensure_sta() {
            send(&self.events, CanvasBackendEvent::Failed(error.into()));
            return;
        }
        if let Err(error) = Self::runtime_version() {
            send(&self.events, CanvasBackendEvent::RuntimeMissing(error));
            return;
        }
        if self.preview_window.is_none() {
            match PreviewWindow::new(hwnd) {
                Ok(preview) => self.preview_window = Some(preview),
                Err(error) => {
                    send(&self.events, CanvasBackendEvent::Failed(error.to_string()));
                    return;
                }
            }
        }
        let child_hwnd = self.preview_window.as_ref().unwrap().hwnd();
        let generation = {
            let mut inner = self.inner.borrow_mut();
            inner.creating = true;
            inner.generation += 1;
            inner.nonce = canvas_assets::nonce();
            inner.generation
        };
        let start = Instant::now();
        let environment = self.inner.borrow().environment.clone();
        if let Some(environment) = environment {
            create_controller(
                &self.inner,
                &self.events,
                &environment,
                child_hwnd,
                generation,
                start,
            );
            return;
        }
        let weak = Rc::downgrade(&self.inner);
        let events = self.events.clone();
        let folder = browser_folder().map(|f| HSTRING::from(f.as_os_str()));
        let data = HSTRING::from(user_data_folder().as_os_str());
        let options = environment_options();
        let callback_events = events.clone();
        let handler =
            CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(move |result, env| {
                let Some(inner) = weak.upgrade() else {
                    return Ok(());
                };
                if inner.borrow().generation != generation {
                    return Ok(());
                }
                let env = match (result, env) {
                    (Ok(()), Some(env)) => env,
                    (Err(e), _) => {
                        inner.borrow_mut().creating = false;
                        send(&callback_events, CanvasBackendEvent::Failed(e.to_string()));
                        return Ok(());
                    }
                    (Ok(()), None) => {
                        inner.borrow_mut().creating = false;
                        send(
                            &callback_events,
                            CanvasBackendEvent::Failed("no environment".into()),
                        );
                        return Ok(());
                    }
                };
                inner.borrow_mut().environment = Some(env.clone());
                create_controller(
                    &inner,
                    &callback_events,
                    &env,
                    child_hwnd,
                    generation,
                    start,
                );
                Ok(())
            }));
        let result = unsafe {
            CreateCoreWebView2EnvironmentWithOptions(
                folder
                    .as_ref()
                    .map_or(PCWSTR::null(), |f| PCWSTR(f.as_ptr())),
                PCWSTR(data.as_ptr()),
                &options,
                &handler,
            )
        };
        if let Err(error) = result {
            self.inner.borrow_mut().creating = false;
            send(&events, CanvasBackendEvent::Failed(error.to_string()));
        }
    }

    fn post_raw(&mut self, message: &serde_json::Value) {
        let webview = self.inner.borrow().webview.clone();
        if let Some(webview) = webview {
            let text = wide(&message.to_string());
            unsafe {
                let _ = webview.PostWebMessageAsJson(PCWSTR(text.as_ptr()));
            }
        }
    }

    fn layout(
        &mut self,
        bounds: Option<Bounds<Pixels>>,
        scale: f32,
        occlusions: &[Bounds<Pixels>],
    ) {
        let Some(controller) = self.inner.borrow().controller.clone() else {
            return;
        };
        let Some(preview) = self.preview_window.as_mut() else {
            return;
        };
        let rect = bounds.and_then(|bounds| {
            let rect = scale_bounds_to_rect(bounds, scale);
            preview.layout(rect, occlusions, scale)
        });
        let visible = rect.is_some();
        let (webview, rect, visible_changed, scale_changed, resume) = {
            let mut inner = self.inner.borrow_mut();
            let visible_changed = inner.visible != visible;
            inner.visible = visible;
            let scale_changed = (inner.scale - scale as f64).abs() > f64::EPSILON;
            inner.scale = scale as f64;
            let rect = rect.filter(|r| inner.bounds != Some(*r));
            if let Some(r) = rect {
                inner.bounds = Some(r);
            }
            let resume = visible && inner.suspended;
            if resume {
                inner.suspended = false;
            }
            (
                inner.webview.clone(),
                rect,
                visible_changed,
                scale_changed,
                resume,
            )
        };
        unsafe {
            if scale_changed {
                if let Ok(c3) = controller.cast::<ICoreWebView2Controller3>() {
                    let _ = c3.SetRasterizationScale(scale as f64);
                }
            }
            if let Some(rect) = rect {
                let _ = controller.SetBounds(rect);
            }
            if visible_changed {
                if resume {
                    if let Some(w3) = webview.and_then(|w| w.cast::<ICoreWebView2_3>().ok()) {
                        let _ = w3.Resume();
                    }
                }
                let _ = controller.SetIsVisible(visible);
                show_preview_window(preview.hwnd(), visible);
            }
            if visible {
                let _ = controller.NotifyParentWindowPositionChanged();
            }
        }
    }

    fn set_zoom(&mut self, factor: f64) {
        let controller = {
            let mut inner = self.inner.borrow_mut();
            if (inner.zoom - factor).abs() < f64::EPSILON {
                return;
            }
            inner.zoom = factor;
            inner.controller.clone()
        };
        if let Some(controller) = controller {
            unsafe {
                let _ = controller.SetZoomFactor(factor);
            }
        }
    }

    fn focus(&mut self, reverse: bool) {
        let controller = self.inner.borrow().controller.clone();
        if let Some(controller) = controller {
            let reason = if reverse {
                COREWEBVIEW2_MOVE_FOCUS_REASON_PREVIOUS
            } else {
                COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC
            };
            unsafe {
                let _ = controller.MoveFocus(reason);
            }
        }
    }

    fn has_focus(&self) -> bool {
        self.inner.borrow().focused
    }

    fn release_focus(&mut self) {
        release_host_focus(self.hwnd, self.preview_window.as_ref());
        self.inner.borrow_mut().focused = false;
    }

    fn suspend(&mut self) {
        let webview = {
            let mut inner = self.inner.borrow_mut();
            if inner.visible || inner.suspended || inner.controller.is_none() {
                return;
            }
            inner.suspended = true;
            inner.webview.clone()
        };
        if let Some(w3) = webview.and_then(|w| w.cast::<ICoreWebView2_3>().ok()) {
            unsafe {
                let _ = w3.TrySuspend(None::<&ICoreWebView2TrySuspendCompletedHandler>);
            }
        }
    }

    fn dispose(&mut self) {
        let (controller, environment) = {
            let mut inner = self.inner.borrow_mut();
            inner.generation += 1;
            inner.creating = false;
            inner.webview = None;
            inner.bounds = None;
            inner.visible = false;
            inner.suspended = false;
            inner.focused = false;
            (inner.controller.take(), inner.environment.take())
        };
        if let Some(controller) = controller {
            unsafe {
                let _ = controller.Close();
            }
        }
        self.preview_window = None;
        drop(environment);
    }

    fn set_background(&mut self, rgba: (u8, u8, u8, u8)) {
        let color = COREWEBVIEW2_COLOR {
            R: rgba.0,
            G: rgba.1,
            B: rgba.2,
            A: 255,
        };
        let controller = {
            let mut inner = self.inner.borrow_mut();
            inner.background = Some(color);
            inner.controller.clone()
        };
        if let Some(c2) = controller.and_then(|c| c.cast::<ICoreWebView2Controller2>().ok()) {
            unsafe {
                let _ = c2.SetDefaultBackgroundColor(color);
            }
        }
    }

    fn uses_native_child_window(&self) -> bool {
        self.preview_window.is_some() && self.inner.borrow().controller.is_some()
    }

    fn occlusion_count(&self) -> usize {
        if !self.inner.borrow().visible {
            return 0;
        }
        self.preview_window
            .as_ref()
            .map_or(0, PreviewWindow::hole_count)
    }

    fn process_ids(&self) -> Vec<u32> {
        let webview = self.inner.borrow().webview.clone();
        browser_process_ids(webview.as_ref())
    }
}

impl Drop for CanvasWebView2Backend {
    fn drop(&mut self) {
        self.dispose();
    }
}

fn create_controller(
    inner: &Rc<RefCell<Inner>>,
    events: &CanvasEventSender,
    environment: &ICoreWebView2Environment,
    hwnd: HWND,
    generation: u64,
    start: Instant,
) {
    let weak = Rc::downgrade(inner);
    let callback_events = events.clone();
    let env = environment.clone();
    let handler = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
        move |result, controller| {
            let Some(inner) = weak.upgrade() else {
                if let Some(c) = controller {
                    unsafe {
                        let _ = c.Close();
                    }
                }
                return Ok(());
            };
            if inner.borrow().generation != generation {
                if let Some(c) = controller {
                    unsafe {
                        let _ = c.Close();
                    }
                }
                return Ok(());
            }
            let controller = match (result, controller) {
                (Ok(()), Some(c)) => c,
                (Err(e), _) => {
                    inner.borrow_mut().creating = false;
                    send(&callback_events, CanvasBackendEvent::Failed(e.to_string()));
                    return Ok(());
                }
                (Ok(()), None) => {
                    inner.borrow_mut().creating = false;
                    send(
                        &callback_events,
                        CanvasBackendEvent::Failed("no controller".into()),
                    );
                    return Ok(());
                }
            };
            match unsafe { configure(&inner, &callback_events, &env, &controller) } {
                Ok(()) => send(
                    &callback_events,
                    CanvasBackendEvent::Created {
                        ms: start.elapsed().as_secs_f64() * 1000.0,
                    },
                ),
                Err(e) => {
                    unsafe {
                        let _ = controller.Close();
                    }
                    let mut state = inner.borrow_mut();
                    state.creating = false;
                    state.controller = None;
                    state.webview = None;
                    drop(state);
                    send(&callback_events, CanvasBackendEvent::Failed(e.to_string()));
                }
            }
            Ok(())
        },
    ));
    if let Err(error) = unsafe { environment.CreateCoreWebView2Controller(hwnd, &handler) } {
        inner.borrow_mut().creating = false;
        send(events, CanvasBackendEvent::Failed(error.to_string()));
    }
}

unsafe fn configure(
    inner: &Rc<RefCell<Inner>>,
    events: &CanvasEventSender,
    env: &ICoreWebView2Environment,
    controller: &ICoreWebView2Controller,
) -> windows::core::Result<()> {
    let web = controller.CoreWebView2()?;
    apply_hardened_settings(&web)?;

    let (visible, bounds, scale, zoom, background) = {
        let state = inner.borrow();
        (
            state.visible,
            state.bounds,
            state.scale,
            state.zoom,
            state.background,
        )
    };
    if let Ok(c3) = controller.cast::<ICoreWebView2Controller3>() {
        let _ = c3.SetShouldDetectMonitorScaleChanges(false);
        let _ = c3.SetRasterizationScale(scale);
    }
    if let Some(color) = background {
        if let Ok(c2) = controller.cast::<ICoreWebView2Controller2>() {
            let _ = c2.SetDefaultBackgroundColor(color);
        }
    }
    let _ = controller.SetZoomFactor(zoom);
    let mut token = 0i64;

    // Top-level navigation: allow ONLY `review-assets://app/index.html`.
    let navigation_events = events.clone();
    web.add_NavigationStarting(
        &NavigationStartingEventHandler::create(Box::new(move |_, args| {
            if let Some(args) = args {
                let uri = uri_of(|p| args.Uri(p));
                if uri != canvas_assets::INDEX_URL {
                    args.SetCancel(true)?;
                    send(&navigation_events, CanvasBackendEvent::NavigateBlocked(uri));
                }
            }
            Ok(())
        })),
        &mut token,
    )?;
    let window_events = events.clone();
    web.add_NewWindowRequested(
        &NewWindowRequestedEventHandler::create(Box::new(move |_, args| {
            if let Some(args) = args {
                args.SetHandled(true)?;
                let uri = uri_of(|p| args.Uri(p));
                send(&window_events, CanvasBackendEvent::NavigateBlocked(uri));
            }
            Ok(())
        })),
        &mut token,
    )?;
    attach_common_security_guards(&web)?;

    let failed_events = events.clone();
    web.add_ProcessFailed(
        &ProcessFailedEventHandler::create(Box::new(move |_, args| {
            let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED;
            if let Some(args) = args {
                args.ProcessFailedKind(&mut kind)?;
            }
            send(
                &failed_events,
                CanvasBackendEvent::Failed(format!("process failed ({})", kind.0)),
            );
            Ok(())
        })),
        &mut token,
    )?;

    // Zero-network resource filter: serve ONLY embedded `review-assets://app/*`; 403 all else.
    web.AddWebResourceRequestedFilter(&HSTRING::from("*"), COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL)?;
    let weak = Rc::downgrade(inner);
    let resource_env = env.clone();
    let resource_events = events.clone();
    web.add_WebResourceRequested(
        &WebResourceRequestedEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else { return Ok(()) };
            let request = args.Request()?;
            let uri = uri_of(|p| request.Uri(p));
            let Some(inner) = weak.upgrade() else {
                return respond(&resource_env, &args, 403, "text/plain", b"blocked");
            };
            if let Some(path) = canvas_assets::resolve_asset_uri(&uri) {
                if path == "index.html" {
                    let html = canvas_assets::index_html(&inner.borrow().nonce);
                    return respond(
                        &resource_env,
                        &args,
                        200,
                        "text/html; charset=utf-8",
                        html.as_bytes(),
                    );
                }
                return match canvas_assets::asset(path) {
                    Some((mime, bytes)) => respond(&resource_env, &args, 200, mime, &bytes),
                    None => respond(&resource_env, &args, 404, "text/plain", b"not found"),
                };
            }
            send(&resource_events, CanvasBackendEvent::RemoteBlocked(uri));
            respond(&resource_env, &args, 403, "text/plain", b"blocked")
        })),
        &mut token,
    )?;

    // Page -> Host messages: accept ONLY from `INDEX_URL`, <= 64 KiB, valid protocol version 1.
    let message_events = events.clone();
    let message_inner = Rc::downgrade(inner);
    let generation = inner.borrow().generation;
    web.add_WebMessageReceived(
        &WebMessageReceivedEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else { return Ok(()) };
            if message_inner
                .upgrade()
                .is_none_or(|state| state.borrow().generation != generation)
            {
                return Ok(());
            }
            let source = uri_of(|p| args.Source(p));
            if source != canvas_assets::INDEX_URL {
                return Ok(());
            }
            let text = uri_of(|p| args.WebMessageAsJson(p));
            if text.len() > 64 * 1024 {
                return Ok(());
            }
            if let Ok(raw) = serde_json::from_str::<serde_json::Value>(&text) {
                if let Some(parsed) = CanvasToHostMessage::from_json(&raw) {
                    send(&message_events, CanvasBackendEvent::Message(parsed));
                }
            }
            Ok(())
        })),
        &mut token,
    )?;

    let key_events = events.clone();
    controller.add_AcceleratorKeyPressed(
        &AcceleratorKeyPressedEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else { return Ok(()) };
            let mut kind = COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN;
            args.KeyEventKind(&mut kind)?;
            if kind != COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN
                && kind != COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN
            {
                return Ok(());
            }
            let mut vk = 0u32;
            args.VirtualKey(&mut vk)?;
            let modifiers = current_modifiers();
            if let Some(keystroke) = forwarded_key(vk, modifiers) {
                args.SetHandled(true)?;
                send(&key_events, CanvasBackendEvent::Key(keystroke));
            }
            Ok(())
        })),
        &mut token,
    )?;

    let weak = Rc::downgrade(inner);
    let focus_events = events.clone();
    controller.add_GotFocus(
        &FocusChangedEventHandler::create(Box::new(move |_, _| {
            if let Some(inner) = weak.upgrade() {
                inner.borrow_mut().focused = true;
            }
            send(&focus_events, CanvasBackendEvent::Focus(true));
            Ok(())
        })),
        &mut token,
    )?;
    let weak = Rc::downgrade(inner);
    let blur_events = events.clone();
    controller.add_LostFocus(
        &FocusChangedEventHandler::create(Box::new(move |_, _| {
            if let Some(inner) = weak.upgrade() {
                inner.borrow_mut().focused = false;
            }
            send(&blur_events, CanvasBackendEvent::Focus(false));
            Ok(())
        })),
        &mut token,
    )?;

    if let Some(rect) = bounds {
        controller.SetBounds(rect)?;
    }
    controller.SetIsVisible(visible)?;
    {
        let mut state = inner.borrow_mut();
        state.controller = Some(controller.clone());
        state.webview = Some(web.clone());
        state.creating = false;
        state.suspended = false;
    }
    web.Navigate(&HSTRING::from(canvas_assets::INDEX_URL))?;
    Ok(())
}
