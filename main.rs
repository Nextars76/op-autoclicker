#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use eframe::egui::{
    self, pos2, vec2, Align, Align2, Color32, FontId, Id, Margin, Mesh, Painter, Pos2, Rect,
    Response, RichText, Rounding, Sense, Shape, Stroke, Ui, Vec2,
};
use std::f32::consts::TAU;
use std::sync::{
    atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering},
    Arc,
};
use std::thread;
use std::time::{Duration, Instant};
use windows_sys::Win32::Media::timeBeginPeriod;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, MapVirtualKeyW, SendInput, INPUT, INPUT_MOUSE, MOUSEEVENTF_LEFTDOWN,
    MOUSEEVENTF_LEFTUP, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEINPUT,
};

// ───────────────────────────────── Settings ─────────────────────────────────

const VK_F6: u32 = 0x75;
const VK_ESCAPE: i32 = 0x1B;

const MIN_CPS: u32 = 1;
/// Highest click rate offered by the UI. The click loop below is built to sustain it.
const MAX_CPS: u32 = 2000;
const DEFAULT_CPS: u32 = 50;
/// Max clicks sent in one SendInput call (protects against a flood after a scheduling stall).
const MAX_BATCH: usize = 64;

const WINDOW_WIDTH: f32 = 480.0;
const WINDOW_MARGIN: f32 = 16.0;
/// First-frame guess only: the window then resizes itself to fit its content exactly.
const INITIAL_HEIGHT: f32 = 480.0;
/// Safety cap so the window can never grow out of proportion.
const MAX_HEIGHT: f32 = 520.0;

// ─────────────────────────────── Shared state ───────────────────────────────

#[derive(Clone, Copy, PartialEq, Eq)]
enum MouseBtn {
    Left = 0,
    Right = 1,
}

impl MouseBtn {
    fn from_u8(v: u8) -> Self {
        if v == 1 {
            Self::Right
        } else {
            Self::Left
        }
    }
}

/// State shared between the UI thread and the two background threads.
struct Shared {
    running: AtomicBool,
    /// True while the UI waits for the user to press the new hotkey.
    capturing: AtomicBool,
    cps: AtomicU32,
    button: AtomicU8,
    /// Windows virtual-key code of the toggle hotkey.
    hotkey: AtomicU32,
    clicks_sent: AtomicU64,
}

// ─────────────────────────────── Win32 input ────────────────────────────────

fn key_down(vk: i32) -> bool {
    // High bit set = key currently held down.
    unsafe { (GetAsyncKeyState(vk) as u16 & 0x8000) != 0 }
}

fn mouse_event(flags: u32) -> INPUT {
    let mut input: INPUT = unsafe { std::mem::zeroed() };
    input.r#type = INPUT_MOUSE;
    input.Anonymous.mi = MOUSEINPUT {
        dx: 0,
        dy: 0,
        mouseData: 0,
        dwFlags: flags,
        time: 0,
        dwExtraInfo: 0,
    };
    input
}

/// Pre-built [down, up, down, up, ...] buffer so the hot loop never allocates.
fn click_buffer(down: u32, up: u32) -> Vec<INPUT> {
    let mut buffer = Vec::with_capacity(MAX_BATCH * 2);
    for _ in 0..MAX_BATCH {
        buffer.push(mouse_event(down));
        buffer.push(mouse_event(up));
    }
    buffer
}

/// Sends `clicks` clicks with a single SendInput call. Returns how many were accepted.
fn send_clicks(buffer: &[INPUT], clicks: usize) -> usize {
    let events = (clicks.min(MAX_BATCH) * 2) as u32;
    let sent = unsafe { SendInput(events, buffer.as_ptr(), std::mem::size_of::<INPUT>() as i32) };
    (sent / 2) as usize
}

/// Keys that may be used as the hotkey (single key, no combos).
fn is_bindable(vk: i32) -> bool {
    matches!(
        vk,
        0x04..=0x06      // middle mouse button, side buttons 4 and 5
        | 0x08 | 0x09 | 0x0D // backspace, tab, enter
        | 0x13 | 0x14        // pause, caps lock
        | 0x20..=0x2F        // space, page up/down, arrows, insert, delete...
        | 0x30..=0x39        // 0-9
        | 0x41..=0x5A        // A-Z
        | 0x60..=0x87        // numpad, F1-F24
        | 0x90 | 0x91        // num lock, scroll lock
        | 0xA0..=0xA5        // left/right shift, ctrl, alt
        | 0xBA..=0xC0        // OEM punctuation
        | 0xDB..=0xDF        // OEM punctuation
        | 0xE2               // "<" key on ISO keyboards
    )
}

