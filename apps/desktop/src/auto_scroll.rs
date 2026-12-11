use egui::{Context, Event, Key, Modifiers, MouseWheelSource, MouseWheelUnit, PointerButton, Pos2, RawInput, TouchPhase, Vec2, vec2};

#[derive(Default)]
pub struct AutoScroll {
    active: Option<Active>,
    real_pointer: Option<Pos2>,
    last_frame: f64,
}

struct Active {
    anchor: Pos2,
    screen_y: Option<f32>,
    distance: f32,
}

impl AutoScroll {
    pub fn input(&mut self, ctx: &Context, raw: &mut RawInput, enabled: bool) {
        let screen_y = if enabled && raw.focused && (self.active.is_some() || raw.events.iter().any(|e| {
            matches!(e, Event::PointerButton { button: PointerButton::Middle, pressed: true, .. })
        })) { cursor_y() } else { None };
        self.update(ctx, raw, enabled, screen_y);
    }

    fn update(&mut self, ctx: &Context, raw: &mut RawInput, enabled: bool, screen_y: Option<f32>) {
        let now = raw.time.unwrap_or_else(|| ctx.input(|i| i.time) + f64::from(raw.predicted_dt));
        let was_active = self.active.is_some();
        let can_scroll = enabled && raw.focused;
        if !can_scroll {
            self.active = None;
        }
        let mut started = false;
        for event in &raw.events {
            match *event {
                Event::PointerMoved(pos) => self.real_pointer = Some(pos),
                Event::PointerGone => self.real_pointer = None,
                Event::PointerButton { pos, button: PointerButton::Middle, pressed: true, .. } => {
                    self.real_pointer = Some(pos);
                    started = can_scroll && self.active.is_none();
                    self.active = started.then_some(Active { anchor: pos, screen_y: None, distance: 0.0 });
                    self.last_frame = now;
                }
                Event::PointerButton { pos, pressed: false, .. } => self.real_pointer = Some(pos),
                Event::PointerButton { pos, pressed: true, .. } => {
                    self.real_pointer = Some(pos);
                    self.active = None;
                }
                Event::WindowFocused(false)
                | Event::Key { key: Key::Escape, pressed: true, .. }
                | Event::MouseWheel { .. } => self.active = None,
                _ => {}
            }
        }
        let Some(active) = &mut self.active else {
            if was_active {
                raw.events.push(self.real_pointer.map_or(Event::PointerGone, Event::PointerMoved));
            }
            return;
        };
        let scale = ctx.pixels_per_point();
        if let Some(pos) = self.real_pointer {
            active.distance = pos.y - active.anchor.y;
        }
        if started {
            active.screen_y = screen_y.map(|y| y - active.distance * scale);
        }
        if let Some((y, anchor)) = screen_y.zip(active.screen_y) {
            active.distance = (y - anchor) / scale;
        }
        let elapsed = (now - self.last_frame).clamp(0.0, 0.05) as f32;
        self.last_frame = now;
        let delta = -speed(active.distance) * elapsed;
        // Egui sends wheel input to the scroll area under its pointer. Keep
        // that pointer at the click; the real Windows cursor remains free.
        raw.events.push(Event::PointerMoved(active.anchor));
        if delta != 0.0 {
            // These are continuous point deltas, like a touchpad. Starting the
            // gesture keeps egui from smoothing them again or applying a modifier.
            raw.events.extend([(TouchPhase::Start, Vec2::ZERO), (TouchPhase::Move, vec2(0.0, delta))].map(|(phase, delta)| {
                Event::MouseWheel { unit: MouseWheelUnit::Point, delta, phase, source: MouseWheelSource::Unknown, modifiers: Modifiers::NONE }
            }));
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(10));
    }

    pub fn paint(&self, ctx: &Context, theme: &ui::Theme) {
        let Some(active) = &self.active else { return };
        let anchor = active.anchor;
        ctx.set_cursor_icon(egui::CursorIcon::AllScroll);
        let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("auto-scroll-marker")));
        painter.circle(anchor, 13.0, theme.raised, egui::Stroke::new(1.0, theme.border));
        painter.circle_filled(anchor, 1.5, theme.text);
        for side in [-1.0, 1.0] {
            painter.add(egui::Shape::line(
                vec![anchor + vec2(-3.0, side * 4.0), anchor + vec2(0.0, side * 7.0), anchor + vec2(3.0, side * 4.0)],
                egui::Stroke::new(1.25, theme.text),
            ));
        }
    }
}

#[cfg(windows)]
fn cursor_y() -> Option<f32> {
    use windows_sys::Win32::{Foundation::POINT, UI::WindowsAndMessaging::GetCursorPos};
    let mut point = POINT { x: 0, y: 0 };
    // SAFETY: GetCursorPos writes a POINT to the supplied valid pointer.
    (unsafe { GetCursorPos(&mut point) } != 0).then_some(point.y as f32)
}

#[cfg(not(windows))]
fn cursor_y() -> Option<f32> {
    None
}

fn speed(distance: f32) -> f32 {
    let distance_after_dead_zone = (distance.abs() - 8.0).max(0.0);
    distance.signum() * (distance_after_dead_zone * (17.0 + distance_after_dead_zone * 0.19)).min(12000.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accelerates_beyond_a_dead_zone_in_both_directions() {
        assert_eq!(super::speed(7.0), 0.0);
        assert_eq!(super::speed(-150.0), -super::speed(150.0));
        assert!(super::speed(150.0) > super::speed(50.0));
        assert_eq!(super::speed(1000.0), 12000.0);
    }

    #[test]
    fn scrolls_the_original_area_after_the_pointer_leaves_the_window() {
        let ctx = Context::default();
        let mut scroll = AutoScroll::default();
        let anchor = egui::pos2(45.0, 40.0);
        let render = |ui: &mut egui::Ui| {
            egui::ScrollArea::vertical().max_height(130.0).show(ui, |ui| {
                ui.allocate_space(vec2(140.0, 4000.0));
            }).state.clamped_offset().y
        };
        let frame = |scroll: &mut AutoScroll, time, events, screen_y| {
            let mut raw = RawInput { time: Some(time), events, focused: true,
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(400.0, 200.0))), ..Default::default() };
            scroll.update(&ctx, &mut raw, true, Some(screen_y));
            let mut offset = 0.0;
            let _ = ctx.run_ui(raw, |ui| offset = render(ui));
            offset
        };
        frame(&mut scroll, 1.0, vec![Event::PointerMoved(anchor)], 340.0);
        frame(&mut scroll, 1.01, vec![Event::PointerButton {
            pos: anchor, button: PointerButton::Middle, pressed: true, modifiers: Modifiers::NONE,
        }], 340.0);
        let first = frame(&mut scroll, 1.03, vec![Event::PointerGone], 620.0);
        let second = frame(&mut scroll, 1.05, vec![], 660.0);
        assert!(first > 100.0 && second > first, "{first}, {second}");
        let stopped = frame(&mut scroll, 1.07, vec![Event::Key {
            key: Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE,
        }], 660.0);
        assert_eq!(stopped, second);
    }
}
