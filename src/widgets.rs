//! Interactive widgets, a port of AES_Lacrima's `WidgetControl` chrome
//! (move/resize in edit mode, marching-ants border, context menu) with
//! two contents: the `ClockCompositionControl` clock and the
//! `PlayerCompositionControl` turntable — a vinyl disc that spins the
//! active cover inside a circular progress ring (which doubles as a
//! seek bar), with a tonearm that toggles play/pause. The disc's
//! geometry is also exported as the ShaderToy `u_disc` occluder
//! (`ShaderDiscOccluderSync`).

use eframe::egui::{
    self, epaint, Color32, CornerRadius, CursorIcon, FontFamily, FontId, Pos2, Rect,
    Response, Sense, Stroke, Vec2,
};
use std::time::{Duration, Instant};

mod shader;
pub use shader::ShaderWidget;

pub const SEGOE_LIGHT_FAMILY: &str = "SegoeLight";

const EDIT_MARGIN: f32 = 8.0;
const GRIP_SIZE: f32 = 16.0;

// Clock widget defaults (virtual units): 250x250 at the content's
// top-left — Lacrima's ClockWidth/Height=250, Left/Top=NaN (=> 0,0).
const CLOCK_DEFAULT_SIZE: Vec2 = Vec2::new(250.0, 250.0);
const CLOCK_MIN: Vec2 = Vec2::new(90.0, 70.0);
const PLAYER_MIN: Vec2 = Vec2::new(140.0, 140.0);

fn clock_default(content: Rect, _frame: Rect, s: f32) -> Rect {
    let k = (content.height()/970.).min(content.width()/1180.).clamp(s*0.55,s*1.38);
    Rect::from_min_size(content.min, CLOCK_DEFAULT_SIZE * k)
}

// Leave room for the halo, metadata and dock. The shader occluder follows the disc.
fn player_default(content: Rect, _frame: Rect, _s: f32) -> Rect {
    let diameter = (content.height() * 0.506).min(content.width() * 0.60);
    let size = Vec2::new(1.25, 1.15) * diameter;
    let d = disc_layout(Rect::from_min_size(Pos2::ZERO, size));
    // Leave the upper half of the extra caption space clear of the record.
    let center = content.center_top() + Vec2::Y * content.height() * 0.31;
    Rect::from_min_size(center - d.center.to_vec2(), size)
}

fn widget_bounds(content: Rect) -> Rect {
    let margin = EDIT_MARGIN.min(content.size().min_elem() * 0.2);
    content.shrink(margin)
}

/// Only migrate the legacy centered disc and full-width caption at startup.
/// Reset geometry, never visibility, and leave individually arranged pairs alone.
pub fn upgrade_home_layout(clock: &mut WidgetFrame, disc: &mut WidgetFrame, info: &mut PlayerInfoWidget, canvas: [f32; 2]) {
    if canvas[0] > 0. && canvas[1] > 0.
        && disc.anchor.is_some_and(|a| (a - Vec2::splat(0.5)).length() < 0.001)
        && info.anchor.is_some_and(|a| (a.x - 0.5).abs() < 0.001
            && ((1. - a.y)*canvas[1] - info.saved_size().y*0.5 - 160.).abs() < 4.)
        && info.preferred.x >= canvas[0] * 0.97
    {
        disc.anchor = None;
        info.anchor = None;
        if clock.anchor.is_some_and(|a| a.x < 0.15 && a.y < 0.21)
            && (clock.preferred - CLOCK_DEFAULT_SIZE).length() < 0.1 {
            clock.anchor = None;
        }
    }
}

/// Use one scale for the three widgets. The menu and title bar keep their own scale.
pub fn layout(
    widgets: [&mut WidgetFrame; 3],
    canvas: &mut [f32; 2],
    frame: Rect,
    content: Rect,
    dock: f32,
    s: f32,
) -> (Rect, f32) {
    let mut area = content;
    let reserve = (dock * s).min(content.height() * 0.65);
    area.max.y -= reserve;
    let window = frame.size() / s;
    if widgets.iter().all(|w| w.anchor.is_none()) {
        *canvas = window.into();
    }
    let mut design = Vec2::from(*canvas);
    if design.min_elem() <= 0.0 {
        // Older settings store sizes and focus fractions only. Infer the
        // smallest canvas that could have held those widgets at full size.
        design = Vec2::ZERO;
        for w in widgets.iter() {
            let Some(f) = w.anchor else { continue };
            if !w.visible || f.min_elem() <= 0.0 || f.max_elem() >= 1.0 {
                continue;
            }
            let r = w.rect_at_focus(Pos2::ZERO, w.preferred);
            let before = Vec2::new(0.0, (content.top() - frame.top()) / s) - r.min.to_vec2();
            let after = r.max.to_vec2() + Vec2::new(0.0, dock);
            design = design.max(before / f).max(after / (Vec2::splat(1.0) - f));
        }
        if design.min_elem() <= 0.0 {
            design = window;
        } else {
            // The edit handles sit just outside the widget rectangles.
            design.x += 2.0 * EDIT_MARGIN / s;
        }
        *canvas = design.into();
    }
    let bars = (frame.height() - area.height()) / s;
    // Reserve room below the center of the canvas for the track information
    // as the fixed dock approaches it.
    let bottom = (reserve + EDIT_MARGIN) / s;
    let below_center = (window.y * 0.5 - bottom).max((window.y - bars) * 0.25);
    let width = widget_bounds(area).width() / s;
    let ratio = (width / (design.x - 2.0 * EDIT_MARGIN / s).max(1.0))
        .min((window.y - bars) / (design.y - bars).max(1.0))
        .min(below_center / (design.y * 0.5 - bottom).max(1.0))
        .clamp(0.01, 1.0);
    let scale = s * ratio;
    for w in widgets {
        if w.anchor.is_none() {
            w.reset(content, frame, s);
        }
        w.begin(area, frame, scale);
    }
    (area, scale)
}

fn fit_inside(rect: Rect, bounds: Rect) -> Rect {
    let (w, h) = (rect.width(), rect.height());
    let x = if w <= bounds.width() {
        rect.min.x.clamp(bounds.min.x, bounds.max.x - w)
    } else {
        bounds.min.x
    };
    let y = if h <= bounds.height() {
        rect.min.y.clamp(bounds.min.y, bounds.max.y - h)
    } else {
        bounds.min.y
    };
    Rect::from_min_size(Pos2::new(x, y), rect.size())
}

fn clamp_inside(rect: Rect, bounds: Rect) -> Rect {
    let mut r = rect;
    if r.width() > bounds.width() {
        r.min.x = bounds.min.x;
        r.max.x = bounds.max.x;
    } else {
        if r.min.x < bounds.min.x {
            r = r.translate(Vec2::new(bounds.min.x - r.min.x, 0.0));
        }
        if r.max.x > bounds.max.x {
            r = r.translate(Vec2::new(bounds.max.x - r.max.x, 0.0));
        }
    }
    if r.height() > bounds.height() {
        r.min.y = bounds.min.y;
        r.max.y = bounds.max.y;
    } else {
        if r.min.y < bounds.min.y {
            r = r.translate(Vec2::new(0.0, bounds.min.y - r.min.y));
        }
        if r.max.y > bounds.max.y {
            r = r.translate(Vec2::new(0.0, bounds.max.y - r.max.y));
        }
    }
    r
}

/// Shared `WidgetControl` chrome: rect init/restore, proportional
/// re-anchoring on scale/content resize, edit-mode move/resize handles.
pub struct WidgetFrame {
    pub rect: Rect,
    pub visible: bool,
    /// True while the user is moving/resizing the widget.
    pub dragging: bool,
    /// Canonical placement — the widget's FOCUS point as a fraction
    /// of the whole window, captured once and re-evaluated every
    /// frame, so the layout always looks the same at any window size
    /// and transient sizes can't corrupt the position incrementally.
    anchor: Option<Vec2>,
    /// The point the anchor tracks: rect center by default, but the
    /// turntable's focus is its DISC center — the rect includes the
    /// tonearm jutting right, so anchoring the rect center would
    /// drift the disc off the window center as it widens.
    focus: fn(Rect) -> Pos2,
    preferred: Vec2,
    /// Rect at drag start — `drag_delta` applies to this snapshot, not
    /// the live rect (which would compound the delta every frame).
    drag_from: Option<Rect>,
    default_rect: fn(Rect, Rect, f32) -> Rect,
    min_size: Vec2,
    id: &'static str,
}

