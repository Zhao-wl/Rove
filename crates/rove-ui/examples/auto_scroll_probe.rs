//! cargo run -p rove-ui --example auto_scroll_probe
//! 仅向本进程的 GPUI 窗口派发事件，不移动系统鼠标或注入全局按键。
use gpui::{
    point, prelude::*, px, size, App, Application, Bounds, Focusable, WindowBounds, WindowOptions,
};
use rove_buffer::RopeText;
use rove_config::{DefaultSettings, SettingRegistry};
use rove_theme::{ColorRegistry, DefaultTheme, ThemeKind};
use rove_ui::code_view::{self, CodeView, CodeViewServices};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};

fn main() {
    let success = Arc::new(AtomicBool::new(false));
    let result = success.clone();
    Application::new().run(move |cx:&mut App| {
        let mut settings=SettingRegistry::default();
        let mut colors=ColorRegistry::default();
        code_view::register(&mut settings,&mut colors,&mut Default::default(),&mut Default::default()).unwrap();
        let services=CodeViewServices {
            settings:Arc::new(DefaultSettings(settings)),
            theme:Arc::new(DefaultTheme {colors,kind:ThemeKind::Dark}),
            theme_kind:ThemeKind::Dark,
        };
        let handle = cx.open_window(WindowOptions{
            window_bounds:Some(WindowBounds::Windowed(Bounds::centered(None,size(px(760.),px(520.)),cx))),
            ..Default::default()
        }, |window,cx| cx.new(|cx| {
            let mut view=CodeView::new(services,cx);
            view.set_text(Some(Arc::new(RopeText::from_text(&"sample line\n".repeat(2000)))),false,cx);
            window.focus(&view.focus_handle(cx));
            view.record_frames(true);
            view
        })).unwrap();
        cx.spawn(async move |cx| {
            let executor=cx.background_executor().clone();
            let sleep=move |ms| executor.timer(Duration::from_millis(ms));
            let sample=|cx:&mut gpui::AsyncApp| handle.update(cx, |v,_,_|(v.scroll_position().top,v.take_frame_samples().len())).unwrap();
            let origin=point(px(230.),px(160.));
            let down=origin+point(px(0.),px(115.));
            use windows::Win32::UI::WindowsAndMessaging::{WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEMOVE};
            let send=|cx:&mut gpui::AsyncApp,msg,position|handle.update(cx,|_,w,_|post(w,msg,position)).unwrap();
            let click=|cx:&mut gpui::AsyncApp,position| {
                send(cx,WM_MBUTTONDOWN,position);
                send(cx,WM_MBUTTONUP,position);
            };
            let motion=|cx:&mut gpui::AsyncApp,position|send(cx,WM_MOUSEMOVE,position);
            sleep(800).await;
            motion(cx,origin);
            sleep(150).await;
            sample(cx);
            sleep(800).await;
            let idle=sample(cx);
            click(cx,origin);
            motion(cx,down);
            sleep(800).await;
            let active=sample(cx);
            click(cx,down);
            sleep(150).await;
            let stopped=sample(cx);
            sleep(800).await;
            let after=sample(cx);
            println!("AUTO_SCROLL (top,frames) idle={idle:?} active={active:?} stopped={stopped:?} after={after:?}");
            // 默认插入符会闪烁。停止后的空闲帧数只允许比同窗基线多两帧。
            result.store(active.0>idle.0 && active.1>idle.1 && after.0==stopped.0 && after.1<=idle.1+2, Ordering::Release);
            cx.update(|app|app.quit()).unwrap();
        }).detach();
    });
    assert!(success.load(Ordering::Acquire));
}

fn post(window: &gpui::Window, msg: u32, position: gpui::Point<gpui::Pixels>) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows::Win32::{
        Foundation::{HWND, LPARAM, WPARAM},
        UI::WindowsAndMessaging::PostMessageW,
    };

    let handle = HasWindowHandle::window_handle(window).expect("probe window handle");
    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        panic!("expected a Win32 window");
    };
    let hwnd = HWND(handle.hwnd.get() as *mut _);
    let scale = window.scale_factor();
    let x = (f32::from(position.x) * scale).round() as i16 as u16;
    let y = (f32::from(position.y) * scale).round() as i16 as u16;
    let coordinates = u32::from(x) | (u32::from(y) << 16);
    // Target only this probe's HWND. Keep the user's actual pointer position.
    unsafe { PostMessageW(Some(hwnd), msg, WPARAM(0), LPARAM(coordinates as isize)) }
        .expect("post probe mouse movement");
}
