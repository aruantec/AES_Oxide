//! Artwork inside the ROM carousel's colored light.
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
}

impl Backdrop {
    pub(super) fn paint(
        &mut self,
        p: &egui::Painter,
        rect: Rect,
        center: Pos2,
        path: &Path,
        alpha: f32,
    ) {
        let now = Instant::now();
        if self.selected != path {
            self.selected = path.to_owned();
            self.texture = None;
            self.opacity = 0.;
            self.stamp = None;
            // Do not decode every game passed during a fling.
            self.check_at = Some(now + Duration::from_millis(85));
        }
        if let Some(rx) = &self.pending {
            match rx.try_recv() {
                Ok((rom, image)) => {
                    self.pending = None;
                    if rom == path {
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
                Err(mpsc::TryRecvError::Disconnected) => self.pending = None,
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
                let stamp = emu_meta::meta_doc_path(path)
                    .metadata()
                    .and_then(|m| m.modified())
                    .ok();
                self.check_at = Some(now + Duration::from_secs(2));
                if stamp != self.stamp {
                    self.stamp = stamp;
                    if stamp.is_some() {
                        let (tx, rx) = mpsc::channel();
                        let ctx = p.ctx().clone();
                        let rom = path.to_owned();
                        self.pending = Some(rx);
                        std::thread::spawn(move || {
                            let image = load(&rom);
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
        let height = rect.height().min(rect.width() * 0.58);
        let size = Vec2::new(height * 16. / 9., height);
        let pos = center.lerp(rect.center(), 0.55);
        p.image(
            tex.id(),
            Rect::from_center_size(pos, size),
            Rect::from_min_max(Pos2::ZERO, Pos2::new(1., 1.)),
            Color32::WHITE.gamma_multiply(alpha * self.opacity),
        );
    }
}

fn load(rom: &Path) -> Option<egui::ColorImage> {
    let doc = emu_meta::load_meta(rom)?;
    for kind in ["Banner", "Gameplay"] {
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
                    return Some(feather(img));
                }
            }
        }
    }
    None
}

// Precompute the elliptical fade once. Keep the image just visible at
// the sides of the box and let the existing cover color show through.
fn feather(img: image::DynamicImage) -> egui::ColorImage {
    let w = img.width().min(896).max(16);
    let h = w * 9 / 16;
    let mut rgba = img
        .resize_to_fill(w, h, image::imageops::FilterType::Triangle)
        .into_rgba8();
    for (x, y, pixel) in rgba.enumerate_pixels_mut() {
        let u = (2. * x as f32 / (w - 1) as f32) - 1.;
        let v = (2. * y as f32 / (h - 1) as f32) - 1.;
        let mask = (1. - u * u - v * v).max(0.);
        pixel[3] = (pixel[3] as f32 * 0.22 * mask * mask) as u8;
    }
    egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], rgba.as_raw())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn banner_first_then_gameplay_then_plain_glow() {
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
        assert_eq!(img[(0, 45)].a(), 0);
        assert!(img[(80, 45)].r() > 0 && img[(80, 45)].a() <= 57);
        assert!(img[(40, 45)].a() < img[(80, 45)].a());
        std::fs::write(emu_meta::meta_image_path(rom, 1), b"bad image").unwrap();
        assert!(load(rom).unwrap()[(80, 45)].g() > 0);
        for i in 0..2 {
            std::fs::remove_file(emu_meta::meta_image_path(rom, i)).unwrap();
        }
        assert!(load(rom).is_none());
        std::fs::remove_file(emu_meta::meta_doc_path(rom)).unwrap();
    }
}