fn vk_name(vk: u32) -> String {
    match vk {
        0x04 => "Mouse Middle".into(),
        0x05 => "Mouse 4".into(),
        0x06 => "Mouse 5".into(),
        0x08 => "Backspace".into(),
        0x09 => "Tab".into(),
        0x0D => "Enter".into(),
        0x13 => "Pause".into(),
        0x14 => "Caps Lock".into(),
        0x20 => "Space".into(),
        0x21 => "Page Up".into(),
        0x22 => "Page Down".into(),
        0x23 => "End".into(),
        0x24 => "Home".into(),
        0x25 => "Arrow Left".into(),
        0x26 => "Arrow Up".into(),
        0x27 => "Arrow Right".into(),
        0x28 => "Arrow Down".into(),
        0x2C => "Print Screen".into(),
        0x2D => "Insert".into(),
        0x2E => "Delete".into(),
        0x30..=0x39 | 0x41..=0x5A => (vk as u8 as char).to_string(),
        0x60..=0x69 => format!("Numpad {}", vk - 0x60),
        0x6A => "Numpad *".into(),
        0x6B => "Numpad +".into(),
        0x6D => "Numpad -".into(),
        0x6E => "Numpad .".into(),
        0x6F => "Numpad /".into(),
        0x70..=0x87 => format!("F{}", vk - 0x6F),
        0x90 => "Num Lock".into(),
        0x91 => "Scroll Lock".into(),
        0xA0 => "Left Shift".into(),
        0xA1 => "Right Shift".into(),
        0xA2 => "Left Ctrl".into(),
        0xA3 => "Right Ctrl".into(),
        0xA4 => "Left Alt".into(),
        0xA5 => "Right Alt".into(),
        _ => {
            // Punctuation keys: ask Windows which character the key produces on this layout.
            let ch = unsafe { MapVirtualKeyW(vk, 2) } & 0x7FFF_FFFF; // 2 = MAPVK_VK_TO_CHAR
            match char::from_u32(ch) {
                Some(c) if ch != 0 && !c.is_control() => c.to_uppercase().to_string(),
                _ => format!("Key 0x{vk:02X}"),
            }
        }
    }
}

/// Global hotkey poller. Also handles the "press a key to rebind" mode.
fn spawn_hotkey_thread(shared: Arc<Shared>) {
    thread::spawn(move || {
        let mut prev_down = false;
        let mut was_capturing = false;
        let mut held = [false; 256];

        loop {
            if shared.capturing.load(Ordering::Acquire) {
                if !was_capturing {
                    // Keys already held when capture starts are ignored until released.
                    for (vk, state) in held.iter_mut().enumerate() {
                        *state = key_down(vk as i32);
                    }
                    was_capturing = true;
                }

                for vk in 0x04..=0xFEi32 {
                    if vk != VK_ESCAPE && !is_bindable(vk) {
                        continue;
                    }
                    let down = key_down(vk);
                    let was_down = std::mem::replace(&mut held[vk as usize], down);
                    if down && !was_down {
                        if vk != VK_ESCAPE {
                            shared.hotkey.store(vk as u32, Ordering::Relaxed);
                        }
                        // Escape simply cancels the capture.
                        shared.capturing.store(false, Ordering::Release);
                        break;
                    }
                }
            } else {
                if was_capturing {
                    was_capturing = false;
                    // The key used for binding may still be held: don't toggle on it.
                    prev_down = true;
                }
                let down = key_down(shared.hotkey.load(Ordering::Relaxed) as i32);
                if down && !prev_down {
                    shared.running.fetch_xor(true, Ordering::Relaxed);
                }
                prev_down = down;
            }

            thread::sleep(Duration::from_millis(8));
        }
    });
}

/// Click loop. Instead of busy-waiting for every single click (which pins a CPU core
/// at high CPS), it sleeps ~1 ms at a time, works out how many clicks are "owed" from
/// the elapsed time, and sends them all in one SendInput call.
fn spawn_click_thread(shared: Arc<Shared>) {
    thread::spawn(move || {
        // Ask Windows for 1 ms timer resolution so sleeps are short and precise.
        unsafe { timeBeginPeriod(1) };

        let left = click_buffer(MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP);
        let right = click_buffer(MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP);

        let mut was_running = false;
        let mut last = Instant::now();
        let mut debt = 0.0_f64; // fractional clicks owed

        loop {
            if !shared.running.load(Ordering::Relaxed) {
                was_running = false;
                thread::sleep(Duration::from_millis(10));
                continue;
            }

            let now = Instant::now();
            if !was_running {
                was_running = true;
                last = now;
                debt = 1.0; // first click goes out immediately
            }

            let cps = f64::from(shared.cps.load(Ordering::Relaxed).clamp(MIN_CPS, MAX_CPS));
            debt = (debt + now.duration_since(last).as_secs_f64() * cps).min(MAX_BATCH as f64);
            last = now;

            let due = debt as usize;
            if due > 0 {
                let buffer = match MouseBtn::from_u8(shared.button.load(Ordering::Relaxed)) {
                    MouseBtn::Left => &left,
                    MouseBtn::Right => &right,
                };
                let sent = send_clicks(buffer, due);
                shared.clicks_sent.fetch_add(sent as u64, Ordering::Relaxed);
                debt -= due as f64;
            }

            // Sleep until the next click is due, but never less than 1 ms (no spinning)
            // and never more than 10 ms (so stop / speed changes apply quickly).
            let wait = ((1.0 - debt) / cps).clamp(0.001, 0.010);
            thread::sleep(Duration::from_secs_f64(wait));
        }
    });
}

// ────────────────────────────── Colour helpers ──────────────────────────────

type Rgb = [u8; 3];

const WHITE: Rgb = [255, 255, 255];
const BLACK: Rgb = [0, 0, 0];
const BLUE: Rgb = [59, 130, 246];
const CYAN: Rgb = [34, 211, 238];
const VIOLET: Rgb = [139, 92, 246];
const PINK: Rgb = [236, 72, 153];
const GREEN: Rgb = [74, 222, 128];
const START_BLUE: Rgb = [37, 99, 235];
const STOP_RED: Rgb = [220, 38, 38];
const TEXT: Rgb = [226, 232, 240];
const MUTED: Rgb = [148, 163, 184];

