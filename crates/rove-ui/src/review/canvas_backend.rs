//! Abstract backend trait and headless mock backend for the Review Canvas WebView2 stage.
//!
//! Mirrors [`crate::markdown::backend`] so headless GPUI tests run cleanly via
//! [`MockCanvasBackend`] while Windows runtime hosts real WebView2 via
//! [`super::canvas_webview::CanvasWebView2Backend`].
//!
//! All trait methods run strictly on the UI thread; asynchronous COM callbacks push
//! [`CanvasBackendEvent`] values into the channel rather than mutating GPUI state directly.

use super::canvas_assets::{CanvasToHostMessage, HostToCanvasMessage};
use gpui::{Bounds, Keystroke, Pixels};
use std::{cell::RefCell, rc::Rc, time::Duration};

/// Default idle duration before a hidden Review Canvas WebView2 controller is recycled.
pub const DEFAULT_IDLE_RECYCLE_TIMEOUT: Duration = Duration::from_secs(120);

/// Events emitted by a [`CanvasBackend`] back to the GPUI host task.
#[derive(Clone, Debug)]
pub enum CanvasBackendEvent {
    /// Controller created (`ms` elapsed since `create()` was invoked).
    Created { ms: f64 },
    /// WebView2 runtime is not installed or unavailable on this platform.
    RuntimeMissing(String),
    /// Controller creation failed or renderer process crashed.
    Failed(String),
    /// Validated protocol message from the embedded `review-assets://app/index.html` script.
    Message(CanvasToHostMessage),
    /// WebView2 gained or lost Win32 keyboard focus.
    Focus(bool),
    /// Shortcut key forwarded back to Rove's keybinding service.
    Key(Keystroke),
    /// Unexpected navigation or new-window request was cancelled by the security guard.
    NavigateBlocked(String),
    /// Non-embedded / remote resource request was intercepted and rejected with HTTP 403.
    RemoteBlocked(String),
}

/// Sender half owned by the backend.
pub type CanvasEventSender = async_channel::Sender<CanvasBackendEvent>;

/// Lifecycle state of the Review Canvas backend instance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CanvasLifecycle {
    /// Not yet created or already disposed/recycled.
    Absent,
    /// Asynchronous WebView2 environment/controller initialization in flight.
    Creating,
    /// Controller is alive and ready to accept layout/messages.
    Alive,
}

/// Window-owned backend abstraction for the Review Canvas visual stage.
pub trait CanvasBackend {
    fn lifecycle(&self) -> CanvasLifecycle;
    /// Lazily starts asynchronous WebView2 initialization; no-op if already `Creating` or `Alive`.
    fn create(&mut self, window: &mut gpui::Window);
    /// Posts a typed host message (`PostWebMessageAsJson`, non-blocking).
    fn post(&mut self, message: &HostToCanvasMessage) {
        self.post_raw(&message.to_json());
    }
    /// Posts a pre-serialized versioned JSON payload (`PostWebMessageAsJson`).
    fn post_raw(&mut self, message: &serde_json::Value);
    /// Updates logical viewport `bounds` (`None` hides the canvas), DPI `scale`, and GPUI overlay
    /// `occlusions` cut out via GDI `SetWindowRgn`.
    fn layout(&mut self, bounds: Option<Bounds<Pixels>>, scale: f32, occlusions: &[Bounds<Pixels>]);
    /// Syncs page zoom factor (following `window.zoomLevel`).
    fn set_zoom(&mut self, factor: f64);
    /// Moves Win32 keyboard focus into the Review Canvas (`reverse` = Shift+Tab entry).
    fn focus(&mut self, reverse: bool);
    /// Returns whether the Review Canvas currently holds Win32 keyboard focus.
    fn has_focus(&self) -> bool;
    /// Explicitly returns Win32 keyboard focus to the host GPUI HWND.
    fn release_focus(&mut self);
    /// Suspends the hidden renderer process (`TrySuspend`) to save memory; resumes on show.
    fn suspend(&mut self);
    /// Disposes controller & environment (call from idle timer or window teardown, not input handlers).
    fn dispose(&mut self);
    /// Sets the initial background color (matching `editor.background`) to eliminate white flashes.
    fn set_background(&mut self, _rgba: (u8, u8, u8, u8)) {}
    /// Returns whether a native child Win32 HWND is active.
    fn uses_native_child_window(&self) -> bool {
        false
    }
    /// Number of GDI occlusion holes currently applied to the visible child window.
    fn occlusion_count(&self) -> usize {
        0
    }
    /// Browser process IDs owned by this instance (for memory/network probes).
    fn process_ids(&self) -> Vec<u32> {
        Vec::new()
    }
}

