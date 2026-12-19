use eframe::egui::{self, SizeHint, TextureHandle};

/// Outline dock icons and window controls.
pub struct MenuIcons {
    pub emulation: TextureHandle,
    pub music: TextureHandle,
    pub recomp: TextureHandle,
    pub settings: TextureHandle,
    /// Material arrow-left, used by the top-bar back button.
    pub back: TextureHandle,
}

// Rasterize well above the largest on-screen size so dock magnification
// stays crisp (the SVGs' natural sizes are only 24-100px).
const ICON_TEXEL_SIZE: u32 = 256;

pub fn load(ctx: &egui::Context) -> MenuIcons {
    let options = resvg::usvg::Options::default();
    let size_hint = SizeHint::Size {
        width: ICON_TEXEL_SIZE,
        height: ICON_TEXEL_SIZE,
        maintain_aspect_ratio: true,
    };
    let load = |name: &str, svg: &str| -> TextureHandle {
        let image = egui_extras::image::load_svg_bytes_with_size(svg.as_bytes(), size_hint, &options)
            .unwrap_or_else(|err| panic!("invalid {name} icon: {err}"));
        crate::shared_tex::load_tex(ctx, name, image, egui::TextureOptions::LINEAR)
    };
    MenuIcons {
        emulation: load("icon-emulation", EMULATION_SVG),
        music: load("icon-music", MUSIC_SVG),
        recomp: load("icon-recomp", RECOMP_SVG),
        settings: load("icon-settings", SETTINGS_SVG),
        back: load("icon-back", BACK_SVG),
    }
}

const EMULATION_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 48 48" fill="none" stroke="white" stroke-width="2.3" stroke-linecap="round" stroke-linejoin="round"><path d="M13 10 H35 Q41 10 43 20 L46 33 Q46 42 39 38 L32 31 H16 L9 38 Q2 42 2 33 L5 20 Q7 10 13 10Z M10 21 H18 M14 17 V25"/><g fill="white" stroke="none"><circle cx="34" cy="17" r="1.8"/><circle cx="34" cy="25" r="1.8"/><circle cx="30" cy="21" r="1.8"/><circle cx="38" cy="21" r="1.8"/></g></svg>"##;

const MUSIC_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 48 48" fill="white"><path fill="none" stroke="white" stroke-width="2.5" stroke-linejoin="round" d="M16 35 V12 L38 6 V30 M16 18 L38 12"/><ellipse cx="11" cy="36" rx="6.3" ry="5"/><ellipse cx="33" cy="31" rx="6.3" ry="5"/></svg>"##;

const RECOMP_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 48 48" fill="none" stroke="white" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><rect x="8" y="8" width="32" height="32" rx="6"/><path d="M18 20 L13 24 L18 28 M30 20 L35 24 L30 28 M26 17 L22 31 M15 3 V8 M21 3 V8 M27 3 V8 M33 3 V8 M15 40 V45 M21 40 V45 M27 40 V45 M33 40 V45 M3 15 H8 M3 21 H8 M3 27 H8 M3 33 H8 M40 15 H45 M40 21 H45 M40 27 H45 M40 33 H45"/></svg>"##;

const SETTINGS_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="1.5 1.5 21 21"><path fill="white" d="M19.14,12.94c0.04-0.3,0.06-0.61,0.06-0.94c0-0.32-0.02-0.64-0.07-0.94l2.03-1.58c0.18-0.14,0.23-0.41,0.12-0.61 l-1.92-3.32c-0.12-0.22-0.37-0.29-0.59-0.22l-2.39,0.96c-0.5-0.38-1.03-0.7-1.62-0.94L14.4,2.81c-0.04-0.24-0.24-0.41-0.48-0.41 h-3.84c-0.24,0-0.43,0.17-0.47,0.41L9.25,5.35C8.66,5.59,8.12,5.91,7.62,6.29L5.23,5.33c-0.22-0.08-0.47,0-0.59,0.22L2.72,8.87 c-0.11,0.21-0.06,0.47,0.12,0.61l2.03,1.58C4.82,11.36,4.8,11.69,4.8,12c0,0.32,0.02,0.64,0.07,0.94l-2.03,1.58 c-0.18,0.14-0.23,0.41-0.12,0.61l1.92,3.32c0.12,0.22,0.37,0.29,0.59,0.22l2.39-0.96c0.5,0.38,1.03,0.7,1.62,0.94l0.36,2.54 c0.05,0.24,0.24,0.41,0.48,0.41h3.84c0.24,0,0.44-0.17,0.47-0.41l0.36-2.54c0.59-0.24,1.13-0.56,1.62-0.94l2.39,0.96 c0.22,0.08,0.47,0,0.59-0.22l1.92-3.32c0.12-0.22,0.07-0.47-0.12-0.61L19.14,12.94z M12,15.6c-1.98,0-3.6-1.62-3.6-3.6 s1.62-3.6,3.6-3.6s3.6,1.62,3.6,3.6S13.98,15.6,12,15.6z"/></svg>"##;

