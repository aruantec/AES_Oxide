//! Display-sized, live capture controls. Reuse the controller editor surface.
use super::*;

const TEXT: Color32 = Color32::from_rgb(237, 244, 250);
const SUB: Color32 = Color32::from_rgb(166, 185, 202);

fn card(ui: &mut egui::Ui, k: f32, title: &str, body: impl FnOnce(&mut egui::Ui)) {
    let accent = ui.visuals().selection.stroke.color;
    egui::Frame::new()
        .fill(crate::home_dock::PANEL)
        .stroke(Stroke::new(1., accent.gamma_multiply(0.24)))
        .corner_radius(17. * k)
        .inner_margin(16. * k)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                let (mark, _) = ui.allocate_exact_size(Vec2::new(4., 19.) * k, Sense::hover());
                ui.painter().rect_filled(mark, 2., accent);
                ui.label(
                    RichText::new(title)
                        .color(TEXT)
                        .font(carousel::oxide::bold(ui.painter(), 21. * k)),
                );
            });
            ui.add_space(10. * k);
            body(ui);
        });
    ui.add_space(12. * k);
}

fn choice(ui: &mut egui::Ui, k: f32, title: &str, v: &mut u8, choices: &[(u8, &str)]) {
    available_choice(ui, k, title, v, choices, |_| true);
}

fn available_choice(ui: &mut egui::Ui, k: f32, title: &str, v: &mut u8,
                    choices: &[(u8, &str)], available: impl Fn(u8) -> bool) {
    ui.horizontal(|ui| {
        ui.set_height(46. * k);
        row_label(ui, title, k);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let current = choices.iter().find(|c| c.0 == *v).unwrap_or(&choices[0]).1;
            capture_combo(ui, k, title, current, |ui| {
                for &(value, label) in choices {
                    if available(value) {
                        ui.selectable_value(v, value, label);
                    } else {
                        ui.disabled(*v == value, label);
                    }
                }
            });
        });
    });
    ui.add_space(10. * k);
}

fn reconstruction(
    ui: &mut egui::Ui,
    k: f32,
    r: &mut settings::RenderOpts,
    rows: PanelRows,
    cs: Option<&cap_shader::CaptureShader>,
) {
    card(ui, k, "AruanNR", |ui| {
        if rows.psx {
            psx_reconstruction(ui, k, r, cs);
            return;
        }
        use cap_shader::AnrSupport;
        let support = cs.map(|s| s.anr_support()).unwrap_or_default();
        // Keep saved preferences intact across devices. A disabled switch
        // displays the effective state even when the preference was on.
        let mut enabled = support.spatial() && r.anr_enabled;
        ui.add_enabled_ui(support.spatial(), |ui| {
            render_toggle(ui, "Neural reconstruction", &mut enabled, k);
        });
        if support.spatial() { r.anr_enabled = enabled; }
        let mut temporal = enabled && support.temporal() && r.anr_temporal;
        ui.add_enabled_ui(enabled && support.temporal(), |ui| {
            render_toggle(ui, "Temporal reconstruction", &mut temporal, k);
        });
        if enabled && support.temporal() { r.anr_temporal = temporal; }
        let can_generate = temporal && r.anr_strength > 0.0 && cs.is_some_and(|s| s.generation_ready());
        let mut generate = can_generate && r.anr_generation;
        ui.add_enabled_ui(can_generate, |ui| {
            render_toggle(ui, "Frame generation (2×)", &mut generate, k);
        });
        if can_generate { r.anr_generation = generate; }
        if generate && let Some(shader) = cs {
            let status = if rows.paused { "Frame generation paused".to_owned() } else { shader.output_status() };
            ui.label(RichText::new(status).size(15. * k).color(ui.visuals().selection.stroke.color));
        }
        ui.add_enabled_ui(enabled, |ui| {
            render_slider(ui, "Strength", &mut r.anr_strength, 0., 1., 1., k);
        });
        if enabled && r.anr_strength > 0. && let Some(shader) = cs {
            let status = shader.reconstruction_status(temporal);
            let text = if shader.gain() > 0. && shader.gain() < 0.995 {
                format!("{status} · {:.0}% after scaling", shader.gain() * 100.)
            } else {
                status.to_owned()
            };
            ui.label(RichText::new(text).size(15. * k).color(ui.visuals().selection.stroke.color));
        }
        let warn = Color32::from_rgb(255, 191, 132);
        let (msg, color) = if support == AnrSupport::Checking {
            ("Checking GPU support for AruanNR…", SUB)
        } else if support == AnrSupport::CheckingTemporal {
            ("Checking GPU support for temporal reconstruction…", SUB)
        } else if support == AnrSupport::Unavailable {
            ("AruanNR is unavailable on the current GPU or driver.", warn)
        } else if support == AnrSupport::SpatialOnly {
            ("This GPU or driver supports spatial reconstruction only.", warn)
        } else if r.anr_enabled && r.anr_strength == 0. {
            ("Raise strength to see reconstruction.", SUB)
        } else if temporal && cs.is_some_and(|s| s.generation_failed()) {
            ("Frame generation is unavailable on this GPU.", warn)
        } else if generate {
            ("Needs spare refreshes. The FPS counter still measures game speed.", SUB)
        } else if rows.paused && rows.ps2 && r.ps2_upscale != 0
            && rows.active_scale != u32::from(r.ps2_upscale) {
            ("Resume the game to apply the selected resolution.", SUB)
        } else if r.anr_enabled && cs.is_some_and(|s| s.gain() < 0.995) {
            ("Enlarge the window or lower internal resolution for stronger reconstruction.", SUB)
        } else if rows.paused && temporal {
            ("Resume for fresh frames after loading a state or changing resolution.", SUB)
        } else if r.anr_enabled && !r.shader.is_empty() {
            (
                "Your display shader resumes when you switch AruanNR off.",
                SUB,
            )
        } else if r.anr_enabled {
            ("The output follows your display size. Internal resolution stays unchanged.", SUB)
        } else {
            (
                "Try 2× internal resolution and enable reconstruction.",
                SUB,
            )
        };
        ui.label(RichText::new(msg).size(15. * k).color(color));
    });
}