fn rgba(c: Rgb, alpha: f32) -> Color32 {
    Color32::from_rgba_unmultiplied(c[0], c[1], c[2], (alpha.clamp(0.0, 1.0) * 255.0).round() as u8)
}

fn solid(c: Rgb) -> Color32 {
    Color32::from_rgb(c[0], c[1], c[2])
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

fn lerp_rgb(a: Rgb, b: Rgb, t: f32) -> Rgb {
    [
        lerp(a[0] as f32, b[0] as f32, t).round() as u8,
        lerp(a[1] as f32, b[1] as f32, t).round() as u8,
        lerp(a[2] as f32, b[2] as f32, t).round() as u8,
    ]
}

// ───────────────────────────── Glass drawing kit ────────────────────────────
// egui can't blur what's behind a widget, so the "frosted" look is faked: soft colour
// orbs drift in the background, and translucent cards with light edges sit on top.

/// Soft round glow: strongest in the middle, fading smoothly (gaussian-like) to nothing.
fn radial_glow(center: Pos2, radius: f32, rgb: Rgb, strength: f32) -> Shape {
    const SEGMENTS: usize = 48;
    const RINGS: usize = 8;
    // Gaussian falloff, remapped so it reaches exactly 0 at the outer edge.
    let falloff = |f: f32| {
        let edge = (-3.0_f32).exp();
        ((-3.0 * f * f).exp() - edge) / (1.0 - edge)
    };

    let mut mesh = Mesh::default();
    mesh.colored_vertex(center, rgba(rgb, strength));
    for ring in 1..=RINGS {
        let fraction = ring as f32 / RINGS as f32;
        let color = rgba(rgb, strength * falloff(fraction));
        for s in 0..SEGMENTS {
            let angle = s as f32 / SEGMENTS as f32 * TAU;
            mesh.colored_vertex(center + Vec2::angled(angle) * (radius * fraction), color);
        }
    }
    for s in 0..SEGMENTS {
        let next = (s + 1) % SEGMENTS;
        mesh.add_triangle(0, (1 + s) as u32, (1 + next) as u32);
        for r in 0..RINGS - 1 {
            let a = (1 + r * SEGMENTS + s) as u32;
            let b = (1 + r * SEGMENTS + next) as u32;
            let c = (1 + (r + 1) * SEGMENTS + s) as u32;
            let d = (1 + (r + 1) * SEGMENTS + next) as u32;
            mesh.add_triangle(a, c, b);
            mesh.add_triangle(b, c, d);
        }
    }
    Shape::mesh(mesh)
}

fn vertical_gradient(rect: Rect, top: Color32, bottom: Color32) -> Shape {
    let mut mesh = Mesh::default();
    mesh.colored_vertex(rect.left_top(), top);
    mesh.colored_vertex(rect.right_top(), top);
    mesh.colored_vertex(rect.right_bottom(), bottom);
    mesh.colored_vertex(rect.left_bottom(), bottom);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    Shape::mesh(mesh)
}

/// Light reflection on the upper half of a glass surface. It fades out vertically AND
/// horizontally, so it never shows hard edges or pokes out of the rounded corners.
fn sheen(rect: Rect, rounding: f32, alpha: f32) -> Shape {
    let x0 = rect.left() + rounding * 0.5;
    let x1 = rect.right() - rounding * 0.5;
    let fade = rounding.max(8.0).min((x1 - x0) * 0.25);
    let xs = [x0, x0 + fade, x1 - fade, x1];
    let side = [0.0, 1.0, 1.0, 0.0];
    let top = rect.top() + 1.0;
    let bottom = rect.top() + rect.height() * 0.5;

    let mut mesh = Mesh::default();
    for i in 0..4 {
        mesh.colored_vertex(pos2(xs[i], top), rgba(WHITE, alpha * side[i]));
    }
    for i in 0..4 {
        mesh.colored_vertex(pos2(xs[i], bottom), Color32::TRANSPARENT);
    }
    for i in 0..3u32 {
        mesh.add_triangle(i, i + 1, i + 5);
        mesh.add_triangle(i, i + 5, i + 4);
    }
    Shape::mesh(mesh)
}

/// Thin white line that fades out at both ends (the "light catching the glass edge").
fn highlight_line(x0: f32, x1: f32, y: f32, alpha: f32) -> Shape {
    let mut mesh = Mesh::default();
    let xs = [x0, (x0 + x1) * 0.5, x1];
    let alphas = [0.0, alpha, 0.0];
    for row in 0..2 {
        for i in 0..3 {
            mesh.colored_vertex(pos2(xs[i], y + row as f32 * 1.2), rgba(WHITE, alphas[i]));
        }
    }
    for i in 0..2u32 {
        mesh.add_triangle(i, i + 1, i + 3);
        mesh.add_triangle(i + 1, i + 4, i + 3);
    }
    Shape::mesh(mesh)
}

/// Soft shadow / glow around a rounded rect, made of stacked translucent layers.
fn halo(rect: Rect, rounding: f32, rgb: Rgb, offset_y: f32, spread: f32, alpha: f32) -> Vec<Shape> {
    const LAYERS: usize = 8;
    if alpha <= 0.002 || spread <= 0.0 {
        return Vec::new();
    }
    let base = rect.translate(vec2(0.0, offset_y));
    (0..LAYERS)
        .rev()
        .map(|i| {
            let grow = spread * (i as f32 + 1.0) / LAYERS as f32;
            Shape::rect_filled(
                base.expand(grow),
                Rounding::same(rounding + grow),
                rgba(rgb, alpha / LAYERS as f32),
            )
        })
        .collect()
}

#[derive(Clone, Copy)]
struct Glass {
    tint: Rgb,
    /// Coloured body (0 = pure white glass).
    tint_alpha: f32,
    /// Frosted white layer.
    white_alpha: f32,
    border_alpha: f32,
    /// Light gradient across the upper half.
    sheen_alpha: f32,
}

fn glass_shapes(rect: Rect, rounding: f32, g: Glass) -> Vec<Shape> {
    let r = Rounding::same(rounding);
    let mut shapes = Vec::with_capacity(6);

    if g.tint_alpha > 0.0 {
        shapes.push(Shape::rect_filled(rect, r, rgba(g.tint, g.tint_alpha)));
    }
    shapes.push(Shape::rect_filled(rect, r, rgba(WHITE, g.white_alpha)));

    if g.sheen_alpha > 0.0 && rect.width() > rounding * 2.0 + 2.0 {
        shapes.push(sheen(rect, rounding, g.sheen_alpha));
    }

    shapes.push(Shape::rect_stroke(
        rect,
        r,
        Stroke::new(1.0, rgba(WHITE, g.border_alpha)),
    ));
    if rect.width() > rounding * 2.0 + 2.0 {
        shapes.push(highlight_line(
            rect.left() + rounding,
            rect.right() - rounding,
            rect.top() + 0.5,
            (g.border_alpha * 1.8).min(0.9),
        ));
    }
    shapes
}

// ─────────────────────────────── Glass widgets ──────────────────────────────

fn section_title(text: &str) -> RichText {
    RichText::new(text).size(13.0).strong().color(solid(TEXT))
}

/// Frosted card. It lifts and lights up on hover, with a soft light following the pointer.
fn glass_card<R>(ui: &mut Ui, id: &str, add_contents: impl FnOnce(&mut Ui) -> R) -> R {
    let ctx = ui.ctx().clone();
    let id = Id::new(("glass_card", id));

    // Reserve a slot so the background is painted *under* the content once we know its size.
    let background = ui.painter().add(Shape::Noop);

    let output = egui::Frame::none()
        .inner_margin(Margin::same(14.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add_contents(ui)
        });
    let rect = output.response.rect;

    let hovered = ui.rect_contains_pointer(rect);
    let t = ctx.animate_bool_with_time(id.with("hover"), hovered, 0.25);

    let mut shapes = halo(rect, 18.0, BLACK, 8.0, 18.0 + 6.0 * t, 0.20 + 0.10 * t);
    shapes.extend(glass_shapes(
        rect,
        18.0,
        Glass {
            tint: BLUE,
            tint_alpha: 0.0,
            white_alpha: lerp(0.008, 0.016, t),
            border_alpha: lerp(0.06, 0.11, t),
            sheen_alpha: lerp(0.010, 0.020, t),
        },
    ));
    ui.painter().set(background, Shape::Vec(shapes));

    // Specular light that glides after the cursor.
    let target = if hovered {
        ctx.pointer_hover_pos().unwrap_or_else(|| rect.center())
    } else {
        rect.center()
    };
    let lx = ctx.animate_value_with_time(id.with("lx"), target.x, 0.12);
    let ly = ctx.animate_value_with_time(id.with("ly"), target.y, 0.12);
    if t > 0.01 {
        ui.painter_at(rect.shrink(2.0))
            .add(radial_glow(pos2(lx, ly), 110.0, WHITE, 0.03 * t));
    }

    output.inner
}

/// Glass button: glows on hover, squishes on press, ripple on click.
fn glass_button(
    ui: &mut Ui,
    label: &str,
    size: Vec2,
    tint: Rgb,
    tint_alpha: f32,
    font_size: f32,
) -> Response {
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    // Don't keep keyboard focus: Space/Enter must never "click" this while binding a hotkey.
    if response.has_focus() {
        response.surrender_focus();
    }

    let ctx = ui.ctx().clone();
    let hover = ctx.animate_bool_with_time(response.id.with("hover"), response.hovered(), 0.15);
    let press = ctx.animate_bool_with_time(
        response.id.with("press"),
        response.is_pointer_button_down_on(),
        0.08,
    );
    let now = ctx.input(|i| i.time);
    let ripple_id = response.id.with("ripple");

    if response.hovered() && ctx.input(|i| i.pointer.primary_pressed()) {
        let origin = response.interact_pointer_pos().unwrap_or_else(|| rect.center());
        ctx.data_mut(|d| d.insert_temp(ripple_id, (origin.x, origin.y, now)));
    }

    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let body = rect.shrink(1.5 * press);
        let rounding = (body.height() * 0.5).min(14.0);
        let tinted = tint_alpha > 0.0;

        if tinted {
            painter.extend(halo(
                body,
                rounding,
                tint,
                3.0,
                10.0 + 12.0 * hover,
                0.010 + 0.020 * hover,
            ));
        }
        painter.extend(glass_shapes(
            body,
            rounding,
            Glass {
                tint,
                tint_alpha: tint_alpha * (1.0 - 0.10 * press),
                white_alpha: if tinted { 0.005 + 0.01 * hover } else { 0.012 + 0.02 * hover },
                border_alpha: if tinted { 0.11 + 0.08 * hover } else { 0.07 + 0.08 * hover },
                sheen_alpha: if tinted { 0.015 } else { 0.012 + 0.01 * hover },
            },
        ));

        // Click ripple
        if let Some((x, y, t0)) = ctx.data(|d| d.get_temp::<(f32, f32, f64)>(ripple_id)) {
            let k = ((now - t0) as f32 / 0.55).clamp(0.0, 1.0);
            if k < 1.0 {
                let eased = 1.0 - (1.0 - k).powi(3);
                let radius = 6.0 + body.width().max(body.height()) * 0.6 * eased;
                painter.with_clip_rect(body.shrink(rounding * 0.3)).circle_filled(
                    pos2(x, y),
                    radius,
                    rgba(WHITE, 0.14 * (1.0 - k)),
                );
                ctx.request_repaint();
            }
        }

        let text_color = if tinted { Color32::WHITE } else { solid(lerp_rgb(TEXT, WHITE, hover)) };
        painter.text(
            body.center(),
            Align2::CENTER_CENTER,
            label,
            FontId::proportional(font_size),
            text_color,
        );
    }
    response
}