/// Per-frame widget result: `ended` fires when a move/resize drag
/// finished (save trigger); `menu_resp` is the move hit-area so the
/// caller can attach the shared widget context menu (it can't be
/// built inside `ui` — the closure needs sibling widgets).
#[derive(Default)]
pub struct WidgetOut {
    pub ended: bool,
    pub menu_resp: Option<Response>,
}

impl WidgetFrame {
    fn new(
        saved: Option<(Vec2, Vec2, bool)>,
        default_rect: fn(Rect, Rect, f32) -> Rect,
        min_size: Vec2,
        id: &'static str,
        focus: fn(Rect) -> Pos2,
    ) -> Self {
        Self {
            rect: Rect::NOTHING,
            visible: saved.map(|s| s.2).unwrap_or(true),
            dragging: false,
            anchor: saved.map(|s| s.0),
            focus,
            preferred: saved.map_or(Vec2::ZERO, |v| v.1),
            drag_from: None,
            default_rect,
            min_size,
            id,
        }
    }

    pub fn reset(&mut self, content: Rect, frame: Rect, s: f32) {
        self.rect = (self.default_rect)(content, frame, s);
        self.preferred = self.rect.size() / s;
        let r = self.rect;
        self.anchor = Some(self.anchor_of(r, frame));
    }

    /// The placement intent for `r`: its focus point as a fraction of
    /// the whole window, captured once, then re-evaluated against
    /// every new geometry so the widget keeps its relative spot
    /// through any resize — centered stays centered.
    fn anchor_of(&self, r: Rect, frame: Rect) -> Vec2 {
        ((self.focus)(r) - frame.min) / frame.size()
    }

    /// The rect whose focus lands on `target` — `focus` is a pure
    /// function of rect shape, so the offset inside a same-sized rect
    /// is constant.
    fn rect_at_focus(&self, target: Pos2, size: Vec2) -> Rect {
        let f0 = (self.focus)(Rect::from_min_size(Pos2::ZERO, size));
        Rect::from_min_size(target - f0.to_vec2(), size)
    }

    /// Initialize the rect (or restore it) and re-place it as the
    /// window/scale changes. `frame` is the whole window — anchoring
    /// there (not `content`) keeps widgets at the same screen spot
    /// when the title bar collapses in fullscreen.
    fn begin(&mut self, content: Rect, frame: Rect, s: f32) {
        if self.anchor.is_none() {
            self.reset(content, frame, s);
        }
        if let (Some(anchor), false) = (self.anchor, self.dragging) {
            let bounds = widget_bounds(content);
            let target = frame.min + anchor * frame.size();
            let fit = (bounds.size() / self.preferred).min_elem().min(s);
            self.rect = fit_inside(self.rect_at_focus(target, self.preferred * fit), bounds);
        }
    }

    pub fn preferred_size(&self) -> Vec2 {
        self.preferred
    }

    /// Edit-mode chrome: marching-ants outline, move drag, resize grip.
    /// On release the anchor re-derives from the final rect so the
    /// dropped spot becomes the canonical placement.
    fn chrome(
        &mut self,
        ui: &mut egui::Ui,
        content: Rect,
        frame: Rect,
        elapsed: f32,
        s: f32,
    ) -> WidgetOut {
        let mut out = WidgetOut::default();
        let outer = self.rect.expand(EDIT_MARGIN);
        // Lacrima's focus rect: LightGray, {4,4} dashes, offset animated
        // so the dashes travel clockwise (~1px per 30ms).
        dashed_rect_stroke(
            ui.painter(),
            outer,
            8.0,
            Stroke::new(1.5, Color32::LIGHT_GRAY),
            4.0,
            4.0,
            elapsed * 33.0,
        );
        ui.ctx().request_repaint();

        let move_resp = ui.interact(
            outer,
            ui.scope_id().with((self.id, "move")),
            Sense::click_and_drag(),
        );
        if move_resp.drag_started() {
            self.drag_from = Some(self.rect);
        }
        if move_resp.dragged() {
            // NOTE: `drag_delta` is per-frame motion in egui 0.36 —
            // the cumulative press-to-now offset is `total_drag_delta`.
            let from = self.drag_from.unwrap_or(self.rect);
            let moved = from.translate(move_resp.total_drag_delta().unwrap_or_default());
            let r = fit_inside(moved, widget_bounds(content));
            if r.is_positive() {
                self.rect = r;
            }
        }
        if move_resp.drag_stopped() {
            self.drag_from = None;
            let r = self.rect;
            self.anchor = Some(self.anchor_of(r, frame));
        }
        let move_dragged = move_resp.dragged();
        out.ended = move_resp.drag_stopped();
        move_resp.clone().on_hover_cursor(CursorIcon::Move);
        out.menu_resp = Some(move_resp);

        let grip = Rect::from_min_size(
            outer.max - Vec2::splat(GRIP_SIZE),
            Vec2::splat(GRIP_SIZE),
        );
        ui.painter().rect_filled(
            grip.shrink(3.0),
            CornerRadius::same(3),
            Color32::from_white_alpha(170),
        );
        let grip_resp = ui.interact(grip, ui.scope_id().with((self.id, "resize")), Sense::drag());
        if grip_resp.drag_started() {
            self.drag_from = Some(self.rect);
        }
        if grip_resp.dragged() {
            let from = self.drag_from.unwrap_or(self.rect);
            let size = (from.size() + grip_resp.total_drag_delta().unwrap_or_default())
                .max(self.min_size * s);
            let resized = Rect::from_min_size(from.min, size);
            let r = clamp_inside(resized, widget_bounds(content));
            if r.is_positive() {
                self.rect = r;
            }
        }
        if grip_resp.drag_stopped() {
            self.preferred = self.rect.size() / s;
            self.drag_from = None;
            let r = self.rect;
            self.anchor = Some(self.anchor_of(r, frame));
        }
        let grip_dragged = grip_resp.dragged();
        out.ended = out.ended || grip_resp.drag_stopped();
        grip_resp.on_hover_cursor(CursorIcon::ResizeNwSe);
        self.dragging = move_dragged || grip_dragged;
        out
    }

    /// The persistable position: the anchor itself — the widget's
    /// center as a fraction of `frame`. Returned from intent so a
    /// clamped or transient display rect can't leak into the save.
    /// A widget that never began (e.g. the app ran only in mini mode)
    /// has a Rect::NOTHING rect — return ZERO rather than ±inf, which
    /// would serialize as `null` and corrupt the saved geometry.
    pub fn anchor_offset(&self, frame: Rect) -> Vec2 {
        match self.anchor {
            Some(f) => f,
            None if self.rect.is_finite() && self.rect.is_positive() => {
                ((self.focus)(self.rect) - frame.min) / frame.size()
            }
            None => Vec2::ZERO,
        }
    }
}

pub struct ClockWidget {
    pub frame: WidgetFrame,
    have_font: bool,
}

impl std::ops::Deref for ClockWidget {
    type Target = WidgetFrame;
    fn deref(&self) -> &WidgetFrame {
        &self.frame
    }
}

impl std::ops::DerefMut for ClockWidget {
    fn deref_mut(&mut self) -> &mut WidgetFrame {
        &mut self.frame
    }
}

impl ClockWidget {
    pub(crate) fn preview(&self, p: &egui::Painter, rect: Rect) {
        if self.visible { paint_clock(p, rect, self.have_font); }
    }

    /// `saved` is `(offset, size, visible)` from persisted settings;
    /// `offset` is relative to the content area's top-left corner.
    pub fn new(have_font: bool, saved: Option<(Vec2, Vec2, bool)>) -> Self {
        Self {
            frame: WidgetFrame::new(saved, clock_default, CLOCK_MIN, "clock", |r| r.center()),
            have_font,
        }
    }

    /// Paint the clock and, when `edit_mode` is on, its move/resize chrome.
    /// `elapsed` drives the marching-ants border animation.
    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        content: Rect,
        frame: Rect,
        edit_mode: bool,
        elapsed: f32,
        s: f32,
    ) -> WidgetOut {
        if !self.frame.visible {
            return WidgetOut::default();
        }

        paint_clock(ui.painter(), self.frame.rect, self.have_font);

        if !edit_mode {
            self.frame.dragging = false;
            return WidgetOut::default();
        }
        self.frame.chrome(ui, content, frame, elapsed, s)
    }
}

// ---------------------------------------------------------------------------
// Player info — Lacrima's `PlayerInfo` WidgetControl: a centered stack of
// title / artist / album + "position / duration" docked above the main menu.
// ---------------------------------------------------------------------------