/// PSX AruanNR: spatial only (no temporal toggle). Pending and
/// unsupported states disable the controls but keep the saved
/// preferences intact for the next frame or the next device.
fn psx_reconstruction(
    ui: &mut egui::Ui,
    k: f32,
    r: &mut settings::RenderOpts,
    cs: Option<&cap_shader::CaptureShader>,
) {
    let ready = cs.is_some_and(|s| s.psx_anr_ready());
    let failed = cs.is_some_and(|s| s.psx_anr_failed());
    let mut enabled = ready && r.anr_enabled;
    ui.add_enabled_ui(ready, |ui| {
        render_toggle(ui, "Neural reconstruction", &mut enabled, k);
    });
    if ready {
        r.anr_enabled = enabled;
    }
    ui.add_enabled_ui(enabled, |ui| {
        render_slider(ui, "Strength", &mut r.anr_strength, 0., 1., 1., k);
        choice(
            ui,
            k,
            "Profile",
            &mut r.psx_nr_profile,
            &[(0, "3D"), (1, "Pre-rendered"), (2, "Pixel Art"), (3, cap_shader::CONTOURS), (4, cap_shader::CURVES)],
        );
        if r.psx_nr_profile <= 2 {
            render_toggle(ui, "Protect text", &mut r.psx_nr_text, k);
            render_toggle(ui, "Reduce dithering", &mut r.psx_nr_dedither, k);
        } else {
            ui.label(RichText::new("Pixel-art filter · Best with nearest texture sampling").size(15.*k).color(ui.visuals().selection.stroke.color));
        }
    });
    let warn = Color32::from_rgb(255, 191, 132);
    let (msg, color) = if failed {
        ("AruanNR is unavailable on the current GPU.", warn)
    } else if !ready {
        ("Checking GPU support for AruanNR…", SUB)
    } else if !r.anr_enabled {
        ("Enable neural reconstruction for the PSX GPU renderer.", SUB)
    } else if r.anr_strength <= 0. {
        ("Raise the strength to apply neural reconstruction.", SUB)
    } else if !r.shader.is_empty() {
        ("Your display shader resumes when you switch AruanNR off.", SUB)
    } else {
        ("Uses the native PSX grid for sprites and text at every internal scale.", SUB)
    };
    ui.label(RichText::new(msg).size(15. * k).color(color));
}