/// Glass slider with a glowing bead. Edits `value` in place.
fn glass_slider(ui: &mut Ui, id: &str, value: &mut u32, min: u32, max: u32, width: f32) {
    const HEIGHT: f32 = 28.0;
    const PAD: f32 = 12.0; // keeps the bead inside the widget at both ends

    let ctx = ui.ctx().clone();
    let id = Id::new(("glass_slider", id));
    let (rect, response) = ui.allocate_exact_size(vec2(width, HEIGHT), Sense::click_and_drag());
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);

    let track_left = rect.left() + PAD;
    let track_right = rect.right() - PAD;
    let span = (track_right - track_left).max(1.0);

    if response.is_pointer_button_down_on() || response.clicked() {
        if let Some(pos) = response.interact_pointer_pos() {
            let t = ((pos.x - track_left) / span).clamp(0.0, 1.0);
            *value = (min as f32 + t * (max - min) as f32).round() as u32;
        }
    }

    let current = (*value).clamp(min, max);
    let target_t = (current - min) as f32 / (max - min) as f32;
    let t = ctx.animate_value_with_time(id.with("t"), target_t, 0.07);
    let hover = ctx.animate_bool_with_time(
        id.with("hover"),
        response.hovered() || response.dragged(),
        0.15,
    );
    let grab =
        ctx.animate_bool_with_time(id.with("grab"), response.is_pointer_button_down_on(), 0.10);

    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let cy = rect.center().y;
        let thumb_x = track_left + span * t;

        // Groove
        let groove = Rect::from_min_max(
            pos2(track_left - 4.0, cy - 3.5),
            pos2(track_right + 4.0, cy + 3.5),
        );
        painter.rect_filled(groove, 4.0, rgba(WHITE, 0.10));
        painter.rect_stroke(groove, 4.0, Stroke::new(1.0, rgba(WHITE, 0.10)));

        // Filled part, with a glow that grows on hover
        let filled = Rect::from_min_max(groove.min, pos2(thumb_x.max(groove.left() + 2.0), groove.max.y));
        painter.extend(halo(filled, 3.5, BLUE, 0.0, 4.0 * (0.4 + 0.6 * hover), 0.04));
        painter.rect_filled(filled, 4.0, rgba(lerp_rgb(BLUE, CYAN, t), 0.50));

        // Glass bead
        let centre = pos2(thumb_x, cy);
        painter.add(radial_glow(centre, 26.0, BLUE, 0.04 * (0.35 + 0.65 * hover)));
        let r = 9.0 + 2.0 * hover + 1.5 * grab;
        painter.circle_filled(centre, r, rgba([200, 225, 255], 0.05));
        painter.circle_stroke(centre, r, Stroke::new(1.6, rgba(WHITE, 0.45)));
        painter.circle_filled(
            centre + vec2(-r * 0.28, -r * 0.30),
            r * 0.22,
            rgba(WHITE, 0.40),
        );
    }
}