// Material arrow-left, same path as MainTopBar's back button.
const BACK_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill="white" d="M20,11V13H8L13.5,18.5L12.08,19.92L4.16,12L12.08,4.08L13.5,5.5L8,11H20Z"/></svg>"##;

// Paint one stationary-angle pointer into the same frame as the UI. The
// texture is oversampled for HiDPI, but the displayed size is in points.
const POINTER_SIZE: f32 = 38.0;

// The halo and arrow share the same canvas and hotspot. Only the halo is tinted.
const HALO: &str = r##"<defs><radialGradient id="halo">
            <stop stop-color="#65bfff" stop-opacity=".47"/>
            <stop offset=".48" stop-color="#389fff" stop-opacity=".22"/>
            <stop offset="1" stop-color="#429df5" stop-opacity="0"/>
        </radialGradient></defs>
        <circle cx="30" cy="33" r="32" fill="url(#halo)"/>"##;
const ARROW: &str = r##"<path transform="rotate(12 22 19)" d="M22 22 Q20 17 26 19 L44 25 Q49 27 44 29 L36 32 Q35 32.5 34 35 L31 43 Q29 48 27 43 Z"
          stroke="#eff6ff" stroke-width="2.6" stroke-linejoin="round" fill="#080b10"/>"##;

fn pointer_image(layer: &str) -> egui::ColorImage {
    let svg = format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64">{layer}</svg>"#);
    let hint = SizeHint::Size {
        width: 128, height: 128, maintain_aspect_ratio: true,
    };
    egui_extras::image::load_svg_bytes_with_size(svg.as_bytes(), hint, &Default::default())
        .expect("valid AES arrow")
}

pub fn set_custom_cursor(ctx: &egui::Context, enabled: bool) {
    ctx.data_mut(|d| d.insert_temp(egui::Id::unique("custom-cursor"), enabled));
}

pub fn install_pointer(ctx: &egui::Context) {
    let texture = ctx.load_texture("AES pointer", pointer_image(&format!("{HALO}{ARROW}")), egui::TextureOptions::LINEAR);
    let mask = HALO.replace("#65bfff", "#ffffff").replace("#389fff", "#ffffff").replace("#429df5", "#ffffff");
    let halo = ctx.load_texture("Pointer halo", pointer_image(&mask), egui::TextureOptions::LINEAR);
    let outline = ctx.load_texture("Pointer outline", pointer_image(ARROW), egui::TextureOptions::LINEAR);
    ctx.on_end_pass("AES pointer", std::sync::Arc::new(move |ctx| {
        // Windows owns the pointer during a caption drag, even if capture
        // was released and egui no longer sees a held mouse button.
        #[cfg(windows)]
        if ctx.viewport_id() == egui::ViewportId::ROOT && crate::win_dpi_defer::caption_dragging() {
            ctx.set_cursor_icon(egui::CursorIcon::Default);
            return;
        }
        if ctx.data(|d| d.get_temp::<bool>(egui::Id::unique("custom-cursor"))) == Some(false) {
            return;
        }
        let Some(pos) = ctx.input(|i| i.pointer.hover_pos()) else { return };
        if !ctx.content_rect().contains(pos) {
            return;
        }
        let draw = ctx.output_mut(|out| {
            if !matches!(out.cursor_icon, egui::CursorIcon::Default | egui::CursorIcon::PointingHand) {
                return false;
            }
            out.cursor_image = None;
            out.cursor_icon = egui::CursorIcon::None;
            true
        });
        if draw {
            let hotspot = egui::vec2(22.0, 19.0) * (POINTER_SIZE / 64.0);
            let rect = egui::Rect::from_min_size(pos - hotspot, egui::Vec2::splat(POINTER_SIZE));
            let painter = ctx.debug_painter();
            let uv = egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0));
            if let Some(tint) = crate::song_tint(ctx) {
                painter.image(halo.id(), rect, uv, tint);
                painter.image(outline.id(), rect, uv, egui::Color32::WHITE);
            } else {
                painter.image(texture.id(), rect, uv, egui::Color32::WHITE);
            }
        }
    }));
}

