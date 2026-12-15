//! 中键滚动以 GPUI 逻辑像素计算速度，复用普通滚动的位置约束。
use super::*;

pub(crate) const CONTEXT: &str = "roveAutoScrolling";

pub(crate) struct AutoScroll {
    pub(crate) origin: Point<Pixels>,
    velocity: (f64, f64),
    timer: Option<gpui::Task<()>>,
    _blur: gpui::Subscription,
    _activation: gpui::Subscription,
}

fn speed(delta: f64) -> f64 {
    // 中心 ±7 DIP 内保持静止，远端封顶，避免快速移出窗口时跳过大段代码。
    delta.signum() * ((delta.abs() - 7.).max(0.) * 8.).min(3200.)
}

impl CodeView {
    pub(crate) fn start_auto_scroll(
        &mut self,
        origin: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.text.is_none() {
            return;
        }
        window.focus(&self.focus);
        self.drag = None;
        self.scroll.top = self.current_top();
        self.animation = None;
        self.pending_reveal = None;
        self.auto_scroll = Some(AutoScroll {
            origin,
            velocity: (0., 0.),
            timer: None,
            _blur: cx.on_blur(&self.focus, window, |v, _, cx| v.stop_auto_scroll(cx)),
            _activation: cx.observe_window_activation(window, |v, window, cx| {
                if !window.is_window_active() {
                    v.stop_auto_scroll(cx);
                }
            }),
        });
        cx.notify();
    }

    pub(crate) fn stop_auto_scroll(&mut self, cx: &mut Context<Self>) {
        if self.auto_scroll.take().is_some() {
            cx.notify();
        }
    }

    pub(crate) fn move_auto_scroll(&mut self, point: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(state) = self.auto_scroll.as_mut() else {
            return;
        };
        let diff = point - state.origin;
        state.velocity = (speed(diff.x.to_f64()), speed(diff.y.to_f64()));
        if state.velocity == (0., 0.) {
            state.timer = None;
            return;
        }
        if state.timer.is_some() {
            return;
        }
        state.timer = Some(cx.spawn(async move |this, cx| {
            let mut last = Instant::now();
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
                let now = Instant::now();
                let dt = (now - last).as_secs_f64().clamp(0.001, 0.05);
                last = now;
                if !this
                    .update(cx, |v, cx| v.auto_scroll_tick(dt, cx))
                    .unwrap_or(false)
                {
                    break;
                }
            }
        }));
    }

    fn auto_scroll_tick(&mut self, seconds: f64, cx: &mut Context<Self>) -> bool {
        let Some(state) = self.auto_scroll.as_ref() else {
            return false;
        };
        let (dx, dy) = state.velocity;
        let before = self.scroll;
        let target = ScrollPosition {
            top: before.top + dy * seconds / f64::from(self.font.line_height).max(1.),
            x: before.x + dx * seconds,
        };
        self.set_scroll_target(target, false);
        if self.scroll == before {
            // 到达边界后不再请求帧。移动鼠标可以反向继续。
            self.auto_scroll.as_mut().unwrap().timer = None;
            return false;
        }
        if self.scroll.top != before.top {
            self.emit_user_scroll(before.top, cx);
        }
        cx.notify();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::speed;

    #[test]
    fn dead_zone_symmetry_acceleration_and_cap() {
        assert_eq!(speed(7.), 0.);
        assert_eq!(speed(-4.), 0.);
        assert!(speed(20.) > 0. && speed(20.) < speed(70.));
        assert_eq!(speed(-70.), -speed(70.));
        assert_eq!(speed(1e6), 3200.);
    }
}