/// Segmented control: a glass bead slides (and stretches a little) between the options.
fn glass_segmented(ui: &mut Ui, id: &str, options: &[&str], selected: usize) -> Option<usize> {
    const SEG_W: f32 = 112.0;
    const SEG_H: f32 = 34.0;
    const PAD: f32 = 3.0;

    let ctx = ui.ctx().clone();
    let id = Id::new(("glass_segmented", id));
    let size = vec2(SEG_W * options.len() as f32 + PAD * 2.0, SEG_H + PAD * 2.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());

    let mut clicked = None;
    let mut segments = Vec::with_capacity(options.len());
    for i in 0..options.len() {
        let seg = Rect::from_min_size(
            pos2(rect.left() + PAD + i as f32 * SEG_W, rect.top() + PAD),
            vec2(SEG_W, SEG_H),
        );
        let response = ui
            .interact(seg, id.with(i), Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        if response.clicked() {
            clicked = Some(i);
        }
        let hover = ctx.animate_bool_with_time(id.with(("hover", i)), response.hovered(), 0.15);
        segments.push((seg, hover));
    }

    let pos = ctx.animate_value_with_time(id.with("pos"), selected as f32, 0.30);
    let travel = (pos - selected as f32).abs().clamp(0.0, 1.0);
    let wobble = 4.0 * travel * (1.0 - travel); // 0 at rest, 1 mid-travel

    let painter = ui.painter();
    painter.extend(glass_shapes(
        rect,
        rect.height() * 0.5,
        Glass {
            tint: BLUE,
            tint_alpha: 0.0,
            white_alpha: 0.045,
            border_alpha: 0.12,
            sheen_alpha: 0.0,
        },
    ));

    let thumb = Rect::from_center_size(
        pos2(rect.left() + PAD + (pos + 0.5) * SEG_W, rect.center().y),
        vec2(SEG_W + 18.0 * wobble, SEG_H - 4.0 * wobble),
    );
    painter.extend(halo(thumb, thumb.height() * 0.5, BLUE, 2.0, 4.0, 0.02));
    painter.extend(glass_shapes(
        thumb,
        thumb.height() * 0.5,
        Glass {
            tint: BLUE,
            tint_alpha: 0.14,
            white_alpha: 0.005,
            border_alpha: 0.18,
            sheen_alpha: 0.015,
        },
    ));

    for (i, &(seg, hover)) in segments.iter().enumerate() {
        let active = (1.0 - (pos - i as f32).abs()).clamp(0.0, 1.0);
        let idle_hover = hover * (1.0 - active);
        if idle_hover > 0.01 {
            painter.rect_filled(
                seg.shrink(1.0),
                seg.height() * 0.5,
                rgba(WHITE, 0.06 * idle_hover),
            );
        }
        let color = solid(lerp_rgb(MUTED, WHITE, active.max(hover * 0.7)));
        painter.text(
            seg.center(),
            Align2::CENTER_CENTER,
            options[i],
            FontId::proportional(13.5),
            color,
        );
    }
    clicked
}

fn status_badge(ui: &mut Ui, running: bool, run_t: f32) {
    let width = lerp(86.0, 112.0, run_t);
    let (rect, _) = ui.allocate_exact_size(vec2(width, 30.0), Sense::hover());
    let time = ui.input(|i| i.time) as f32;
    let painter = ui.painter();

    painter.extend(halo(rect, 15.0, GREEN, 0.0, 12.0, 0.02 * run_t));
    painter.extend(glass_shapes(
        rect,
        15.0,
        Glass {
            tint: GREEN,
            tint_alpha: 0.04 * run_t,
            white_alpha: 0.015,
            border_alpha: lerp(0.10, 0.16, run_t),
            sheen_alpha: 0.02,
        },
    ));

    let dot = pos2(rect.left() + 17.0, rect.center().y);
    if running {
        let phase = (time * 1.3).fract();
        painter.circle_stroke(
            dot,
            4.0 + 7.0 * phase,
            Stroke::new(1.5, rgba(GREEN, 0.30 * (1.0 - phase))),
        );
    }
    painter.circle_filled(dot, 4.0, solid(lerp_rgb(MUTED, [60, 150, 95], run_t)));

    let (text, color) = if running {
        ("RUNNING", Color32::from_rgb(100, 175, 130))
    } else {
        ("IDLE", solid(MUTED))
    };
    painter.text(
        pos2(rect.left() + 30.0, rect.center().y),
        Align2::LEFT_CENTER,
        text,
        FontId::proportional(12.0),
        color,
    );
}

/// Glass "key cap" showing the current hotkey. Pulses while waiting for a new key.
fn keycap(ui: &mut Ui, text: &str, capturing: bool) {
    let (rect, _) = ui.allocate_exact_size(vec2(104.0, 34.0), Sense::hover());
    let time = ui.input(|i| i.time) as f32;
    let pulse = if capturing { 0.5 + 0.5 * (time * 5.0).sin() } else { 0.0 };
    let painter = ui.painter();

    painter.extend(halo(rect, 10.0, BLACK, 3.0, 4.0, 0.35));
    if capturing {
        painter.extend(halo(rect, 10.0, BLUE, 0.0, 12.0, 0.35 * pulse));
    }
    painter.extend(glass_shapes(
        rect,
        10.0,
        Glass {
            tint: BLUE,
            tint_alpha: 0.22 * pulse,
            white_alpha: 0.09,
            border_alpha: 0.20 + 0.45 * pulse,
            sheen_alpha: 0.13,
        },
    ));
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        text,
        FontId::proportional(13.5),
        Color32::WHITE,
    );
}