/// Generation tracker used by the host to coordinate idle WebView2 recycling without races.
#[derive(Clone, Debug)]
pub struct IdleRecycleTracker {
    timeout: Duration,
    generation: u64,
    pending: bool,
}

impl Default for IdleRecycleTracker {
    fn default() -> Self {
        Self::new(DEFAULT_IDLE_RECYCLE_TIMEOUT)
    }
}

impl IdleRecycleTracker {
    pub fn new(timeout: Duration) -> Self {
        Self {
            timeout,
            generation: 0,
            pending: false,
        }
    }

    pub fn timeout(&self) -> Duration {
        self.timeout
    }

    pub fn is_pending(&self) -> bool {
        self.pending
    }

    /// Marks the canvas hidden and returns a generation token for the scheduled idle timer.
    pub fn arm(&mut self) -> u64 {
        self.generation = self.generation.wrapping_add(1);
        self.pending = true;
        self.generation
    }

    /// Cancels any pending recycle because the canvas became visible again or was already disposed.
    pub fn cancel(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.pending = false;
    }

    /// Returns `true` if `token` still matches the active idle period (caller should now `dispose()`).
    pub fn should_dispose(&mut self, token: u64) -> bool {
        if self.pending && self.generation == token {
            self.pending = false;
            true
        } else {
            false
        }
    }
}

/// Recorded calls made against [`MockCanvasBackend`] for headless verification.
#[derive(Clone, Debug, Default)]
pub struct MockCanvasLog {
    pub created: u32,
    pub disposed: u32,
    pub suspended: u32,
    pub resumed: u32,
    pub posted: Vec<serde_json::Value>,
    pub typed_posted: Vec<HostToCanvasMessage>,
    pub layout: Option<Option<Bounds<Pixels>>>,
    pub visible_changes: u32,
    pub occlusions: Vec<Bounds<Pixels>>,
    pub focus_requests: u32,
    pub released: u32,
    pub zoom: f64,
    pub scale: f32,
    pub device_rect: Option<(f32, f32, f32, f32)>,
    pub background: Option<(u8, u8, u8, u8)>,
}

/// Headless test backend for GPUI window tests (no Win32 HWND required).
pub struct MockCanvasBackend {
    pub log: Rc<RefCell<MockCanvasLog>>,
    events: CanvasEventSender,
    lifecycle: CanvasLifecycle,
    missing: bool,
    focused: bool,
    visible: bool,
    suspended: bool,
}

impl MockCanvasBackend {
    pub fn new(events: CanvasEventSender, log: Rc<RefCell<MockCanvasLog>>, missing: bool) -> Self {
        Self {
            log,
            events,
            lifecycle: CanvasLifecycle::Absent,
            missing,
            focused: false,
            visible: false,
            suspended: false,
        }
    }

    /// Injects a simulated event (e.g. `OpenCode`, `PullDetourCard`, `RemoteBlocked`) in tests.
    pub fn simulate_event(&self, event: CanvasBackendEvent) {
        let _ = self.events.try_send(event);
    }

    /// Transitions lifecycle without needing a live `gpui::Window` (useful in pure unit tests).
    pub fn create_headless(&mut self) {
        if self.lifecycle != CanvasLifecycle::Absent {
            return;
        }
        if self.missing {
            let _ = self
                .events
                .try_send(CanvasBackendEvent::RuntimeMissing("0x80070002".into()));
            return;
        }
        self.log.borrow_mut().created += 1;
        self.lifecycle = CanvasLifecycle::Alive;
        let _ = self
            .events
            .try_send(CanvasBackendEvent::Created { ms: 0.0 });
        let _ = self
            .events
            .try_send(CanvasBackendEvent::Message(CanvasToHostMessage::Ready));
    }
}

impl CanvasBackend for MockCanvasBackend {
    fn lifecycle(&self) -> CanvasLifecycle {
        self.lifecycle
    }

    fn create(&mut self, _: &mut gpui::Window) {
        self.create_headless();
    }