const PLAYER_INFO_MIN: Vec2 = Vec2::new(220.0, 60.0);
// Settings store height in the original 244-unit layout. Add room for
// the two gaps without changing the saved scale of text, waveform or icons.
const INFO_HEIGHT: f32 = 284.;
const INFO_HEIGHT_RATIO: f32 = INFO_HEIGHT / 244.;

fn player_info_default(content: Rect, _frame: Rect, _s: f32) -> Rect {
    Rect::from_center_size(content.center_top() + Vec2::Y * content.height() * 0.723,
        Vec2::new(content.width() * 0.88, content.height() * 0.252 * INFO_HEIGHT_RATIO))
}

// Restore visibility independently from placement. Fresh and legacy
// layouts have no usable anchor, but may still have a visibility choice.
fn player_layout(p: &crate::settings::Player) -> Option<(Vec2, Vec2, bool)> {
    ((0.0..=1.5).contains(&p.left) && (-0.5..=1.5).contains(&p.top)
        && p.width > 4. && p.height > 4.)
        .then(|| (Vec2::new(p.left, p.top), Vec2::new(p.width, p.height), p.visible))
}

pub struct PlayerInfoWidget {
    pub frame: WidgetFrame,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum MediaControl {
    Stop,
    Previous,
    PlayPause,
    Next,
    Repeat,
}

impl std::ops::Deref for PlayerInfoWidget {
    type Target = WidgetFrame;
    fn deref(&self) -> &WidgetFrame {
        &self.frame
    }
}

impl std::ops::DerefMut for PlayerInfoWidget {
    fn deref_mut(&mut self) -> &mut WidgetFrame {
        &mut self.frame
    }
}

impl PlayerInfoWidget {
    pub fn from_settings(p: &crate::settings::Player) -> Self {
        let mut info = Self::new(player_layout(p).map(|(anchor, mut size, visible)| {
            size.y *= INFO_HEIGHT_RATIO;
            (anchor, size, visible)
        }));
        info.visible = p.visible;
        info
    }

    pub fn saved_size(&self) -> Vec2 {
        let mut size = self.preferred_size();
        size.y /= INFO_HEIGHT_RATIO;
        size
    }

    fn new(saved: Option<(Vec2, Vec2, bool)>) -> Self {
        Self {
            frame: WidgetFrame::new(
                saved,
                player_info_default,
                PLAYER_INFO_MIN,
                "player_info",
                |r| r.center(),
            ),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        content: Rect,
        frame: Rect,
        edit_mode: bool,
        elapsed: f32,
        s: f32,
        track: Option<(&str, &str, &str)>,
        position: f64,
        duration: f64,
        playing: bool,
        repeat: crate::transport::RepeatMode,
        waveform: &[f32],
        accent: Option<Color32>,
        interactive: bool,
        bar: &mut crate::waveform_bar::WaveformBar,
    ) -> (WidgetOut, Option<MediaControl>, Option<f64>) {
        use crate::transport::{self, RepeatMode};
        use MediaControl::*;
        let mut action = None;
        let mut seek = None;
        if !self.frame.visible {
            return (WidgetOut::default(), action, seek);
        }
        let rect = self.frame.rect;
        if let Some((title, artist, album)) = track {
            let k = (rect.height() / INFO_HEIGHT).min(rect.width() / 620.);
            let center = rect.center().x;
            let at = |y: f32| Pos2::new(center, rect.center().y + y * k);
            let p = ui.painter().with_clip_rect(rect);
            let subtitle = if artist.is_empty() { album.to_owned() }
                else if album.is_empty() || album.eq_ignore_ascii_case(artist) { artist.to_owned() }
                else { format!("{artist}   ·   {album}") };
            for (text, y, font, color) in [
                (title, -118., crate::carousel::oxide::bold(&p, (37.*k).round().max(1.)), Color32::WHITE),
                (subtitle.as_str(), -61., FontId::proportional((21.*k).round().max(1.)), Color32::from_gray(200)),
            ] {
                let short = crate::ellipsize(&p, text, &font, rect.width() - 10.*k);
                crate::emoji::rich_text_centered(&p, at(y), &short, &font, color);
                if short != text && !edit_mode && interactive {
                    ui.interact(Rect::from_center_size(at(y), Vec2::new(rect.width(), font.size)),
                        ui.scope_id().with(("home-title", y as i32)), Sense::hover()).on_hover_text(text);
                }
            }
            let active = interactive && !edit_mode;
            let wave = Rect::from_center_size(at(-10.), Vec2::new(rect.width().min(1080.*k), 46.*k));
            seek = bar.ui(ui, wave, waveform, accent, position, duration, false, 1., active, k * 0.96);
            let repeat_label = match repeat {
                RepeatMode::Off => "Repeat off",
                RepeatMode::All => "Repeat all",
                RepeatMode::One => "Repeat one",
            };
            for (control, offset, label) in [
                (Stop, -256., "Stop"),
                (Previous, -128., "Previous"),
                (PlayPause, 0., if playing { "Pause" } else { "Play" }),
                (Next, 128., "Next"),
                (Repeat, 256., repeat_label),
            ] {
                let c = at(89.) + Vec2::X * (offset * k);
                let side = matches!(control, Stop | Repeat);
                let size = if side { Vec2::new(92., 68.) } else { Vec2::splat(98.) };
                let hit = Rect::from_center_size(c, size * k);
                let mut scale = k;
                if active {
                    let response = ui.interact(hit, ui.scope_id().with(("home-controls", control)), Sense::click())
                        .on_hover_cursor(CursorIcon::PointingHand).on_hover_text(label);
                    if response.is_pointer_button_down_on() { scale *= 0.94; }
                    else if response.hovered() { scale *= 1.04; }
                    if response.clicked() { action = Some(control); }
                }
                let icon = |d| Rect::from_center_size(c, Vec2::splat(d * scale));
                match control {
                    Stop => transport::icon_stop(&p, icon(44.), 1.),
                    Previous => transport::icon_prev(&p, icon(44.), 1.),
                    Next => transport::icon_next(&p, icon(44.), 1.),
                    Repeat => {
                        transport::repeat_symbol(&p, icon(44.), repeat, Color32::WHITE);
                        // Keep repeat-all distinct from off without tinting the arrows.
                        if repeat == RepeatMode::All {
                            p.circle_filled(c, 3.*scale, Color32::WHITE);
                        }
                    }
                    PlayPause => {
                        // Only the soft halo may extend outside the widget.
                        crate::home_dock::play_glow(ui.painter(), icon(98.), Color32::WHITE);
                        p.circle_stroke(c, 45.*scale, Stroke::new(4.5*scale, Color32::WHITE));
                        transport::play_symbol(&p, icon(86.), playing, 1.);
                    }
                }
            }
        }
        let out = if edit_mode { self.frame.chrome(ui, content, frame, elapsed, s) }
            else { self.frame.dragging = false; WidgetOut::default() };
        (out, action, seek)
    }
}

// ---------------------------------------------------------------------------
// Turntable — `PlayerCompositionArmMetrics` + `PlayerCompositionVisualHandler`.
// ---------------------------------------------------------------------------

// These pivot angles place the needle at 94% and 52% of the disc
// radius, leaving a gap before the center label (46.5%).
const ARM_REST_DEG: f32 = 79.;
const ARM_OUTER_DEG: f32 = 95.5;
const ARM_INNER_DEG: f32 = 114.5;

fn groove_angle(state: crate::audio::PlayerState, position: f64, duration: f64) -> f32 {
    if state != crate::audio::PlayerState::Playing {
        return ARM_REST_DEG;
    }
    let progress = if duration.is_finite() && duration > 0. && position.is_finite() {
        (position / duration).clamp(0., 1.) as f32
    } else {
        0.
    };
    egui::lerp(ARM_OUTER_DEG..=ARM_INNER_DEG, progress)
}

/// Disc spin rate while playing (deg/sec).
const DISC_RPM_SPEED: f32 = 30.0;

/// `GetDiscLayout` geometry — also the `u_disc` occluder source.
pub struct DiscLayout {
    pub center: Pos2,
    pub ring_radius: f32,
    #[allow(dead_code)]
    pub diameter: f32,
}

/// `PlayerCompositionArmMetrics.GetDiscLayout` on a widget-local size.
fn disc_metrics(w: f32, h: f32) -> DiscLayoutParts {
    let size = w.min(h);
    let small = (size / 120.0).min(1.0);
    let reserved_right = (24.0 * small).max(size * 0.2);
    let reserved_bottom = (18.0 * small).max(size * 0.13);
    let avail_w = (w - reserved_right).max(1.0);
    let avail_h = (h - reserved_bottom).max(1.0);
    let diameter = avail_w.min(avail_h);
    let ring_radius = diameter * 0.5 - 13.5 * small;
    DiscLayoutParts {
        center_v: Vec2::new(avail_w * 0.5, avail_h * 0.5),
        ring_radius,
        diameter,
    }
}

struct DiscLayoutParts {
    center_v: Vec2,
    ring_radius: f32,
    diameter: f32,
}

/// `GetDiscLayout` on a screen-space widget rect.
pub fn disc_layout(rect: Rect) -> DiscLayout {
    let p = disc_metrics(rect.width(), rect.height());
    DiscLayout {
        center: rect.min + p.center_v,
        ring_radius: p.ring_radius,
        diameter: p.diameter,
    }
}

struct ArmLayout {
    pivot: Pos2,
    elbow: Pos2,
    headshell_start: Pos2,
    headshell_end: Pos2,
    counterweight_end: Pos2,
    tube: f32,
    headshell_t: f32,
    pivot_r: f32,
    counterweight_w: f32,
}

/// `PlayerCompositionArmMetrics.GetLayout` for a widget rect + angle.
fn arm_layout(rect: Rect, angle_deg: f32) -> ArmLayout {
    let d = disc_layout(rect);
    let size = d.diameter;
    let r = d.ring_radius;
    let c = d.center;

    let pivot = c + Vec2::new(1.05, -0.75) * r;
    let elbow_len = r * 1.03;
    let headshell_len = r * 0.26;
    let counterweight_len = r * 0.14;
    let tube = (size * 0.021).max(1.5);
    let headshell_t = size * 0.03;
    let pivot_r = size * 0.053;
    let counterweight_w = size * 0.041;

    let rad = angle_deg.to_radians();
    let (sn, cs) = rad.sin_cos();
    let elbow = Pos2::new(pivot.x + cs * elbow_len, pivot.y + sn * elbow_len);

    let hrad = (angle_deg + 32.0).to_radians();
    let (hsn, hcs) = hrad.sin_cos();
    let head_center = Pos2::new(
        elbow.x + hcs * (headshell_len * 1.45),
        elbow.y + hsn * (headshell_len * 1.45),
    );
    let headshell_start = Pos2::new(
        head_center.x - hcs * (headshell_len * 0.5),
        head_center.y - hsn * (headshell_len * 0.5),
    );
    let headshell_end = Pos2::new(
        head_center.x + hcs * (headshell_len * 0.5),
        head_center.y + hsn * (headshell_len * 0.5),
    );
    let counterweight_end = Pos2::new(
        pivot.x - cs * counterweight_len,
        pivot.y - sn * counterweight_len,
    );

    ArmLayout {
        pivot,
        elbow,
        headshell_start,
        headshell_end,
        counterweight_end,
        tube,
        headshell_t,
        pivot_r,
        counterweight_w,
    }
}

fn dist_seg(p: Pos2, a: Pos2, b: Pos2) -> f32 {
    let d = b - a;
    let len2 = d.x * d.x + d.y * d.y;
    if len2 <= f32::EPSILON {
        return p.distance(a);
    }
    let t = (((p.x - a.x) * d.x + (p.y - a.y) * d.y) / len2).clamp(0.0, 1.0);
    p.distance(a + d * t)
}

fn point_on_arm(l: &ArmLayout, p: Pos2) -> bool {
    p.distance(l.pivot) <= l.pivot_r * 1.2
        || dist_seg(p, l.pivot, l.elbow) <= l.tube
        || dist_seg(p, l.elbow, l.headshell_start) <= l.tube
        || dist_seg(p, l.headshell_start, l.headshell_end) <= l.headshell_t
        || dist_seg(p, l.counterweight_end, l.pivot) <= l.counterweight_w.max(l.tube * 0.95)
}

/// The turntable widget (`PlayerCompositionControl`): spinning cover
/// disc, circular progress ring that scrubs the play position, and a
/// tonearm that toggles play/pause on click.
pub struct PlayerWidget {
    pub frame: WidgetFrame,
    vinyl: Option<egui::TextureHandle>,
    rotation_deg: f32,
    arm_deg: f32,
    last_anim: Option<Instant>,
    /// Position preview while ring-scrubbing (the real position only
    /// catches up when a throttled seek lands).
    preview_pos: Option<f64>,
    last_seek: Instant,
    seek_active: bool,
}

impl std::ops::Deref for PlayerWidget {
    type Target = WidgetFrame;
    fn deref(&self) -> &WidgetFrame {
        &self.frame
    }
}

impl std::ops::DerefMut for PlayerWidget {
    fn deref_mut(&mut self) -> &mut WidgetFrame {
        &mut self.frame
    }
}

/// Actions the widget produced this frame for the caller to apply.
#[derive(Default)]
pub struct PlayerOut {
    pub ended: bool,
    pub menu_resp: Option<Response>,
    /// Seek request in seconds (throttled during a scrub, final on
    /// release — `SetPositionCommand` semantics).
    pub seek: Option<f64>,
    /// The tonearm was clicked — toggle play/pause.
    pub toggle_play: bool,
}

impl PlayerWidget {
    /// Paint only. A preview must never update playback, seek, or move the real widget.
    pub(crate) fn preview(&mut self, p: &egui::Painter, rect: Rect,
                          cover: Option<&egui::TextureHandle>, position: f64, duration: f64) {
        if !self.visible { return; }
        let vinyl = self.vinyl.get_or_insert_with(|| vinyl_texture(p.ctx()));
        paint_player(p, vinyl.id(), &disc_layout(rect), arm_layout(rect, self.arm_deg),
            cover, self.rotation_deg, position, duration);
    }