fn paint_background(painter: &Painter, rect: Rect, time: f32, run_t: f32) {
    painter.add(vertical_gradient(
        rect,
        Color32::from_rgb(5, 6, 12),
        Color32::from_rgb(9, 7, 18),
    ));

    // Slowly drifting colour orbs: what the glass cards seem to "refract".
    // (x, y as fractions of the window, drift amount, speed, phase, colour, radius, strength)
    let accent = lerp_rgb(BLUE, GREEN, run_t);
    let orbs: [(f32, f32, f32, f32, f32, Rgb, f32, f32); 4] = [
        (0.15, 0.10, 0.10, 0.25, 0.0, accent, 0.26, 0.020),
        (0.90, 0.35, 0.08, 0.19, 2.0, VIOLET, 0.24, 0.018),
        (0.20, 0.80, 0.12, 0.22, 4.0, CYAN, 0.22, 0.012),
        (0.85, 0.95, 0.09, 0.17, 1.0, PINK, 0.20, 0.010),
    ];
    let size = rect.width().max(rect.height());
    for (fx, fy, drift, speed, phase, color, radius, strength) in orbs {
        let t = time * speed + phase;
        let cx = rect.left() + rect.width() * (fx + drift * t.sin());
        let cy = rect.top() + rect.height() * (fy + drift * (t * 1.3).cos());
        painter.add(radial_glow(pos2(cx, cy), size * radius, color, strength));
    }
}

