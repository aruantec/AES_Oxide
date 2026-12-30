//! Selected game artwork behind the entire ROM carousel.
use super::*;
use crate::emulation::emu_meta;
use std::sync::mpsc;
use std::time::{Duration, SystemTime};

#[derive(Default)]
pub(super) struct Backdrop {
    selected: PathBuf,
    check_at: Option<Instant>,
    stamp: Option<SystemTime>,
    pending: Option<mpsc::Receiver<(PathBuf, Option<egui::ColorImage>)>>,
    texture: Option<egui::TextureHandle>,
    opacity: f32,
    missing: bool,
}

impl Backdrop {
    pub(super) fn paint(
        &mut self,
        p: &egui::Painter,
        rect: Rect,
        path: &Path,
        project: bool,
        alpha: f32,
    ) {
        let now = Instant::now();
        if self.selected != path {
            self.selected = path.to_owned();
            self.texture = None;
            self.opacity = 0.;
            self.missing = false;
            self.stamp = None;
            // Do not decode every game passed during a fling.
            self.check_at = Some(now + Duration::from_millis(85));
        }
        if let Some(rx) = &self.pending {
            match rx.try_recv() {
                Ok((rom, image)) => {
                    self.pending = None;
                    if rom == path {
                        self.missing = image.is_none();
                        self.texture = image.map(|img| {
                            crate::shared_tex::load_tex(
                                p.ctx(),
                                "rom-backdrop",
                                img,
                                egui::TextureOptions::LINEAR,
                            )
                        });
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.pending = None;
                    self.missing = self.texture.is_none();
                },
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        if self.pending.is_none() {
            if let Some(when) = self.check_at
                && when > now
            {
                p.ctx().request_repaint_after(when - now);
            } else {
                // Both the editor and AruanGI commit the metadata last.
                let source = if project { path.to_owned() } else { emu_meta::meta_doc_path(path) };
                let stamp = source.metadata()
                    .and_then(|m| m.modified())
                    .ok();
                self.check_at = Some(now + Duration::from_secs(2));
                if stamp.is_none() {
                    self.missing = true;
                }
                if stamp != self.stamp {
                    self.stamp = stamp;
                    if stamp.is_some() {
                        self.missing = false;
                        let (tx, rx) = mpsc::channel();
                        let ctx = p.ctx().clone();
                        let rom = path.to_owned();
                        self.pending = Some(rx);
                        std::thread::spawn(move || {
                            let image = if project {
                                std::fs::read(&rom).ok().and_then(|b| image::load_from_memory(&b).ok()).map(|img| {
                                    let rgba = img.into_rgba8();
                                    egui::ColorImage::from_rgba_unmultiplied(
                                        [rgba.width() as usize, rgba.height() as usize], rgba.as_raw())
                                })
                            } else { load(&rom) };
                            let _ = tx.send((rom, image));
                            ctx.request_repaint();
                        });
                    } else {
                        self.texture = None;
                    }
                }
            }
        }
        let Some(tex) = &self.texture else { return };
        self.opacity = (self.opacity + p.ctx().input(|i| i.stable_dt.min(0.05)) / 0.32).min(1.);
        if self.opacity < 1. {
            p.ctx().request_repaint();
        }
        p.add(Shape::mesh(background_mesh(rect, tex.id(), tex.size(), alpha * self.opacity)));
    }

    // Wait for the lookup before enabling the fallback. Otherwise a
    // colored light flashes behind every new selection during decoding.
    pub(super) fn needs_glow(&self) -> bool {
        self.missing && self.texture.is_none()
    }
}

// Fill the carousel at its actual aspect ratio. Keep the edges visible
// and dim the lower portion behind the game title and index.
fn background_mesh(rect: Rect, id: egui::TextureId, size: [usize; 2], alpha: f32) -> Mesh {
    let uv = crate::paint::fill_uv(size, rect);
    let mut mesh = Mesh::with_texture(id);
    for (t, opacity) in [(0., 0.24), (0.55, 0.24), (0.76, 0.12), (1., 0.12)] {
        let color = Color32::WHITE.gamma_multiply(alpha * opacity);
        for x in [0., 1.] {
            let at = Vec2::new(x, t);
            mesh.vertices.push(Vertex {
                pos: rect.min + rect.size() * at,
                uv: uv.min + uv.size() * at,
                color,
            });
        }
    }
    for i in [0, 2, 4] {
        mesh.indices.extend_from_slice(&[i, i + 1, i + 2, i + 2, i + 1, i + 3]);
    }
    mesh
}

fn load(rom: &Path) -> Option<egui::ColorImage> {
    let doc = emu_meta::load_meta(rom)?;
    // A picture of the running game says more than its artwork.
    for kind in ["Gameplay", "Banner"] {
        for (i, entry) in doc.images.iter().enumerate() {
            if !entry.kind.eq_ignore_ascii_case(kind) {
                continue;
            }
            let indexed = emu_meta::meta_image_path(rom, i);
            let named =
                indexed.with_file_name(Path::new(&entry.file).file_name().unwrap_or_default());
            for path in [
                Some(named.as_path()),
                (named != indexed).then_some(indexed.as_path()),
            ]
            .into_iter()
            .flatten()
            {
                if let Ok(bytes) = std::fs::read(path)
                    && let Ok(img) = image::load_from_memory(&bytes)
                {
                    // Bound upload size while retaining the original aspect for
                    // resize and shelf transitions. No mask baked into the image.
                    let img = if img.width() > 1920 || img.height() > 1080 {
                        img.resize(1920, 1080, image::imageops::FilterType::Triangle)
                    } else {
                        img
                    };
                    let rgba = img.into_rgba8();
                    return Some(egui::ColorImage::from_rgba_unmultiplied(
                        [rgba.width() as usize, rgba.height() as usize],
                        rgba.as_raw(),
                    ));
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn glow_waits_for_a_confirmed_miss() {
        let mut art = Backdrop::default();
        assert!(!art.needs_glow());
        art.missing = true;
        assert!(art.needs_glow());
        art.missing = false;
        assert!(!art.needs_glow());
    }

    #[test]
    fn artwork_fills_the_view_with_subtle_edges_and_dimmer_labels() {
        for size in [Vec2::new(1200., 750.), Vec2::new(1800., 640.), Vec2::new(540., 900.)] {
            let view = Rect::from_min_size(Pos2::new(32., 80.), size);
            let mesh = background_mesh(view, egui::TextureId::default(), [1600, 900], 1.);
            assert_eq!(mesh.calc_bounds(), view);
            let v = &mesh.vertices;
            let crop = v.last().unwrap().uv - v[0].uv;
            assert!((crop.x * 1600. / (crop.y * 900.) - size.x / size.y).abs() < 0.001);
            assert!(v.iter().all(|p| p.color.a() > 0 && p.color.a() <= 64));
            assert!(v[0].color.a() > v.last().unwrap().color.a());
            let hidden = background_mesh(view, egui::TextureId::default(), [1600, 900], 0.);
            assert!(hidden.vertices.iter().all(|p| p.color.a() == 0));
        }
    }

    #[test]
    fn gameplay_first_then_banner_then_plain_glow() {
        let rom = Path::new("aes-test-backdrop-selection.gcm");
        let mut doc = emu_meta::RomMetaDoc::default();
        for (i, kind) in ["Gameplay", "Banner"].into_iter().enumerate() {
            let path = emu_meta::meta_image_path(rom, i);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let color = if i == 0 {
                [0u8, 255, 0, 255]
            } else {
                [255, 0, 0, 255]
            };
            image::RgbaImage::from_pixel(160, 90, image::Rgba(color))
                .save_with_format(&path, image::ImageFormat::Png)
                .unwrap();
            doc.images.push(emu_meta::MetaImageRef {
                kind: kind.into(),
                file: path.file_name().unwrap().to_string_lossy().into(),
            });
        }
        emu_meta::save_meta(rom, &doc).unwrap();
        let img = load(rom).unwrap();
        assert_eq!(img[(0, 45)], Color32::GREEN);
        assert_eq!(img[(159, 89)], Color32::GREEN);
        std::fs::write(emu_meta::meta_image_path(rom, 0), b"bad image").unwrap();
        assert_eq!(load(rom).unwrap()[(80, 45)], Color32::RED);
        for i in 0..2 {
            std::fs::remove_file(emu_meta::meta_image_path(rom, i)).unwrap();
        }
        assert!(load(rom).is_none());
        std::fs::remove_file(emu_meta::meta_doc_path(rom)).unwrap();
    }
}