    pub fn from_settings(p: &crate::settings::Player) -> Self {
        let mut player = Self::new(player_layout(p));
        player.visible = p.visible;
        player
    }

    fn new(saved: Option<(Vec2, Vec2, bool)>) -> Self {
        Self {
            frame: WidgetFrame::new(saved, player_default, PLAYER_MIN, "player", |r| {
                disc_layout(r).center
            }),
            vinyl: None,
            rotation_deg: 0.0,
            arm_deg: ARM_REST_DEG,
            last_anim: None,
            preview_pos: None,
            last_seek: Instant::now(),
            seek_active: false,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        content: Rect,
        frame: Rect,
        edit_mode: bool,
        interactive: bool,
        elapsed: f32,
        s: f32,
        cover: Option<&egui::TextureHandle>,
        position: f64,
        duration: f64,
        state: crate::audio::PlayerState,
    ) -> PlayerOut {
        let mut out = PlayerOut::default();
        if !self.frame.visible {
            return out;
        }
        let ctx = ui.ctx().clone();
        let rect = self.frame.rect;

        let is_playing = state == crate::audio::PlayerState::Playing;
        let now = Instant::now();
        let dt = self
            .last_anim
            .map(|t| now.duration_since(t).as_secs_f32())
            .unwrap_or(1.0 / 60.0)
            .min(0.1);
        self.last_anim = Some(now);
        let mut animating = false;
        if is_playing {
            self.rotation_deg = (self.rotation_deg + dt * DISC_RPM_SPEED).rem_euclid(360.0);
            animating = true;
        }
        // Ease into the groove on start and follow seeks, including ring previews.
        let target_arm = groove_angle(state, self.preview_pos.unwrap_or(position), duration);
        let d_arm = target_arm - self.arm_deg;
        if d_arm.abs() > 0.001 {
            self.arm_deg += d_arm * (1.0 - (-dt * 9.0).exp());
            animating = true;
        } else {
            self.arm_deg = target_arm;
        }
        if animating {
            ctx.request_repaint();
        }

        // Input (raw pointer like the carousel — the disc hit areas are
        // geometric, not widget-rect based).
        let d = disc_layout(rect);
        let arm = arm_layout(rect, self.arm_deg);
        if interactive && !edit_mode {
            let pressed = ctx.input(|i| i.pointer.primary_pressed());
            let down = ctx.input(|i| i.pointer.primary_down());
            let released = ctx.input(|i| i.pointer.primary_released());
            let pos = ctx
                .input(|i| i.pointer.interact_pos())
                .or_else(|| ctx.input(|i| i.pointer.latest_pos()));
            if pressed {
                if let Some(p) = ctx.input(|i| i.pointer.press_origin()) {
                    if rect.contains(p) {
                        if point_on_arm(&arm, p) {
                            // Lacrima toggles on press.
                            out.toggle_play = true;
                        } else if on_ring(&d, p) && duration > 0.0 {
                            self.seek_active = true;
                            let t = seek_seconds(&d, p, duration);
                            self.preview_pos = Some(t);
                            out.seek = Some(t);
                            self.last_seek = Instant::now();
                        }
                    }
                }
            }
            if self.seek_active {
                if down {
                    if let Some(p) = pos {
                        let t = seek_seconds(&d, p, duration);
                        self.preview_pos = Some(t);
                        // 300ms throttle during the drag, same as
                        // Lacrima's _lastSeekTime gate.
                        if self.last_seek.elapsed() > Duration::from_millis(300) {
                            out.seek = Some(t);
                            self.last_seek = Instant::now();
                        }
                    }
                } else {
                    // Final update on release.
                    if released {
                        out.seek = self.preview_pos.take();
                    } else {
                        self.preview_pos = None;
                    }
                    self.seek_active = false;
                }
            }
            if let Some(p) = pos {
                if rect.contains(p) && (on_ring(&d, p) || point_on_arm(&arm, p)) {
                    ctx.set_cursor_icon(CursorIcon::PointingHand);
                }
            }
        } else {
            self.seek_active = false;
            self.preview_pos = None;
        }

        let pos = self.preview_pos.unwrap_or(position);
        let vinyl = self.vinyl.get_or_insert_with(|| vinyl_texture(&ctx));
        paint_player(
            ui.painter(),
            vinyl.id(),
            &d,
            arm,
            cover,
            self.rotation_deg,
            pos,
            duration,
        );

        if edit_mode {
            let chrome = self.frame.chrome(ui, content, frame, elapsed, s);
            out.ended = chrome.ended;
            out.menu_resp = chrome.menu_resp;
        } else {
            self.frame.dragging = false;
        }
        out
    }
}

/// `IsOnRing`: 25px tolerance around the progress ring.
fn on_ring(d: &DiscLayout, p: Pos2) -> bool {
    (p.distance(d.center) - d.ring_radius).abs() < 25.0
}

/// `CalculateAndSeek`: pointer angle around the disc (12 o'clock = 0)
/// mapped to a track position in seconds.
fn seek_seconds(d: &DiscLayout, p: Pos2, duration: f64) -> f64 {
    let v = p - d.center;
    let deg = v.y.atan2(v.x).to_degrees();
    let progress = (deg + 450.0).rem_euclid(360.0) / 360.0;
    progress as f64 * duration
}

/// The cover drawn inside the ring as a rotating annulus-clipped,
/// cover-fit image (`DrawCircleBackground` + `ShowDiscCenter`: the hub
/// disc is cut out so the center shows the background through the hub
/// tint, and the hole stays fully see-through). `r_outer` is tucked
/// under the progress ring so the ring sits on the disc edge.
fn cover_mesh(
    tex: egui::TextureId,
    img: Vec2,
    center: Pos2,
    r_inner: f32,
    r_outer: f32,
    rotation: f32,
    alpha: f32,
) -> epaint::Mesh {
    const SEGS: usize = 96;
    let dest = r_outer * 2.0;
    let scale = (dest / img.x.max(1.0)).max(dest / img.y.max(1.0));
    // Half-extents of the sampled src rect in uv units (cover fit).
    let huv = Vec2::new(dest / scale / img.x / 2.0, dest / scale / img.y / 2.0);
    let frac_in = r_inner / r_outer;
    let (sn, cs) = rotation.to_radians().sin_cos();
    let col = Color32::from_white_alpha((alpha * 255.0) as u8);
    let mut mesh = epaint::Mesh {
        texture_id: tex,
        ..Default::default()
    };
    for i in 0..=SEGS {
        let a = std::f32::consts::TAU * i as f32 / SEGS as f32;
        let dir = Vec2::new(a.cos(), a.sin());
        // Sample the image rotated by -rotation so it appears rotated
        // +rotation on screen (Skia RotateDegrees).
        let rd = Vec2::new(dir.x * cs + dir.y * sn, -dir.x * sn + dir.y * cs);
        mesh.vertices.push(epaint::Vertex {
            pos: center + dir * r_inner,
            uv: Pos2::new(
                0.5 + rd.x * huv.x * frac_in,
                0.5 + rd.y * huv.y * frac_in,
            ),
            color: col,
        });
        mesh.vertices.push(epaint::Vertex {
            pos: center + dir * r_outer,
            uv: Pos2::new(0.5 + rd.x * huv.x, 0.5 + rd.y * huv.y),
            color: col,
        });
    }
    for i in 0..SEGS as u32 {
        let (a, b) = (2 * i, 2 * i + 1);
        mesh.indices.extend_from_slice(&[a, b, a + 2]);
        mesh.indices.extend_from_slice(&[b, b + 2, a + 2]);
    }
    mesh
}

fn arc_points(center: Pos2, r: f32, start_deg: f32, sweep_deg: f32) -> Vec<Pos2> {
    let steps = (sweep_deg.abs() / 4.0).ceil().max(1.0) as usize;
    (0..=steps)
        .map(|i| {
            let a = (start_deg + sweep_deg * i as f32 / steps as f32).to_radians();
            center + Vec2::new(r * a.cos(), r * a.sin())
        })
        .collect()
}

// Bake the anisotropic highlights and fine concentric cuts once. The
// lighting stays fixed in room space while the printed label turns.
fn vinyl_texture(ctx: &egui::Context) -> egui::TextureHandle {
    const N: usize = 768;
    let mut image = egui::ColorImage::filled([N,N], Color32::BLACK);
    for (i, pixel) in image.pixels.iter_mut().enumerate() {
        let v = Vec2::new((i%N) as f32 - 383.5, (i/N) as f32 - 383.5);
        let r = v.length().max(1.);
        if r < 160. || r > 385. { continue; }
        let d = v/r;
        let cos = d.dot(Vec2::new(0.52, -0.854)).abs();
        let shine = cos.powi(48)*87. + cos.powi(9)*24. + (1.-cos).powi(5)*21.;
        let groove = (r*2.52 + (r*0.39).sin()).sin() * 0.19
            + (r*0.71).sin()*0.06 + (r*0.083).sin()*0.09;
        let level = (14.+shine)*(1.+groove);
        let c = level as u8;
        *pixel = Color32::from_rgb(c,c,c+4);
    }
    crate::shared_tex::load_tex(ctx, "vinyl-grooves", image, egui::TextureOptions::LINEAR)
}

fn paint_player(
    painter: &egui::Painter,
    vinyl: egui::TextureId,
    d: &DiscLayout,
    arm: ArmLayout,
    cover: Option<&egui::TextureHandle>,
    rotation: f32,
    position: f64,
    duration: f64,
) {
    let r = d.ring_radius.max(1.);
    let bg_w = (r * 0.005).clamp(0.7, 2.);
    let arc_w = bg_w * 1.6;
    let thumb_r = (r * 0.014).clamp(2., 6.);
    let c = d.center;
    let label = r*0.465;
    painter.circle_filled(c, r, Color32::from_gray(13));
    painter.add(egui::Shape::mesh(cover_mesh(vinyl, Vec2::splat(768.), c, label, r, 0., 1.)));
    if let Some(tex) = cover {
        painter.add(egui::Shape::mesh(cover_mesh(tex.id(), tex.size_vec2(), c,
            r*0.065, label, rotation, 1.)));
    }
    painter.circle_stroke(c, label, Stroke::new(bg_w, Color32::from_white_alpha(90)));
    metal(painter, c, r*0.083);
    // Progress ring: translucent full circle + white arc from 12
    // o'clock with the thumb dot at the sweep end. `circle_stroke`
    // paints outside the given radius — offset by bg_w/2 so the track
    // centers on the disc edge like the arc's middle stroke.
    painter.circle_stroke(
        d.center,
        r - bg_w * 0.5,
        Stroke::new(bg_w, Color32::from_white_alpha(160)),
    );
    if duration > 0.0 {
        let frac = (position / duration) as f32;
        if frac > 0.0 {
            let sweep = frac * 360.0;
            let pts = arc_points(d.center, r, -90.0, sweep);
            painter.add(egui::Shape::line(pts, Stroke::new(arc_w, Color32::WHITE)));
            let a = (-90.0 + sweep).to_radians();
            painter.circle_filled(
                d.center + Vec2::new(r * a.cos(), r * a.sin()),
                thumb_r,
                Color32::WHITE,
            );
        }
    }

    paint_arm(painter, &arm);
}

fn metal(p: &egui::Painter, center: Pos2, r: f32) {
    p.circle_filled(center, r*1.12, Color32::from_gray(12));
    let mut m = epaint::Mesh::default();
    m.colored_vertex(center, Color32::from_gray(160));
    for i in 0..=64 {
        let a = i as f32 * std::f32::consts::TAU/64.;
        let shade = (127. + 95.*(a*3.).cos() + 22.*(a*7.).sin()) as u8;
        m.colored_vertex(center + Vec2::angled(a)*r, Color32::from_gray(shade));
        if i > 0 { m.add_triangle(0, i, i+1); }
    }
    p.add(egui::Shape::mesh(m));
    p.circle_stroke(center, r, Stroke::new(1., Color32::from_gray(180)));
}

fn paint_arm(p: &egui::Painter, l: &ArmLayout) {
    let dir = (l.headshell_end-l.headshell_start).normalized();
    let side = Vec2::new(-dir.y,dir.x);
    let bar = |a: Pos2,b: Pos2,w: f32,shade| {
        p.line_segment([a,b],Stroke::new(w,Color32::from_gray(shade)));
    };
    let shadow = Vec2::splat(l.tube*0.65);
    // A single curved path per highlight keeps the chrome continuous at the elbow.
    let incoming = (l.elbow - l.pivot).normalized();
    let bend = (l.tube * 2.4).min(l.headshell_start.distance(l.elbow) * 0.6);
    let start = l.elbow - incoming * bend;
    let end = l.elbow + dir * bend;
    let mut path = Vec::with_capacity(11);
    path.push((l.pivot, incoming.rot90()));
    for i in 0..=8 {
        let t = i as f32 / 8.;
        let a = start.lerp(l.elbow, t);
        let b = l.elbow.lerp(end, t);
        path.push((a.lerp(b, t), (b-a).normalized().rot90()));
    }
    path.push((l.headshell_start, dir.rot90()));
    p.add(egui::Shape::line(path.iter().map(|(pt,_)| *pt + shadow).collect(),
        Stroke::new(l.tube*1.7, Color32::from_black_alpha(125))));
    for (f,w,c) in [(0.,1.22,8),(0.,1.,88),(0.12,0.5,175),(0.22,0.18,249),(-0.3,0.1,170)] {
        let points = path.iter().map(|(pt,n)| *pt + *n * (f*l.tube)).collect();
        p.add(egui::Shape::line(points, Stroke::new(l.tube*w, Color32::from_gray(c))));
    }
    bar(l.pivot,l.counterweight_end,l.counterweight_w,45);
    metal(p,l.pivot,l.pivot_r*1.1);
    p.circle_filled(l.pivot,l.pivot_r*0.8,Color32::from_gray(28));
    metal(p,l.pivot,l.pivot_r*0.64);
    let a = l.headshell_start;
    let b = l.headshell_end;
    let w = side*l.headshell_t;
    p.add(egui::Shape::convex_polygon(vec![a-w,a+w,b+w*0.86,b-w*0.86],
        Color32::from_gray(27), Stroke::new(1., Color32::from_gray(138))));
    for f in [-0.56,0.56] { metal(p,a.lerp(b,0.72)+w*f,l.headshell_t*0.16); }
    bar(b,b+dir*l.tube,l.tube*0.75,195);
    p.circle_filled(b+dir*l.tube,l.tube*0.32,Color32::from_rgb(255,84,66));
}

fn push_arc(pts: &mut Vec<Pos2>, center: Pos2, r: f32, from_deg: f32, to_deg: f32, steps: usize) {
    for i in 1..=steps {
        let a = (from_deg + (to_deg - from_deg) * i as f32 / steps as f32).to_radians();
        pts.push(Pos2::new(center.x + r * a.cos(), center.y + r * a.sin()));
    }
}

/// Stroke a rounded rectangle with a dash/gap pattern; `phase` shifts the
/// pattern along the outline so increasing it moves the dashes clockwise.
fn dashed_rect_stroke(
    painter: &egui::Painter,
    rect: Rect,
    radius: f32,
    stroke: Stroke,
    dash: f32,
    gap: f32,
    phase: f32,
) {
    let r = radius.min(rect.width() / 2.0).min(rect.height() / 2.0).max(0.0);
    let steps = 8;
    // Clockwise outline, starting at the top-left corner end.
    let mut pts: Vec<Pos2> = vec![Pos2::new(rect.min.x + r, rect.min.y)];
    pts.push(Pos2::new(rect.max.x - r, rect.min.y));
    push_arc(&mut pts, Pos2::new(rect.max.x - r, rect.min.y + r), r, -90.0, 0.0, steps);
    pts.push(Pos2::new(rect.max.x, rect.max.y - r));
    push_arc(&mut pts, Pos2::new(rect.max.x - r, rect.max.y - r), r, 0.0, 90.0, steps);
    pts.push(Pos2::new(rect.min.x + r, rect.max.y));
    push_arc(&mut pts, Pos2::new(rect.min.x + r, rect.max.y - r), r, 90.0, 180.0, steps);
    pts.push(Pos2::new(rect.min.x, rect.min.y + r));
    push_arc(&mut pts, Pos2::new(rect.min.x + r, rect.min.y + r), r, 180.0, 270.0, steps);

    let period = dash + gap;
    // Keep the phase small — huge values lose f32 precision and can make
    // `rem_euclid` return exactly `period`, which would loop forever below.
    let phase = phase.rem_euclid(period);
    let mut dist = 0.0f32;
    for i in 0..pts.len() {
        let a = pts[i];
        let b = pts[(i + 1) % pts.len()];
        let len = a.distance(b);
        if !(len > 0.0) {
            continue;
        }
        let dir = (b - a) / len;
        // Guaranteed forward progress: an advance smaller than the
        // f32 precision at this magnitude is a no-op and would loop
        // forever (the frame freezes inside this while).
        let eps = (len * 1e-6).max(1e-4);
        let mut t = 0.0f32;
        let mut steps = 0u32;
        while t < len && steps < 4096 {
            steps += 1;
            // `rem_euclid` may round up to exactly `period`; that's the
            // same as offset 0 (dash start), so fold it back.
            let off = (dist + t - phase).rem_euclid(period);
            let off = if off >= period { 0.0 } else { off };
            if off < dash {
                let seg = (dash - off).min(len - t);
                painter.line_segment([a + dir * t, a + dir * (t + seg)], stroke);
                t += seg.max(eps);
            } else {
                t += ((period - off).min(len - t)).max(eps);
            }
        }
        dist += len;
    }
}

fn paint_clock(painter: &egui::Painter, rect: Rect, have_font: bool) {
    let now = chrono::Local::now();
    let family = if have_font { FontFamily::Name(SEGOE_LIGHT_FAMILY.into()) }
        else { FontFamily::Proportional };
    let k = (rect.width()/250.).min(rect.height()/145.);
    let start = rect.min + Vec2::new(22., 14.) * k;
    for (fmt, size, offset, color) in [("%H:%M", 62., 0., 255), ("%A, %-d %B", 18., 80., 201)] {
        let text = now.format(fmt).to_string();
        let font = FontId::new((size*k).round().max(1.), family.clone());
        painter.text(start + Vec2::Y*offset*k, egui::Align2::LEFT_TOP, text, font, Color32::from_gray(color));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixed_default(_content: Rect, _frame: Rect, _s: f32) -> Rect {
        Rect::from_min_size(Pos2::ZERO, Vec2::splat(200.0))
    }

    /// Widgets keep their RELATIVE spot through resizes — the center
    /// stays at the same fraction of the window, so a centered widget
    /// stays centered at any size. The old absolute `Left`/`Top` gap
    /// (and the edge-glue Min/Max inference before it) let the player
    /// drift out of proportion on a right-edge resize.
    #[test]
    fn widget_keeps_center_fraction_on_resize() {
        let mut w = WidgetFrame::new(None, fixed_default, Vec2::splat(80.0), "t", |r| {
            r.center()
        });
        let frame = Rect::from_min_size(Pos2::ZERO, Vec2::new(1092.0, 769.0));
        let content = Rect::from_min_max(Pos2::new(0.0, 70.0), Pos2::new(1092.0, 769.0));
        w.begin(content, frame, 1.0);

        // A centered drop captures the anchor (as at drag end).
        w.rect = Rect::from_center_size(frame.center(), Vec2::splat(200.0));
        w.anchor = Some(w.anchor_of(w.rect, frame));

        // Right-edge resize: only the max side grows — the widget must
        // re-center, not sit at its old absolute offset.
        let wide_frame = Rect::from_min_size(Pos2::ZERO, Vec2::new(1600.0, 769.0));
        let wide_content =
            Rect::from_min_max(Pos2::new(0.0, 70.0), Pos2::new(1600.0, 769.0));
        w.begin(wide_content, wide_frame, 1.0);
        assert_eq!(w.rect.center(), wide_frame.center());

        // An off-center widget keeps the same fraction.
        w.rect = Rect::from_center_size(Pos2::new(300.0, 200.0), Vec2::splat(200.0));
        w.anchor = Some(w.anchor_of(w.rect, wide_frame));
        w.begin(content, frame, 1.0);
        let want = Pos2::new(300.0 / 1600.0 * 1092.0, 200.0 / 769.0 * 769.0);
        assert!((w.rect.center().x - want.x).abs() < 0.01);
        assert!((w.rect.center().y - want.y).abs() < 0.01);

        // Shrinking past the widget clamps it on-screen, and growing
        // back restores the same relative spot — the anchor never
        // degrades through a transient size.
        let tiny_frame = Rect::from_min_size(Pos2::ZERO, Vec2::new(500.0, 400.0));
        let tiny_content =
            Rect::from_min_max(Pos2::new(0.0, 70.0), Pos2::new(500.0, 400.0));
        w.begin(tiny_content, tiny_frame, 1.0);
        assert!(w.rect.max.x <= 500.0);
        w.begin(wide_content, wide_frame, 1.0);
        assert!((w.rect.center().x - 300.0).abs() < 0.01);
    }

    /// The turntable's rect isn't centered on the disc — the tonearm
    /// juts right. Anchoring the RECT center let the disc drift off
    /// the window center as it widened; the anchor must track the
    /// widget's focus point (the disc) instead.
    #[test]
    fn widget_keeps_focus_fraction_on_resize() {
        // Focus at 25% of the rect width — like the disc inside the
        // player rect.
        let mut w = WidgetFrame::new(None, fixed_default, Vec2::splat(80.0), "p", |r| {
            Pos2::new(r.min.x + r.width() * 0.25, r.center().y)
        });
        let frame = Rect::from_min_size(Pos2::ZERO, Vec2::new(1092.0, 769.0));
        let content = Rect::from_min_max(Pos2::new(0.0, 70.0), Pos2::new(1092.0, 769.0));
        w.begin(content, frame, 1.0);

        // Drop so the focus sits dead-center on the window.
        w.rect = w.rect_at_focus(frame.center(), Vec2::splat(200.0));
        w.anchor = Some(w.anchor_of(w.rect, frame));

        let wide_frame = Rect::from_min_size(Pos2::ZERO, Vec2::new(1600.0, 769.0));
        let wide_content =
            Rect::from_min_max(Pos2::new(0.0, 70.0), Pos2::new(1600.0, 769.0));
        w.begin(wide_content, wide_frame, 1.0);
        // The focus stays centered — not the rect, which must sit
        // left-of-center so the offset focus lands on the middle.
        assert_eq!(w.rect.min.x + 50.0, wide_frame.center().x);
        assert!((w.rect.center().x - wide_frame.center().x).abs() > 1.0);
    }

    #[test]
    fn widgets_shrink_together_and_restore_after_restart() {
        let clock_size = Vec2::splat(250.0);
        let player_size = Vec2::new(904.0, 890.0);
        let info_size = Vec2::new(2099.0, 211.0);
        let mut clock = ClockWidget::new(false, Some((Vec2::new(0.06, 0.134), clock_size, true)));
        let mut player = PlayerWidget::new(Some((Vec2::splat(0.5), player_size, true)));
        let mut info = PlayerInfoWidget::new(Some((Vec2::new(0.5, 0.818), info_size, true)));
        let mut canvas = [0.0; 2];
        for (width, height) in [(913.0, 626.0), (360.0, 260.0), (700.0, 910.0), (2400.0, 1700.0)] {
            let frame = Rect::from_min_size(Pos2::ZERO, Vec2::new(width, height));
            let mut content = frame;
            content.min.y += 70.0;
            let (area, scale) = layout(
                [&mut clock.frame, &mut player.frame, &mut info.frame],
                &mut canvas, frame, content, 125.0, 1.0,
            );
            for w in [&clock.frame, &player.frame, &info.frame] {
                assert!(area.contains_rect(w.rect));
                assert!((w.rect.size() - w.preferred_size() * scale).length() < 0.01);
            }
            if height > 300.0 {
                let d = disc_layout(player.rect);
                assert!(d.center.distance(frame.center()) < 0.01);
                assert!(d.center.y + d.ring_radius < info.rect.top());
            }
            if width == 913.0 {
                assert!(scale < 0.5);
                player = PlayerWidget::new(Some((player.anchor_offset(frame), player.preferred_size(), true)));
            }
        }
        assert_eq!(player.preferred_size(), player_size);
        assert_eq!(clock.preferred_size(), clock_size);
        assert_eq!(info.preferred_size(), info_size);
        // Subtracting fractional screen coordinates introduces subpixel rounding.
        assert!((clock.rect.size() - clock_size).length() < 0.001);
        assert!((info.rect.size() - info_size).length() < 0.001);
    }

    /// A widget that never began (the app ran only in the mini shell,
    /// where widgets don't draw) has `anchor=None` and
    /// `rect=NOTHING` — `anchor_offset`'s fallback must stay finite or
    /// ±inf would be serialized into the saved layout and corrupt it.
    #[test]
    fn anchor_offset_of_unbegun_widget_is_finite() {
        let w = WidgetFrame::new(None, fixed_default, Vec2::splat(80.0), "t", |r| {
            r.center()
        });
        let frame = Rect::from_min_size(Pos2::ZERO, Vec2::new(420.0, 560.0));
        let off = w.anchor_offset(frame);
        assert!(off.is_finite());
        assert_eq!(off, Vec2::ZERO);
    }

    #[test]
    fn home_dock_upgrades_old_centered_layout_once() {
        let mut clock = ClockWidget::new(false, Some((Vec2::new(0.06,0.134), CLOCK_DEFAULT_SIZE, true)));
        let mut disc = PlayerWidget::new(Some((Vec2::new(0.49974,0.49992),Vec2::new(904.,890.),true)));
        let mut info = PlayerInfoWidget::from_settings(&crate::settings::Player {
            left: 0.5, top: 0.81761, width: 2099., height: 210.52, visible: false,
        });
        let mut canvas = [2135.91,1454.39];
        upgrade_home_layout(&mut clock, &mut disc, &mut info, canvas);
        assert!(disc.anchor.is_none() && info.anchor.is_none() && !info.visible);
        let frame = Rect::from_min_size(Pos2::ZERO,Vec2::new(1536.,1024.));
        let content = frame.with_min_y(52.);
        layout([&mut clock, &mut disc, &mut info], &mut canvas, frame, content, crate::DOCK_RESERVE, 1.);
        let d = disc_layout(disc.rect);
        assert!(d.center.y+d.ring_radius < info.rect.top());
        assert!(info.rect.bottom() < frame.bottom()-crate::DOCK_RESERVE);
        assert!((d.center.x-frame.center().x).abs() < 0.01);
    }

    #[test]
    fn tonearm_tracks_grooves_and_parks_when_finished() {
        use crate::audio::PlayerState::*;
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::splat(900.));
        let disc = disc_layout(rect);
        let mut previous = 1.;
        for second in 0..=180 {
            let at = second as f64;
            let angle = groove_angle(Playing, at, 180.);
            assert_eq!(groove_angle(Paused, at, 180.), ARM_REST_DEG);
            let arm = arm_layout(rect, angle);
            let dir = (arm.headshell_end - arm.headshell_start).normalized();
            let tip = arm.headshell_end + dir * arm.tube;
            let radius = tip.distance(disc.center) / disc.ring_radius;
            assert!(radius < previous && radius > 0.49);
            assert!(point_on_arm(&arm, tip));
            previous = radius;
        }
        assert!(previous < 0.54);
        assert_eq!(groove_angle(Playing, 10., 0.), ARM_OUTER_DEG);
        assert_eq!(groove_angle(Playing, 999., 180.), ARM_INNER_DEG);
        assert_eq!(groove_angle(Finished, 180., 180.), ARM_REST_DEG);
        assert_eq!(groove_angle(Stopped, 40., 180.), ARM_REST_DEG);
    }

    #[test]
    fn tonearm_parks_on_pause_and_returns_to_the_playback_position() {
        use crate::audio::PlayerState::{Paused, Playing};
        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(912., 596.));
        let mut player = PlayerWidget::new(None);
        player.reset(screen, screen, 1. / 2.3);
        let mut settle = |state, position| {
            for _ in 0..16 {
                player.last_anim = Some(Instant::now() - Duration::from_millis(100));
                let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
                    player.ui(ui, screen, screen, false, true, 0., 1. / 2.3, None, position, 180., state);
                });
                out.textures_delta.clear();
            }
            player.arm_deg
        };
        let groove = settle(Playing, 90.);
        assert!(groove > ARM_OUTER_DEG && groove < ARM_INNER_DEG);
        assert_eq!(settle(Paused, 90.), ARM_REST_DEG);
        assert_eq!(settle(Playing, 90.), groove);
        assert_eq!(settle(Paused, 135.), ARM_REST_DEG);
        assert_eq!(settle(Playing, 135.), groove_angle(Playing, 135., 180.));
    }