fn format_count(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(' ');
        }
        out.push(ch);
    }
    out
}

fn glass_widget_visuals(v: &mut egui::style::WidgetVisuals, fill_alpha: u8, stroke_alpha: u8) {
    v.bg_fill = Color32::from_rgba_unmultiplied(255, 255, 255, fill_alpha);
    v.weak_bg_fill = Color32::from_rgba_unmultiplied(255, 255, 255, fill_alpha);
    v.bg_stroke = Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, stroke_alpha));
    v.fg_stroke = Stroke::new(1.0, solid(TEXT));
    v.rounding = Rounding::same(8.0);
}

fn apply_glass_style(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = Color32::TRANSPARENT;
    visuals.window_fill = Color32::from_rgb(15, 17, 23);
    visuals.extreme_bg_color = Color32::from_rgba_unmultiplied(8, 10, 20, 210);
    visuals.selection.bg_fill = Color32::from_rgba_unmultiplied(59, 130, 246, 140);
    visuals.selection.stroke = Stroke::new(1.0, Color32::WHITE);

    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, solid(TEXT));
    glass_widget_visuals(&mut visuals.widgets.inactive, 8, 26);
    glass_widget_visuals(&mut visuals.widgets.hovered, 18, 60);
    glass_widget_visuals(&mut visuals.widgets.active, 30, 100);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, Color32::WHITE);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0, Color32::WHITE);
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, Color32::from_rgb(96, 165, 250));

    ctx.set_visuals(visuals);
}

// ─────────────────────────────────── App ────────────────────────────────────

struct AutoClickerApp {
    shared: Arc<Shared>,
    cps_input: u32,
    button_ui: MouseBtn,
    window_height: f32,
    // Live "clicks per second" readout
    rate: f32,
    rate_at: Instant,
    rate_total: u64,
}

impl AutoClickerApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        apply_glass_style(&cc.egui_ctx);

        // Restore the settings saved at the last exit.
        let stored = |key: &str| -> Option<u32> {
            cc.storage
                .and_then(|s| s.get_string(key))
                .and_then(|v| v.parse().ok())
        };
        let cps = stored("cps").unwrap_or(DEFAULT_CPS).clamp(MIN_CPS, MAX_CPS);
        let button = if stored("button") == Some(1) {
            MouseBtn::Right
        } else {
            MouseBtn::Left
        };
        let hotkey = stored("hotkey")
            .filter(|&vk| is_bindable(vk as i32))
            .unwrap_or(VK_F6);

        let shared = Arc::new(Shared {
            running: AtomicBool::new(false),
            capturing: AtomicBool::new(false),
            cps: AtomicU32::new(cps),
            button: AtomicU8::new(button as u8),
            hotkey: AtomicU32::new(hotkey),
            clicks_sent: AtomicU64::new(0),
        });

        spawn_hotkey_thread(Arc::clone(&shared));
        spawn_click_thread(Arc::clone(&shared));

        Self {
            shared,
            cps_input: cps,
            button_ui: button,
            window_height: INITIAL_HEIGHT,
            rate: 0.0,
            rate_at: Instant::now(),
            rate_total: 0,
        }
    }

    fn update_rate(&mut self, total: u64, running: bool) {
        let elapsed = self.rate_at.elapsed().as_secs_f32();
        if elapsed >= 0.4 {
            let delta = total.saturating_sub(self.rate_total) as f32;
            self.rate = if running { delta / elapsed } else { 0.0 };
            self.rate_at = Instant::now();
            self.rate_total = total;
        }
    }

    fn header(&self, ui: &mut Ui, running: bool, run_t: f32) {
        let hotkey_name = vk_name(self.shared.hotkey.load(Ordering::Relaxed));
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(
                    RichText::new("OP AutoClicker")
                        .size(22.0)
                        .strong()
                        .color(Color32::WHITE),
                );
                ui.label(
                    RichText::new(format!("Win32 SendInput • Hotkey: {hotkey_name}"))
                        .size(12.0)
                        .color(solid(MUTED)),
                );
            });
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                status_badge(ui, running, run_t);
            });
        });
    }

    fn speed_card(&mut self, ui: &mut Ui) {
        glass_card(ui, "speed", |ui| {
            ui.label(section_title("Click Speed (CPS)"));
            ui.add_space(8.0);

            ui.horizontal(|ui| {
                let box_width = 100.0;
                let slider_width =
                    (ui.available_width() - box_width - ui.spacing().item_spacing.x).max(80.0);
                glass_slider(ui, "cps", &mut self.cps_input, MIN_CPS, MAX_CPS, slider_width);
                ui.add_sized(
                    [box_width, 28.0],
                    egui::DragValue::new(&mut self.cps_input)
                        .speed(1.0)
                        .suffix(" CPS"),
                );
            });
            self.cps_input = self.cps_input.clamp(MIN_CPS, MAX_CPS);
            self.shared.cps.store(self.cps_input, Ordering::Relaxed);

            ui.add_space(10.0);
            ui.label(section_title("Mouse Button"));
            ui.add_space(8.0);

            if let Some(i) = glass_segmented(
                ui,
                "mouse_button",
                &["Left Click", "Right Click"],
                self.button_ui as usize,
            ) {
                self.button_ui = if i == 1 { MouseBtn::Right } else { MouseBtn::Left };
            }
            self.shared.button.store(self.button_ui as u8, Ordering::Relaxed);
        });
    }

    fn hotkey_card(&mut self, ui: &mut Ui) {
        let capturing = self.shared.capturing.load(Ordering::Acquire);
        let key_label = if capturing {
            "…".to_string()
        } else {
            vk_name(self.shared.hotkey.load(Ordering::Relaxed))
        };

        glass_card(ui, "hotkey", |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(section_title("Hotkey"));
                    let (hint, color) = if capturing {
                        ("Press a key… (Esc: cancel)", Color32::from_rgb(147, 197, 253))
                    } else {
                        ("Works even inside games", solid(MUTED))
                    };
                    ui.label(RichText::new(hint).size(11.5).color(color));
                });

                ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                    let button_label = if capturing { "Cancel" } else { "Change" };
                    if glass_button(ui, button_label, vec2(76.0, 34.0), BLUE, 0.0, 13.0).clicked() {
                        self.shared.capturing.store(!capturing, Ordering::Release);
                    }
                    keycap(ui, &key_label, capturing);
                });
            });
        });
    }

    fn control_card(&mut self, ui: &mut Ui, running: bool, run_t: f32, total_clicks: u64) {
        let hotkey_name = vk_name(self.shared.hotkey.load(Ordering::Relaxed));

        glass_card(ui, "control", |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new("Total Clicks Sent")
                            .size(12.0)
                            .color(solid(MUTED)),
                    );
                    ui.label(
                        RichText::new(format_count(total_clicks))
                            .size(24.0)
                            .strong()
                            .color(Color32::WHITE),
                    );
                });

                ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                    if glass_button(ui, "Reset", vec2(70.0, 32.0), BLUE, 0.0, 12.0).clicked() {
                        self.shared.clicks_sent.store(0, Ordering::Relaxed);
                    }
                    let (text, color) = if running {
                        (
                            format!("{:.0} clicks/s", self.rate),
                            Color32::from_rgb(134, 239, 172),
                        )
                    } else {
                        ("0 clicks/s".to_owned(), solid(MUTED))
                    };
                    ui.label(RichText::new(text).size(12.0).color(color));
                });
            });

            ui.add_space(10.0);

            let tint = lerp_rgb(START_BLUE, STOP_RED, run_t);
            let label = if running {
                format!("STOP  ({hotkey_name})")
            } else {
                format!("START  ({hotkey_name})")
            };
            let width = ui.available_width();
            if glass_button(ui, &label, vec2(width, 42.0), tint, 0.16, 15.0).clicked() {
                self.shared.running.fetch_xor(true, Ordering::Relaxed);
            }
        });
    }
}