/// The 60 FPS patch of a PS2 or PS4 game.
fn sixty_patch(ui: &mut egui::Ui, rows: PanelRows, k: f32) {
    let live = rows.patches.and_then(|p| Some((p, p.get(super::ps2_patches::SIXTY)?)));
    let mut sixty = live.is_some_and(|(_, on)| on);
    ui.add_enabled_ui(live.is_some(), |ui| render_toggle(ui, "60 FPS", &mut sixty, k));
    if let Some((patches, on)) = live && on != sixty {
        patches.enable(super::ps2_patches::SIXTY, sixty);
    }
    let note = if live.is_some() {
        "Draws 60 pictures per second instead of 30, at the normal game speed."
    } else {
        "60 FPS is not available for this game."
    };
    ui.label(RichText::new(note).size(15. * k).color(SUB));
}

fn system(ui: &mut egui::Ui, k: f32, r: &mut settings::RenderOpts, rows: PanelRows) {
    let title = if rows.psx {
        "PlayStation"
    } else if rows.ps2 {
        "PlayStation 2"
    } else if rows.gcn {
        "GameCube"
    } else {
        "System"
    };
    card(ui, k, title, |ui| {
        let auto = if rows.active_scale == 0 {
            "Auto".to_owned()
        } else {
            format!("Auto ({}×)", rows.active_scale)
        };
        if rows.psx {
            available_choice(ui, k, "Internal Resolution", &mut r.internal_scale,
                &psx_upscale_choices(&auto), |level| level <= 1 || rows.hardware_scaling);
            ui.add_enabled_ui(rows.hardware_scaling && r.internal_scale != 1, |ui| {
                render_toggle(ui, "Smart HD Text", &mut r.psx_smart_hd_text, k);
            });
            let note = if !rows.hardware_scaling {
                "Smart HD Text requires the GPU renderer."
            } else if r.internal_scale == 1 {
                "Select Auto or 2× and above to smooth text."
            } else {
                "Smooths bitmap lettering while keeping the original font."
            };
            ui.label(RichText::new(note).size(15. * k).color(SUB));
            if let Some(game) = rows.textures {
                use std::sync::atomic::Ordering;
                ui.add_space(6. * k);
                ui.separator();
                ui.label(RichText::new("HD Textures & Models").strong().size(17. * k));
                if game.root.is_none() {
                    ui.label("The AES data folder is unavailable.");
                    return;
                }
                let mut dump = game.dumping.load(Ordering::Relaxed);
                let mut compare = game.comparing.load(Ordering::Relaxed);
                ui.add_enabled_ui(rows.hardware_scaling && r.internal_scale != 1, |ui| {
                    render_toggle(ui, "Texture replacement", &mut r.psx_hd_textures, k);
                    render_toggle(ui, "Character models", &mut r.psx_character_models, k);
                    ui.add_enabled_ui(r.psx_hd_textures, |ui| {
                        render_toggle(ui, "Compare HD textures", &mut compare, k);
                    });
                    render_toggle(ui, "Dump textures & models", &mut dump, k);
                });
                compare &= rows.hardware_scaling && r.internal_scale != 1 && r.psx_hd_textures;
                game.comparing.store(compare, Ordering::Relaxed);
                game.dumping.store(dump, Ordering::Relaxed);
                let hint = if compare {
                    "Original on the left, HD on the right. Drag the divider or double-click to center it. Display shaders pause during comparison."
                } else if dump {
                    "PNGs go to dump. Detected 3D geometry goes to dump/models as OBJ files. Games may expose only visible faces."
                } else {
                    "Use GPU scaling at 2× or higher. Keep the PNG name and enlarge the whole page by 1–16× in whole steps. Edits reload during play."
                };
                ui.label(RichText::new(hint).size(14. * k).color(SUB));
                ui.horizontal_wrapped(|ui| {
                    if ui.button(RichText::new("Open dumps").size(15. * k)).clicked() { game.open("dump"); }
                    if ui.button(RichText::new("Open models").size(15. * k)).clicked() { game.open("dump/models"); }
                    if ui.button(RichText::new("Open replacements").size(15. * k)).clicked() { game.open("replacements"); }
                });
                let status = game.status.lock().unwrap_or_else(|e| e.into_inner());
                ui.label(RichText::new(format!("{} new textures · {} model files · {} replacements loaded", status.dumped, status.models, status.loaded)).size(14. * k).color(SUB));
                if let Some(err) = &status.model_error {
                    ui.label(RichText::new(err).size(14. * k).color(Color32::from_rgb(255, 191, 132)));
                }
                if let Some(err) = &status.error {
                    ui.label(RichText::new(err).size(14. * k).color(Color32::from_rgb(255, 191, 132)));
                }
            }
            return;
        }
        if rows.ps2 || rows.gcn {
            let all = upscale_choices_to_eight(&auto);
            let (scale, options) = if rows.ps2 {
                (&mut r.ps2_upscale, all.as_slice())
            } else {
                (&mut r.gcn_upscale, gcn::scale_choices(&all, rows.highest_scale))
            };
            available_choice(ui, k, "Internal Resolution", scale, options,
                |level| level <= 1 || rows.hardware_scaling);
            if !rows.hardware_scaling {
                ui.label(RichText::new("Higher resolutions require the core’s GPU renderer.")
                    .size(15. * k).color(SUB));
            }
        }
        if rows.ps2 {
            ui.add_enabled_ui(rows.hardware_scaling, |ui| {
                render_toggle(ui, "Smooth textures", &mut r.ps2_smooth_textures, k);
                render_toggle(ui, "Anti-aliasing", &mut r.ps2_aa, k);
            });
            sixty_patch(ui, rows, k);
        } else if rows.gcn {
            render_toggle(ui, "Smoothing", &mut r.gcn_smooth, k);
            render_toggle(ui, "Anti-aliasing", &mut r.gcn_aa, k);
            render_toggle(ui, "Remove field blur", &mut r.gcn_deblur, k);
            choice(
                ui,
                k,
                "Sharpness",
                &mut r.gcn_sharpness,
                &[(0, "Off"), (1, "Low"), (2, "Medium"), (3, "High")],
            );
            choice(
                ui,
                k,
                "Deinterlacing",
                &mut r.gcn_deinterlace,
                &[
                    (0, "Off"),
                    (1, "Weave"),
                    (2, "Bob"),
                    (3, "Blend"),
                    (4, "Adaptive"),
                ],
            );
        } else if rows.psp {
            choice(
                ui,
                k,
                "Internal Resolution",
                &mut r.psp_upscale,
                &dc_upscale_choices(&auto),
            );
        } else if rows.ps4 {
            let sizes = rows.sizes.cloned().unwrap_or_default();
            let list = sizes.choices();
            let list: Vec<(u8, &str)> = list.iter().map(|(n, name)| (*n, name.as_str())).collect();
            let shown = sizes.shown(r.ps4_upscale);
            let mut size = shown;
            available_choice(ui, k, "Internal Resolution", &mut size, &list, |n| n <= 1 || rows.hardware_scaling);
            if size != shown { r.ps4_upscale = size; }
            available_choice(ui, k, "2D Filter", &mut r.ps4_filter, ARTWORK_FILTERS, |v| v == 0 || rows.hardware_scaling);
            sixty_patch(ui, rows, k);
        } else if rows.xbox {
            available_choice(ui, k, "Internal Resolution", &mut r.xbox_upscale, &upscale_choices_to_eight(&auto),
                |level| level <= 1 || rows.hardware_scaling);
            available_choice(ui, k, "2D Filter", &mut r.xbox_filter, ARTWORK_FILTERS, |v| v == 0 || rows.hardware_scaling);
            if rows.sixty {
                render_toggle(ui, "60 FPS", &mut r.xbox_sixty, k);
            }
            if !rows.hardware_scaling {
                ui.label(RichText::new("Higher resolutions require discs that start from the Xbox firmware.")
                    .size(15. * k).color(SUB));
            }
        } else {
            legacy_system_controls(ui, r, rows, k);
        }
    });
}