    #[test]
    fn home_dock_turntable_paints_and_tonearm_tracks_the_hit_target() {
        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(912.,596.));
        let mut player = PlayerWidget::new(None);
        player.reset(screen, screen, 1./2.3);
        let mut out = ctx.run_ui(egui::RawInput {screen_rect: Some(screen), ..Default::default()}, |ui| {
            player.ui(ui, screen, screen, false, true, 0., 1./2.3, None, 1., 30., crate::audio::PlayerState::Stopped);
        });
        out.textures_delta.clear();
        assert!(out.shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Mesh(m)
            if m.texture_id == player.vinyl.as_ref().unwrap().id() && m.is_valid())));
        let parked = arm_layout(player.rect, ARM_REST_DEG);
        let continuous = out.shapes.iter().filter(|s| matches!(&s.shape,
            egui::Shape::Path(path) if !path.closed && path.points.len() > 3
                && path.points.first().unwrap().distance(parked.pivot) < parked.tube
                && path.points.last().unwrap().distance(parked.headshell_start) < parked.tube
        )).count();
        assert!(continuous >= 5, "arm and highlights must span the elbow");
        let d = disc_layout(player.rect);
        for playing in [true, false] {
            let arm = arm_layout(player.rect, if playing { ARM_OUTER_DEG } else { ARM_REST_DEG });
            assert!(point_on_arm(&arm, arm.headshell_end));
            assert_eq!(arm.headshell_end.distance(d.center) < d.ring_radius, playing);
        }
    }

    #[test]
    fn home_widgets_restore_visibility_without_a_saved_position() {
        let mut settings = crate::settings::Settings::default();
        assert!(!PlayerWidget::from_settings(&settings.player).visible);
        assert!(PlayerInfoWidget::from_settings(&settings.player_info).visible);
        settings.player.visible = true;
        settings.player_info.visible = false;
        assert!(PlayerWidget::from_settings(&settings.player).visible);
        assert!(!PlayerInfoWidget::from_settings(&settings.player_info).visible);
    }

    #[test]
    fn player_info_spacing_preserves_saved_control_scale() {
        let mut saved = crate::settings::Player {
            left: 0.51, top: 0.765, width: 1550., height: 244. * 1.22, visible: true,
        };
        for scale in [1., 0.6, 0.35, 1.] {
            let mut info = PlayerInfoWidget::from_settings(&saved);
            let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1920., 1200.) * scale);
            info.begin(screen, screen, scale);
            let k = info.rect.height() / 284.;
            assert!((k - 1.22 * scale).abs() < 0.001);
            assert!((info.rect.center().y - screen.height() * saved.top).abs() < 0.01);
            saved.height = info.saved_size().y;
        }
    }

    #[test]
    fn home_dock_info_controls_and_edit_mode() {
        use crate::transport::RepeatMode;
        use MediaControl::*;
        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1536., 972.));
        let mut info = PlayerInfoWidget::new(None);
        info.frame.reset(screen, screen, 1.);
        let rect = info.rect;
        let k = rect.height()/284.;
        let mut repeat = RepeatMode::Off;
        for expected in [RepeatMode::All, RepeatMode::One, RepeatMode::Off] {
            repeat.cycle();
            assert!(repeat == expected);
        }
        let mut bar = crate::waveform_bar::WaveformBar::new();
        // The home waveform should use the gap above the control hit boxes.
        let mut output = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
            let _ = info.ui(ui, screen, screen, false, 0., 1.,
                Some(("Track", "Artist", "Album")), 5., 60., true, repeat, &[0.5;64], Some(Color32::GREEN), true, &mut bar);
        });
        output.textures_delta.clear();
        // Even a bright green track keeps the home controls and halo white.
        let halo = output.shapes.iter().find_map(|sh| match &sh.shape {
            egui::Shape::Mesh(m) if m.vertices.iter().any(|v| v.color == Color32::WHITE.gamma_multiply(0.85))
                => Some(m),
            _ => None,
        }).expect("play button should glow white");
        assert!(halo.is_valid());
        let bounds = halo.calc_bounds();
        assert!(bounds.center().distance(rect.center() + Vec2::Y * 89. * k) < 0.01);
        assert!(bounds.width() > 145. * k && bounds.width() < 158. * k);
        assert!(output.shapes.iter().any(|sh| matches!(&sh.shape,
            egui::Shape::Circle(c) if c.center.distance(bounds.center()) < 0.1
                && (c.radius - 45.*k).abs() < 0.1 && c.stroke.color == Color32::WHITE)));
        let stop = bounds.center() - Vec2::X * (256.*k);
        let repeat_center = bounds.center() + Vec2::X * (256.*k);
        assert!(!output.shapes.iter().any(|sh| matches!(&sh.shape,
            egui::Shape::Rect(r) if r.rect.width() > 44.*k
                && (r.rect.contains(stop) || r.rect.contains(repeat_center)))));
        assert!(output.shapes.iter().any(|sh| matches!(&sh.shape,
            egui::Shape::Rect(r) if r.rect.center().distance(stop) < 0.1 && r.fill == Color32::WHITE)));
        assert!(output.shapes.iter().any(|sh| matches!(&sh.shape,
            egui::Shape::LineSegment { points, stroke } if points[0].distance(repeat_center) < 25.*k
                && stroke.color == Color32::WHITE)));
        let wave = output.shapes.iter().map(|sh| sh.clip_rect).find(|clip|
            clip.width() > 880.*k && (clip.height() - 46.*k).abs() < 0.1
        ).expect("waveform");
        // The seek pin extends to the bottom of the waveform. Leave room for
        // both the ring and its glow even when the pointer enlarges the button.
        let gap = bounds.center().y - 47.25*k - wave.bottom();
        assert!((28.*k..30.*k).contains(&gap));
        let text_y = |label: &str| output.shapes.iter().find_map(|sh| match &sh.shape {
            egui::Shape::Text(t) if t.galley.text().contains(label) =>
                Some(t.pos.y + t.galley.size().y * 0.5),
            _ => None,
        }).expect("track metadata");
        assert!(text_y("Artist") - text_y("Track") > 54.*k);
        for edit in [false, true] {
            for (offset, expected) in [(-256., Stop), (-128., Previous), (0., PlayPause), (128., Next), (256., Repeat)] {
                let pos = rect.center()+Vec2::new(offset,89.)*k;
                let mut hit = None;
                for press in [None, Some(true), Some(false)] {
                    let mut events = vec![egui::Event::PointerMoved(pos)];
                    if let Some(pressed) = press {
                        events.push(egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() });
                    }
                    let mut frame = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), events, ..Default::default() }, |ui| {
                        let (_, action, seek) = info.ui(ui, screen, screen, edit, 0., 1.,
                            Some(("Track", "Artist", "Album")), 5., 60., true, repeat, &[0.5;64], None, true, &mut bar);
                        assert!(seek.is_none());
                        hit = action.or(hit);
                    });
                    frame.textures_delta.clear();
                }
                assert_eq!(hit, (!edit).then_some(expected));
            }
        }
    }

    #[test]
    fn player_info_default_docks_above_menu() {
        let content = Rect::from_min_max(Pos2::new(0.0, 70.0), Pos2::new(1092.0, 769.0));
        let frame = Rect::from_min_size(Pos2::ZERO, Vec2::new(1092.0, 769.0));
        let r = player_info_default(content, frame, 1.0);
        let disc = disc_layout(player_default(content, frame, 1.));
        assert!(disc.center.y + disc.ring_radius < r.top());
        assert!(r.bottom() < content.bottom() - content.height() * 0.13);
        assert_eq!(r.center().x, disc.center.x);
    }
}