    fn post(&mut self, message: &HostToCanvasMessage) {
        self.log.borrow_mut().typed_posted.push(message.clone());
        self.post_raw(&message.to_json());
    }

    fn post_raw(&mut self, message: &serde_json::Value) {
        self.log.borrow_mut().posted.push(message.clone());
    }

    fn layout(
        &mut self,
        bounds: Option<Bounds<Pixels>>,
        scale: f32,
        occlusions: &[Bounds<Pixels>],
    ) {
        let mut log = self.log.borrow_mut();
        let next_visible = bounds.is_some();
        if next_visible && self.suspended {
            self.suspended = false;
            log.resumed += 1;
        }
        if self.visible != next_visible {
            log.visible_changes += 1;
        }
        self.visible = next_visible;
        log.occlusions = occlusions.to_vec();
        log.layout = Some(bounds);
        log.scale = scale;
        log.device_rect = bounds.map(|b| {
            (
                (f32::from(b.origin.x) * scale).round(),
                (f32::from(b.origin.y) * scale).round(),
                (f32::from(b.origin.x + b.size.width) * scale).round(),
                (f32::from(b.origin.y + b.size.height) * scale).round(),
            )
        });
    }

    fn set_zoom(&mut self, factor: f64) {
        self.log.borrow_mut().zoom = factor;
    }

    fn focus(&mut self, _: bool) {
        self.focused = true;
        self.log.borrow_mut().focus_requests += 1;
    }

    fn has_focus(&self) -> bool {
        self.focused
    }

    fn release_focus(&mut self) {
        self.focused = false;
        self.log.borrow_mut().released += 1;
    }

    fn suspend(&mut self) {
        if self.lifecycle != CanvasLifecycle::Alive || self.visible || self.suspended {
            return;
        }
        self.suspended = true;
        self.log.borrow_mut().suspended += 1;
    }

    fn dispose(&mut self) {
        if self.lifecycle == CanvasLifecycle::Absent {
            return;
        }
        self.lifecycle = CanvasLifecycle::Absent;
        self.focused = false;
        self.visible = false;
        self.suspended = false;
        self.log.borrow_mut().disposed += 1;
    }

    fn set_background(&mut self, rgba: (u8, u8, u8, u8)) {
        self.log.borrow_mut().background = Some(rgba);
    }

    fn occlusion_count(&self) -> usize {
        if !self.visible {
            0
        } else {
            self.log.borrow().occlusions.len()
        }
    }
}

/// Fallback backend for platforms without WebView2 support.
pub struct UnavailableCanvasBackend(pub CanvasEventSender);

impl CanvasBackend for UnavailableCanvasBackend {
    fn lifecycle(&self) -> CanvasLifecycle {
        CanvasLifecycle::Absent
    }
    fn create(&mut self, _: &mut gpui::Window) {
        let _ = self.0.try_send(CanvasBackendEvent::RuntimeMissing(
            "unsupported platform".into(),
        ));
    }
    fn post_raw(&mut self, _: &serde_json::Value) {}
    fn layout(&mut self, _: Option<Bounds<Pixels>>, _: f32, _: &[Bounds<Pixels>]) {}
    fn set_zoom(&mut self, _: f64) {}
    fn focus(&mut self, _: bool) {}
    fn has_focus(&self) -> bool {
        false
    }
    fn release_focus(&mut self) {}
    fn suspend(&mut self) {}
    fn dispose(&mut self) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::review::canvas_assets::CanvasMode;
    use gpui::{point, px, size};

