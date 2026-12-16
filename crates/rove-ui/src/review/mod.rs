//! Review Workbench UI layer — embedded zero-network WebView2 Review Canvas
//! (F1 Spatial Canvas, F5 Blast-Radius Graph, F6 Runtime Sequence Diff).

pub mod ai_modal;
pub mod canvas_assets;
pub mod canvas_backend;
pub mod canvas_view;
#[cfg(windows)]
pub mod canvas_webview;
pub mod registry;
pub mod sidebar;
pub mod style;

use canvas_backend::{CanvasBackend, CanvasEventSender};
#[cfg(test)]
use canvas_backend::{MockCanvasBackend, MockCanvasLog};
#[cfg(test)]
use std::{cell::RefCell, rc::Rc};

/// Constructs the active Review Canvas backend for the current build target:
/// - `#[cfg(test)]`: [`MockCanvasBackend`] so headless GPUI tests run without a Win32 HWND.
/// - `#[cfg(all(not(test), windows))]`: [`canvas_webview::CanvasWebView2Backend`].
/// - Non-Windows: [`canvas_backend::UnavailableCanvasBackend`].
pub fn new_canvas_backend(
    #[cfg_attr(not(test), allow(unused_variables))] events: CanvasEventSender,
    #[cfg(test)] log: Rc<RefCell<MockCanvasLog>>,
) -> Box<dyn CanvasBackend> {
    #[cfg(test)]
    {
        Box::new(MockCanvasBackend::new(events, log, false))
    }
    #[cfg(all(not(test), windows))]
    {
        Box::new(canvas_webview::CanvasWebView2Backend::new(events))
    }
    #[cfg(all(not(test), not(windows)))]
    {
        Box::new(canvas_backend::UnavailableCanvasBackend(events))
    }
}