fn picture(
    ui: &mut egui::Ui,
    k: f32,
    r: &mut settings::RenderOpts,
    cs: Option<&cap_shader::CaptureShader>,
    anr: bool,
) {
    card(ui, k, "Picture", |ui| {
        choice(
            ui,
            k,
            "Stretch",
            &mut r.stretch,
            &[(0, "Uniform"), (1, "Uniform to Fill"), (2, "Fill")],
        );
        if let Some(cs) = cs {
            ui.add_enabled_ui(!anr, |ui| {
                ui.horizontal(|ui| {
                    ui.set_height(46. * k);
                    row_label(ui, "Shader", k);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let label = if anr {
                            "AruanNR".to_owned()
                        } else if r.shader.is_empty() {
                            "None".to_owned()
                        } else {
                            r.shader.clone()
                        };
                        capture_combo(ui, k, "render-shader", &label, |ui| {
                            ui.selectable_value(&mut r.shader, String::new(), "None");
                            for n in cs.names() {
                                ui.selectable_value(&mut r.shader, n.clone(), n);
                            }
                        });
                    });
                });
            });
            ui.add_space(10. * k);
        }
        render_slider(ui, "Brightness", &mut r.brightness, 0.25, 2., 1., k);
        render_slider(ui, "Saturation", &mut r.saturation, 0., 2., 1., k);
        ui.horizontal(|ui| {
            row_label(ui, "Color tint", k);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button(RichText::new("Reset").size(14. * k)).clicked() {
                    r.tint = [255; 3];
                }
                ui.color_edit_button_srgb(&mut r.tint);
            });
        });
        ui.add_space(10. * k);
        render_toggle(ui, "Remove side pillars", &mut r.remove_pillars, k);
        render_toggle(ui, "Disable VSync", &mut r.disable_vsync, k);
    });
}