#[cfg(test)]
mod pointer_tests {
    use super::*;
    use egui::{CursorIcon, Event, Shape, pos2};

    #[test]
    fn custom_cursor_can_switch_to_native_and_back_live() {
        let ctx = egui::Context::default();
        install_pointer(&ctx);
        for enabled in [true, false, true] {
            set_custom_cursor(&ctx, enabled);
            for icon in [CursorIcon::Default, CursorIcon::PointingHand, CursorIcon::ResizeVertical] {
                let mut out = ctx.run_ui(egui::RawInput {
                    events: vec![Event::PointerMoved(pos2(80., 80.))], ..Default::default()
                }, |ui| ui.ctx().set_cursor_icon(icon));
                out.textures_delta.clear();
                let painted = enabled && icon != CursorIcon::ResizeVertical;
                assert_eq!(out.platform_output.cursor_icon, if painted { CursorIcon::None } else { icon });
                assert_eq!(out.shapes.iter().any(|s| matches!(&s.shape, Shape::Mesh(_))), painted);
            }
        }
    }

    #[test]
    fn cursor_tints_only_the_halo_and_resets() {
        let ctx = egui::Context::default();
        install_pointer(&ctx);
        for tint in [None, Some(egui::Color32::GOLD), None] {
            crate::set_song_tint(&ctx, tint);
            let mut out = ctx.run_ui(egui::RawInput {
                events: vec![Event::PointerMoved(pos2(80., 80.))],
                ..Default::default()
            }, |_| {});
            out.textures_delta.clear();
            let colors: Vec<_> = out.shapes.iter().filter_map(|s| match &s.shape {
                Shape::Mesh(m) if m.texture_id != egui::TextureId::default() => Some(m.vertices[0].color),
                _ => None,
            }).collect();
            assert_eq!(colors, tint.into_iter().chain([egui::Color32::WHITE]).collect::<Vec<_>>());
        }
    }

    #[test]
    fn only_one_small_arrow_at_the_latest_position() {
        let ctx = egui::Context::default();
        install_pointer(&ctx);
        let frame = |icon, events| {
            let input = egui::RawInput { events, ..Default::default() };
            let mut out = ctx.run_ui(input, |ui| ui.ctx().set_cursor_icon(icon));
            out.textures_delta.clear();
            assert!(out.platform_output.cursor_image.is_none());
            let images = out.shapes.iter().filter_map(|s| match &s.shape {
                Shape::Mesh(m) if m.texture_id != egui::TextureId::default() => Some(m.calc_bounds()),
                _ => None,
            }).collect::<Vec<_>>();
            (out.platform_output.cursor_icon, images)
        };
        for (x,icon) in [(100.0, CursorIcon::Default), (250.0, CursorIcon::PointingHand)] {
            let (os, images) = frame(icon, vec![Event::PointerMoved(pos2(x, 100.0))]);
            assert_eq!(os, CursorIcon::None);
            assert_eq!(images.len(), 1);
            assert!(images[0].width() <= 40.0);
            assert!((images[0].left() + 13.0 - x).abs() < 1.0);
        }
        for icon in [CursorIcon::Text, CursorIcon::ResizeHorizontal, CursorIcon::None] {
            assert_eq!(frame(icon, vec![Event::PointerMoved(pos2(30., 80.))]), (icon, vec![]));
        }
        assert!(frame(CursorIcon::Default, vec![Event::PointerGone]).1.is_empty());
        let img = pointer_image(HALO);
        let halo = img[(24, 64)];
        assert!(halo.b() > halo.r() && halo.a() > 10 && halo.a() < 128);
    }
}