    #[test]
    fn mock_canvas_backend_full_lifecycle_suspend_resume_occlusions_and_dispose() {
        let (tx, rx) = async_channel::unbounded();
        let log = Rc::new(RefCell::new(MockCanvasLog::default()));
        let mut backend = MockCanvasBackend::new(tx, log.clone(), false);

        assert_eq!(backend.lifecycle(), CanvasLifecycle::Absent);
        assert!(!backend.has_focus());
        assert_eq!(backend.occlusion_count(), 0);

        backend.set_background((0x12, 0x13, 0x14, 0xFF));
        backend.create_headless();
        assert_eq!(backend.lifecycle(), CanvasLifecycle::Alive);
        assert_eq!(log.borrow().created, 1);

        // Second create while alive is a no-op.
        backend.create_headless();
        assert_eq!(log.borrow().created, 1);

        // Expect Created + Ready events in order.
        assert!(matches!(
            rx.try_recv().unwrap(),
            CanvasBackendEvent::Created { .. }
        ));
        assert!(matches!(
            rx.try_recv().unwrap(),
            CanvasBackendEvent::Message(CanvasToHostMessage::Ready)
        ));

        // Layout with 1.5x DPI scale and one GPUI overlay occlusion.
        let bounds = Bounds::new(point(px(20.0), px(40.0)), size(px(600.0), px(400.0)));
        let overlay = Bounds::new(point(px(100.0), px(60.0)), size(px(200.0), px(120.0)));
        backend.layout(Some(bounds), 1.5, &[overlay]);
        assert_eq!(backend.occlusion_count(), 1);
        assert_eq!(log.borrow().scale, 1.5);
        assert_eq!(log.borrow().device_rect, Some((30.0, 60.0, 930.0, 660.0)));

        // Suspend while visible is ignored; hide first, then suspend.
        backend.suspend();
        assert_eq!(log.borrow().suspended, 0);
        backend.layout(None, 1.5, &[]);
        assert_eq!(backend.occlusion_count(), 0);
        backend.suspend();
        assert_eq!(log.borrow().suspended, 1);

        // Re-showing automatically resumes from suspended state.
        backend.layout(Some(bounds), 1.5, &[]);
        assert_eq!(log.borrow().resumed, 1);

        // Focus / release focus + zoom + typed message post.
        backend.focus(false);
        assert!(backend.has_focus());
        backend.release_focus();
        assert!(!backend.has_focus());
        backend.set_zoom(1.25);
        assert!((log.borrow().zoom - 1.25).abs() < f64::EPSILON);

        backend.post(&HostToCanvasMessage::SetMode {
            mode: CanvasMode::Blast,
        });
        assert_eq!(log.borrow().typed_posted.len(), 1);
        assert_eq!(log.borrow().posted[0]["type"], "setMode");
        assert_eq!(log.borrow().posted[0]["version"], 1);

        // Simulated canvas-to-host interaction event.
        backend.simulate_event(CanvasBackendEvent::Message(CanvasToHostMessage::OpenCode {
            path: "Scripts/Foo.cs".into(),
            line: 42,
            col: 4,
            push_detour: true,
        }));
        match rx.try_recv().unwrap() {
            CanvasBackendEvent::Message(CanvasToHostMessage::OpenCode {
                path,
                line,
                push_detour,
                ..
            }) => {
                assert_eq!(path, "Scripts/Foo.cs");
                assert_eq!(line, 42);
                assert!(push_detour);
            }
            other => panic!("unexpected event: {other:?}"),
        }

        // Dispose and recreate cleanly.
        backend.dispose();
        assert_eq!(backend.lifecycle(), CanvasLifecycle::Absent);
        assert_eq!(log.borrow().disposed, 1);
        backend.dispose();
        assert_eq!(log.borrow().disposed, 1);

        backend.create_headless();
        assert_eq!(backend.lifecycle(), CanvasLifecycle::Alive);
        assert_eq!(log.borrow().created, 2);
    }

    #[test]
    fn mock_canvas_backend_reports_missing_runtime() {
        let (tx, rx) = async_channel::unbounded();
        let log = Rc::new(RefCell::new(MockCanvasLog::default()));
        let mut backend = MockCanvasBackend::new(tx, log.clone(), true);

        backend.create_headless();
        assert_eq!(backend.lifecycle(), CanvasLifecycle::Absent);
        assert_eq!(log.borrow().created, 0);
        assert!(matches!(
            rx.try_recv().unwrap(),
            CanvasBackendEvent::RuntimeMissing(_)
        ));
    }

    #[test]
    fn idle_recycle_tracker_cancels_stale_generations() {
        let mut tracker = IdleRecycleTracker::default();
        assert!(!tracker.is_pending());
        let g1 = tracker.arm();
        assert!(tracker.is_pending());

        // Becoming visible cancels g1.
        tracker.cancel();
        assert!(!tracker.is_pending());
        assert!(!tracker.should_dispose(g1));

        // Re-arming produces a fresh token; only the active token triggers disposal.
        let g2 = tracker.arm();
        assert_ne!(g1, g2);
        assert!(!tracker.should_dispose(g1));
        assert!(tracker.should_dispose(g2));
        assert!(!tracker.is_pending());
        assert!(!tracker.should_dispose(g2));
    }
}