impl eframe::App for AutoClickerApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Smooth animations while visible; relax when the user is in another window (the game).
        let focused = ctx.input(|i| i.viewport().focused.unwrap_or(true));
        ctx.request_repaint_after(Duration::from_millis(if focused { 33 } else { 150 }));

        let running = self.shared.running.load(Ordering::Relaxed);
        let total_clicks = self.shared.clicks_sent.load(Ordering::Relaxed);
        self.update_rate(total_clicks, running);

        let time = ctx.input(|i| i.time) as f32;
        let run_t = ctx.animate_bool_with_time(Id::new("running"), running, 0.6);

        // Background goes in first so everything else is painted over it.
        let screen = ctx.screen_rect();
        paint_background(
            &ctx.layer_painter(egui::LayerId::background()).with_clip_rect(screen),
            screen,
            time,
            run_t,
        );

        egui::CentralPanel::default()
            .frame(egui::Frame::none().inner_margin(Margin::same(WINDOW_MARGIN)))
            .show(ctx, |ui| {
                self.header(ui, running, run_t);
                ui.add_space(12.0);
                self.speed_card(ui);
                ui.add_space(10.0);
                self.hotkey_card(ui);
                ui.add_space(10.0);
                self.control_card(ui, running, run_t, total_clicks);

                // Fit the window height to the content (nothing gets cut off).
                let wanted = (ui.min_rect().bottom() + WINDOW_MARGIN).ceil().min(MAX_HEIGHT);
                if (wanted - self.window_height).abs() > 1.0 {
                    self.window_height = wanted;
                    ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(vec2(
                        WINDOW_WIDTH,
                        wanted,
                    )));
                }
            });
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        storage.set_string("cps", self.cps_input.to_string());
        storage.set_string("button", (self.button_ui as u8).to_string());
        storage.set_string(
            "hotkey",
            self.shared.hotkey.load(Ordering::Relaxed).to_string(),
        );
    }
}

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([WINDOW_WIDTH, INITIAL_HEIGHT])
            .with_resizable(false)
            .with_icon(egui::IconData {
                rgba: include_bytes!("../icon.rgba").to_vec(),
                width: 256,
                height: 256,
            }),
        // Don't restore an old (possibly oversized) window size from a previous run.
        persist_window: false,
        ..Default::default()
    };

    eframe::run_native(
        "OP AutoClicker",
        options,
        Box::new(|cc| Ok(Box::new(AutoClickerApp::new(cc)))),
    )
}