fn stats(ui: &mut egui::Ui, k: f32, r: &mut settings::RenderOpts) {
    card(ui, k, "Performance overlay", |ui| {
        render_toggle(ui, "Show stats", &mut r.stats_overlay, k);
        choice(ui, k, "Overlay size", &mut r.overlay_size,
            &[(100, "100%"), (125, "125%"), (150, "150%"), (175, "175%"), (200, "200%")]);
        render_toggle(ui, "Frame time graph", &mut r.frametime_graph, k);
        render_toggle(ui, "GPU information", &mut r.gpu_info, k);
        render_slider(ui, "Opacity", &mut r.overlay_opacity, 0.05, 1., 0.55, k);
    });
}

pub(crate) fn render_panel(
    parent: &mut egui::Ui,
    open: &mut bool,
    r: &mut settings::RenderOpts,
    live: bool,
    cs: Option<&cap_shader::CaptureShader>,
    rows: PanelRows,
    area: Rect,
    alpha: f32,
    interactive: bool,
    _s: f32,
) -> bool {
    if !live {
        *open = false;
    }
    if !*open || !area.is_positive() {
        return false;
    }
    let before = r.clone();
    let mut ui = parent.new_child(
        UiBuilder::new()
            .id_salt("capture-overlay")
            .max_rect(area)
            .layout(Layout::top_down(Align::Min)),
    );
    ui.set_clip_rect(area.intersect(parent.clip_rect()));
    ui.set_opacity(alpha);
    if !interactive {
        ui.disable();
    }
    ui.interact(area, ui.scope_id().with("shade"), Sense::click());
    // Use the active UI theme. The picture tint belongs to the game only.
    let accent = carousel::oxide::highlight(ui.ctx());
    crate::settings_backdrop(ui.painter(), area, crate::song_tint(ui.ctx()));
    let k = (area.width() / 1290.)
        .min(area.height() / 760.)
        .clamp(0.75, 1.55);
    ui.visuals_mut().selection.stroke.color = accent;
    mapping::ice_controls(&mut ui, 9. * k);
    let header = Rect::from_min_size(area.min, Vec2::new(area.width(), 76. * k));
    let p = ui.painter();
    p.rect_filled(header, 0., Color32::from_black_alpha(56));
    p.hline(header.x_range(), header.bottom(), Stroke::new(1., accent.gamma_multiply(0.24)));
    transport::sliders_with_stroke(
        p,
        Rect::from_center_size(
            header.left_center() + Vec2::new(45. * k, 0.),
            Vec2::splat(35. * k),
        ),
        Stroke::new(2. * k, accent),
    );
    p.text(
        header.left_center() + Vec2::new(83. * k, 0.),
        egui::Align2::LEFT_CENTER,
        "Render Settings",
        carousel::oxide::bold(p, 27. * k),
        TEXT,
    );
    if area.width() > 730. * k
        && let Some(((w, h), out)) = rows.frame.zip(rows.output)
    {
        p.text(
            header.right_center() - Vec2::new(95. * k, 0.),
            egui::Align2::RIGHT_CENTER,
            format!("{w} × {h}   →   {:.0} × {:.0}", out.x, out.y),
            FontId::proportional(18. * k),
            SUB,
        );
    }
    let close = Rect::from_center_size(
        header.right_center() - Vec2::new(43. * k, 0.),
        Vec2::splat(42. * k),
    );
    let resp = ui
        .interact(close, ui.scope_id().with("close"), Sense::click())
        .on_hover_text("Close settings");
    if resp.hovered() {
        p.rect_filled(close, 9. * k, accent.gamma_multiply(0.14));
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    for y in [-1., 1.] {
        let delta = Vec2::new(8., 8. * y) * k;
        p.line_segment(
            [close.center() - delta, close.center() + delta],
            Stroke::new(2. * k, accent),
        );
    }
    if resp.clicked() {
        *open = false;
    }
    if area.height() < 90. * k {
        return false;
    }
    let margin = ((area.width() - 1390. * k) * 0.5).max(16. * k);
    let body = Rect::from_min_max(
        header.left_bottom() + Vec2::new(margin, 0.),
        area.max - Vec2::new(margin, 0.),
    );
    let mut inner = ui.new_child(
        UiBuilder::new()
            .max_rect(body)
            .layout(Layout::top_down(Align::Min)),
    );
    inner.set_clip_rect(ui.clip_rect().intersect(body));
    inner.spacing_mut().item_spacing = Vec2::new(16., 3.) * k;
    let enhanced = rows.gcn || rows.ps2 || rows.psx || rows.xbox || rows.ps4;
    let special = enhanced || rows.sat || rows.dc || rows.n64 || rows.psp;
    egui::ScrollArea::vertical()
        .auto_shrink([false; 2])
        .show(&mut inner, |ui| {
            ui.add_space(16. * k);
            if ui.available_width() >= 870. * k {
                ui.columns(2, |cols| {
                    if enhanced {
                        reconstruction(&mut cols[0], k, r, rows, cs);
                    }
                    if special {
                        system(&mut cols[0], k, r, rows);
                    }
                    let anr = anr_picture_active(rows, r, cs);
                    picture(&mut cols[usize::from(special)], k, r, cs, anr);
                    stats(&mut cols[1], k, r);
                });
            } else {
                if enhanced {
                    reconstruction(ui, k, r, rows, cs);
                }
                if special {
                    system(ui, k, r, rows);
                }
                let anr = anr_picture_active(rows, r, cs);
                picture(ui, k, r, cs, anr);
                stats(ui, k, r);
            }
        });
    *r != before
}

/// Whether AruanNR actually takes over the picture for these rows. The
/// Picture card's shader selector is disabled only while it does: PSX
/// must be ready — pending or unsupported keeps the display shader usable.
fn anr_picture_active(
    rows: PanelRows,
    r: &settings::RenderOpts,
    cs: Option<&cap_shader::CaptureShader>,
) -> bool {
    let ready = cs.is_some_and(|s| {
        (rows.gcn || rows.ps2) && s.anr_support().spatial() || rows.psx && s.psx_anr_ready()
    });
    ready && r.anr_enabled && r.anr_strength > 0.
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn render_settings_tracks_theme_independently_of_picture_tint() {
        let ctx = egui::Context::default();
        let mut r = settings::RenderOpts::default();
        r.tint = [100, 160, 225];
        let before = r.clone();
        let area = Rect::from_min_size(Pos2::ZERO, Vec2::new(1290., 760.));
        for tint in [Some(Color32::from_rgb(253, 155, 110)), Some(Color32::LIGHT_GREEN), None] {
            crate::set_song_tint(&ctx, tint);
            let accent = tint.unwrap_or(carousel::oxide::ICE);
            let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(area), ..Default::default() }, |ui| {
                assert!(!render_panel(ui, &mut true, &mut r, true, None,
                    PanelRows::default(), area, 1., true, 1.));
            });
            out.textures_delta.clear();
            assert!(out.shapes.iter().any(|s| matches!(&s.shape, Shape::Rect(m)
                if m.fill == accent && m.rect.width() == 4. && m.rect.height() == 19.)));
            assert!(out.shapes.iter().any(|s| matches!(&s.shape, Shape::Rect(m)
                if m.stroke.color == accent.gamma_multiply(0.24))));
            assert!(r == before);
        }
    }

    #[test]
    fn capture_overlay_covers_the_viewport_and_preserves_settings() {
        for (ps2, gcn) in [(true, false), (false, true), (false, false)] {
            let ctx = egui::Context::default();
            let mut opts = settings::RenderOpts::default();
            opts.anr_enabled = true; // Saved on a device with support.
            let mut open = true;
            for (w, h) in [(1440., 810.), (480., 550.)] {
                let area = Rect::from_min_size(Pos2::new(22., 31.), Vec2::new(w, h));
                let rows = PanelRows {
                    ps2,
                    gcn,
                    ..Default::default()
                };
                let mut out = ctx.run_ui(Default::default(), |ui| {
                    assert!(!render_panel(
                        ui, &mut open, &mut opts, true, None, rows, area, 1., true, 1.
                    ));
                });
                out.textures_delta.clear();
                assert!(out.shapes.iter().any(|s| matches!(&s.shape, Shape::Rect(bg)
                    if bg.rect==area && bg.fill.a()==244)));
                let labels: Vec<_> = out
                    .shapes
                    .iter()
                    .filter_map(|s| match &s.shape {
                        Shape::Text(t) => Some(t.galley.text()),
                        _ => None,
                    })
                    .collect();
                assert_eq!(labels.contains(&"AruanNR"), ps2 || gcn);
                assert!(!labels.contains(&"Smart HD Text"));
                assert!(labels.contains(&"Render Settings"));
                assert!(opts.anr_enabled && opts.anr_temporal, "lost saved GPU preferences");
                if (ps2 || gcn) && w > 1000. {
                    assert!(labels.iter().any(|label| label.contains("unavailable on the current GPU")));
                }
                assert!(open);
                let mut out = ctx.run_ui(Default::default(), |ui| {
                    assert!(!render_panel(
                        ui, &mut open, &mut opts, false, None, rows, area, 1., true, 1.
                    ));
                });
                out.textures_delta.clear();
                assert!(!open);
                open = true;
            }
        }
    }

    #[test]
    fn old_profiles_opt_out_and_new_settings_round_trip() {
        let mut r: settings::RenderOpts = serde_json::from_str("{}").unwrap();
        assert!(!r.anr_enabled);
        assert!(r.anr_temporal);
        assert_eq!(r.anr_strength, 1.);
        r.anr_enabled = true;
        r.anr_strength = 0.61;
        r.ps2_upscale = 2;
        r.shader = "CRT".into();
        let other: settings::RenderOpts =
            serde_json::from_str(&serde_json::to_string(&r).unwrap()).unwrap();
        assert!(other == r);
    }

    #[test]
    fn psx_persists_texture_and_model_options_but_not_dump_or_compare() {
        let ctx = egui::Context::default();
        let mut game = super::super::psx_textures::Game::new(std::path::Path::new("Test.cue"));
        game.root = Some(std::env::temp_dir());
        let rows = PanelRows { psx: true, hardware_scaling: true, textures: Some(&game), ..Default::default() };
        let mut opts = settings::RenderOpts { internal_scale: 2, ..Default::default() };
        let mut frame = |events| {
            let mut out = ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| {
                ui.set_width(480.);
                system(ui, 1., &mut opts, rows);
            });
            out.textures_delta.clear();
            out
        };
        let out = frame(vec![]);
        let mut switches: Vec<_> = out.shapes.iter().filter_map(|s| match &s.shape {
            Shape::Rect(m) if m.rect.size() == Vec2::new(46., 24.) => Some(m.rect.center()),
            _ => None,
        }).collect();
        // The switch's fill and outline share one click target.
        switches.dedup();
        assert_eq!(switches.len(), 5);
        for &pos in &switches[1..] {
            for pressed in [true, false] {
                let _ = frame(vec![egui::Event::PointerMoved(pos), egui::Event::PointerButton {
                    pos, pressed, button: egui::PointerButton::Primary, modifiers: Default::default(),
                }]);
            }
        }
        assert!(game.dumping.load(std::sync::atomic::Ordering::Relaxed));
        assert!(game.comparing.load(std::sync::atomic::Ordering::Relaxed));
        let saved = serde_json::to_string(&opts).unwrap();
        let read: settings::RenderOpts = serde_json::from_str(&saved).unwrap();
        assert!(read.psx_hd_textures);
        assert!(read.psx_character_models);
        assert!(!settings::RenderOpts::default().psx_character_models);
        assert!(!saved.contains("DumpTextures"));
        assert!(!saved.contains("CompareTextures"));
        opts.psx_hd_textures = false;
        let mut out = ctx.run_ui(Default::default(), |ui| system(ui, 1., &mut opts, rows));
        out.textures_delta.clear();
        assert!(!game.comparing.load(std::sync::atomic::Ordering::Relaxed));
    }

    #[test]
    fn psx_smart_hd_text_switch_works_without_anr_and_keeps_native_preference() {
        let ctx = egui::Context::default();
        let mut opts = settings::RenderOpts {
            psx_smart_hd_text: false, anr_enabled: false, ..Default::default()
        };
        let rows = PanelRows { psx: true, hardware_scaling: true, ..Default::default() };
        let frame = |opts: &mut settings::RenderOpts, events| {
            let mut out = ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| {
                ui.set_width(480.);
                system(ui, 1., opts, rows);
            });
            out.textures_delta.clear();
            out
        };
        for (scale, expected) in [(0, true), (1, true), (4, false)] {
            opts.internal_scale = scale;
            let out = frame(&mut opts, vec![]);
            let pos = out.shapes.iter().find_map(|s| match &s.shape {
                Shape::Rect(m) if m.rect.size() == Vec2::new(46., 24.) => Some(m.rect.center()),
                _ => None,
            }).expect("PSX text switch");
            for pressed in [true, false] {
                let _ = frame(&mut opts, vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos, pressed, button: egui::PointerButton::Primary, modifiers: Default::default(),
                    },
                ]);
            }
            assert_eq!(opts.psx_smart_hd_text, expected, "scale {scale}");
            assert!(!opts.anr_enabled);
        }
    }

    #[test]
    fn psx_nr_card_shows_profile_controls_and_keeps_preferences_while_pending() {
        let ctx = egui::Context::default();
        let mut opts = settings::RenderOpts::default();
        // Preferences saved on a supported device; the shader is not
        // ready here (cs None) so every control must stay disabled and
        // the saved values must survive untouched.
        opts.anr_enabled = true;
        opts.anr_strength = 0.7;
        opts.psx_smart_hd_text = true;
        opts.psx_nr_profile = 2;
        opts.psx_nr_text = true;
        opts.psx_nr_dedither = true;
        opts.shader = "CRT_TV".into();
        let saved = opts.clone();
        let rows = PanelRows {
            psx: true,
            ..Default::default()
        };
        let area = Rect::from_min_size(Pos2::new(22., 31.), Vec2::new(1440., 810.));
        let mut open = true;
        let mut out = ctx.run_ui(Default::default(), |ui| {
            assert!(!render_panel(
                ui, &mut open, &mut opts, true, None, rows, area, 1., true, 1.
            ));
        });
        out.textures_delta.clear();
        let labels: Vec<_> = out
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                Shape::Text(t) => Some(t.galley.text()),
                _ => None,
            })
            .collect();
        assert!(labels.contains(&"AruanNR"));
        assert!(labels.contains(&"Profile"));
        assert!(labels.contains(&"Pixel Art"), "saved profile stays shown: {labels:?}");
        assert!(labels.contains(&"Protect text"));
        assert!(labels.contains(&"Reduce dithering"));
        assert!(!labels.contains(&"Temporal reconstruction"), "PSX has no temporal toggle");
        assert!(labels.iter().any(|l| l.contains("Checking GPU support")));
        assert!(labels.contains(&"PlayStation"));
        assert!(labels.contains(&"Smart HD Text"));
        assert!(!labels.contains(&"PlayStation 2"));
        assert!(!anr_picture_active(rows, &opts, None), "pending PSX must not claim the picture");
        assert!(opts == saved, "pending PSX options must keep saved preferences");
        assert!(open);
        // Strength 0 also stops PSX AruanNR from claiming the picture.
        opts.anr_strength = 0.;
        assert!(!anr_picture_active(rows, &opts, None));
    }
}
