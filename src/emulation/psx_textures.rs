//! PSX texture packs. The core owns page identity and background I/O.
//! AES supplies a PNG codec, session controls and the device-local cache.
use aruanpsx::{gpu::{HwOp, HwPrim}, textures::{Pack, PngCodec, Replacement, TextureId, TexturePage, TexturePages, Update}};
use eframe::egui_wgpu::wgpu;
use image::{ImageDecoder, ImageEncoder};
use std::{
    collections::HashMap, fs, io::BufReader, path::{Path, PathBuf},
    sync::{Arc, Mutex, atomic::{AtomicBool, Ordering}}, time::Instant,
};

#[derive(Default)]
pub(super) struct Status {
    pub dumped: usize,
    pub models: usize,
    pub model_error: Option<String>,
    pub loaded: usize,
    pub error: Option<String>,
}

pub(crate) struct Game {
    pub(super) root: Option<PathBuf>,
    pub(super) dumping: AtomicBool,
    pub(super) comparing: AtomicBool,
    pub(super) status: Mutex<Status>,
}

impl Game {
    pub fn new(game: &Path) -> Self {
        let mut stem = game.file_stem().unwrap_or_default();
        if stem.eq_ignore_ascii_case("eboot") {
            if let Some(dir) = game.parent().and_then(Path::file_name) { stem = dir; }
        }
        let name = stem.to_string_lossy();
        let name = name.trim_matches(['.', ' ']);
        let root = super::psx::handler_dir().map(|d| d.join("textures")
            .join(if name.is_empty() { "disc" } else { name }));
        Self { root, dumping: AtomicBool::new(false), comparing: AtomicBool::new(false), status: Mutex::default() }
    }

    fn folder_path(&self, folder: &str) -> Option<PathBuf> {
        // Windows file APIs accept a slash in a nested relative path, but
        // Explorer can interpret it as a switch and open Documents instead.
        Some(self.root.as_ref()?.join(folder).components().collect())
    }

    pub fn open(&self, folder: &str) {
        let Some(dir) = self.folder_path(folder) else { return };
        let manager = if cfg!(windows) { "explorer.exe" }
            else if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
        if let Err(e) = fs::create_dir_all(&dir)
            .and_then(|_| std::process::Command::new(manager).arg(&dir).spawn()) {
            self.status.lock().unwrap_or_else(|e| e.into_inner()).error = Some(e.to_string());
        }
    }
}

#[test]
fn psx_model_folder_uses_native_separators_for_explorer() {
    let mut game = Game::new(Path::new("Test.cue"));
    let root = std::env::temp_dir().join("Final Fantasy VIII (USA) (Disc 1)");
    game.root = Some(root.clone());
    let dir = game.folder_path("dump/models").unwrap();
    // Path equality alone normalizes both separators on Windows.
    assert_eq!(dir.as_os_str(), root.join("dump").join("models").as_os_str());
}

type ModelJob = (aruanpsx::models::dump::ModelFrame, aruanpsx::models::PoseHistory);

pub(super) fn model_writer(game: &Arc<Game>) -> Option<std::sync::mpsc::SyncSender<ModelJob>> {
    let root = game.root.clone()?;
    let (tx, rx) = std::sync::mpsc::sync_channel::<ModelJob>(2);
    let worker = game.clone();
    if let Err(e) = std::thread::Builder::new().name("PSX model export".into()).spawn(move || {
        let mut exporter = aruanpsx::models::dump::Exporter::new(&root);
        for (frame, poses) in rx {
            let result = exporter.save(&root, &Png, frame, &poses);
            let mut status = worker.status.lock().unwrap_or_else(|e| e.into_inner());
            match result {
                Ok(n) => status.models += n,
                Err(e) => status.model_error = Some(e.to_string()),
            }
        }
    }) {
        game.status.lock().unwrap_or_else(|e| e.into_inner()).model_error = Some(e.to_string());
        return None;
    }
    Some(tx)
}

struct Png;
impl PngCodec for Png {
    fn encode(&self, rgba: &[u8]) -> Result<Vec<u8>, String> {
        let mut bytes = vec![];
        image::codecs::png::PngEncoder::new(&mut bytes)
            .write_image(rgba, 256, 256, image::ExtendedColorType::Rgba8).map_err(|e| e.to_string())?;
        Ok(bytes)
    }

    fn decode(&self, path: &Path) -> Result<Replacement, String> {
        let file = fs::File::open(path).map_err(|e| e.to_string())?;
        let decoder = image::ImageReader::with_format(BufReader::new(file), image::ImageFormat::Png)
            .into_decoder().map_err(|e| e.to_string())?;
        let (w,h) = decoder.dimensions();
        if TexturePage::replacement_scale(w,h).is_none() {
            return Err("Use a square PNG with sides divisible by 256, up to 4096 px.".to_string());
        }
        let rgba = image::DynamicImage::from_decoder(decoder)
            .map_err(|e| e.to_string())?.into_rgba8().into_raw();
        Ok(Replacement { side: w, rgba })
    }
}

pub(super) fn upload(device: &wgpu::Device, queue: &wgpu::Queue, layout: &wgpu::BindGroupLayout,
                     side: u32, rgba: &[u8]) -> wgpu::BindGroup {
    use wgpu::util::{DeviceExt, TextureDataOrder};
    let texture = device.create_texture_with_data(queue, &wgpu::TextureDescriptor {
        label: Some("PSX texture replacement"),
        size: wgpu::Extent3d { width: side, height: side, depth_or_array_layers: 1 },
        mip_level_count: 1, sample_count: 1, dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm, usage: wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    }, TextureDataOrder::LayerMajor, rgba);
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("PSX replacement binding"), layout,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: wgpu::BindingResource::TextureView(&texture.create_view(&Default::default())),
        }],
    })
}

struct Entry {
    binding: wgpu::BindGroup,
    bytes: usize,
    used: u64,
}

#[derive(Default)]
pub(super) struct Renderer {
    game: Option<Arc<Game>>,
    pages: Option<TexturePages>,
    pack: Option<Pack>,
    pub(super) models: Option<aruanpsx::models::Models>,
    rig_pixels: Vec<Replacement>,
    pub(super) rig_textures: Vec<wgpu::BindGroup>,
    cast_pixels: Option<image::RgbaImage>,
    pub(super) cast_texture: Option<wgpu::BindGroup>,
    cache: HashMap<TextureId, Entry>,
    replace: bool,
    characters: bool,
    pub(super) enhance: bool,
    dump: bool,
    frame: u64,
    now: Option<Instant>,
}

// Keep the four source pages unchanged. Combine in GPU memory layout
// so depth-sorted triangles across materials stay in a single draw.
fn read_imports(dir: &Path, models: &mut aruanpsx::models::Models) -> Result<Vec<u8>, String> {
    let mut atlas = vec![0; 2048 * 2048 * 4];
    for (page, (x, y, side)) in [(0,0,1024), (1024,0,512), (1536,0,512), (1024,512,512)]
        .into_iter().enumerate() {
        let image = Png.decode(&dir.join(format!("{page}.png")))?;
        if image.side as usize != side { return Err(format!("Invalid size on page {page}")); }
        for (row, data) in image.rgba.chunks_exact(4*side).enumerate() {
            let start = 4*((y+row)*2048+x);
            atlas[start..start+data.len()].copy_from_slice(data);
        }
    }
    models.load_imports(&dir.join("rig.bin")).map_err(|e| e.to_string())?;
    Ok(atlas)
}

fn read_cast(root: &Path, models: &mut aruanpsx::models::Models) -> Result<image::RgbaImage, String> {
    let file = fs::File::open(root.join("faces.png")).map_err(|e| e.to_string())?;
    let decoder = image::ImageReader::with_format(BufReader::new(file), image::ImageFormat::Png)
        .into_decoder().map_err(|e| e.to_string())?;
    let (w, h) = decoder.dimensions();
    if w != h || !(3..=4096).contains(&w) {
        return Err("Invalid cast atlas dimensions".to_string());
    }
    let pixels = image::DynamicImage::from_decoder(decoder)
        .map_err(|e| e.to_string())?.into_rgba8();
    models.load_cast(&root.join("cast.psxc")).map_err(|e| e.to_string())?;
    Ok(pixels)
}

impl Renderer {
    pub fn configure(&mut self, game: &Arc<Game>, replace: bool, characters: bool) {
        let dump = game.dumping.load(Ordering::Relaxed);
        if self.game.as_ref().is_none_or(|old| !Arc::ptr_eq(old, game)) {
            *self = Self { game: Some(game.clone()), ..Default::default() };
        } else if (self.replace, self.dump, self.characters) == (replace, dump, characters) { return; }
        self.enhance = replace && game.root.as_ref()
            .is_some_and(|dir| dir.join("replacements/tiles-2x.psxt").is_file());
        let models_changed = self.characters != characters;
        self.characters = characters;
        self.replace = replace;
        self.dump = dump;
        let mut status = game.status.lock().unwrap_or_else(|e| e.into_inner());
        status.error = None;
        if models_changed {
            self.models = None;
            self.rig_pixels.clear();
            self.rig_textures.clear();
            self.cast_pixels = None;
            self.cast_texture = None;
            if characters && let Some(root) = &game.root {
                let path = root.join("replacements/models.psxm");
                match aruanpsx::models::Models::load(&path) {
                    Ok(mut models) => {
                        let dir = root.join("replacements/cast");
                        if dir.join("cast.psxc").is_file() {
                            match read_cast(&dir, &mut models) {
                                Ok(pixels) => self.cast_pixels = Some(pixels),
                                Err(e) => status.error = Some(format!("cast: {e}")),
                            }
                        }
                        let imports = dir.join("imports");
                        if self.cast_pixels.is_some() && imports.join("rig.bin").is_file() {
                            match read_imports(&imports, &mut models) {
                                Ok(rgba) => self.rig_pixels.push(Replacement { side: 2048, rgba }),
                                Err(e) => status.error = Some(format!("imported rig: {e}")),
                            }
                        }
                        // Optional atlas per additional field actor. Bind only
                        // after both the texture and the geometry validate.
                        if let Ok(files) = fs::read_dir(imports.join("actors")) {
                            let mut paths: Vec<_> = files.flatten().map(|f| f.path())
                                .filter(|p| p.extension().is_some_and(|x| x == "rig")).collect();
                            paths.sort();
                            let mut used: usize = 0;
                            for path in paths {
                                let result = Png.decode(&path.with_extension("png")).and_then(|image| {
                                    if used + image.rgba.len() > 256 * 1024 * 1024 {
                                        return Err("Actor texture budget exceeded".to_owned());
                                    }
                                    models.load_actor(&path, image.side, self.rig_pixels.len())
                                        .map_err(|e| e.to_string())?;
                                    used += image.rgba.len();
                                    self.rig_pixels.push(image);
                                    Ok(())
                                });
                                if let Err(e) = result { status.error = Some(format!("{}: {e}", path.display())); }
                            }
                        }
                        self.models = Some(models);
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => status.error = Some(format!("models.psxm: {e}")),
                }
            }
        }
        if !replace {
            if let Some(pack) = &mut self.pack {
                for &id in self.cache.keys() { pack.evict(id); }
            }
            self.cache.clear();
            status.loaded = 0;
        }
        if !replace && !dump {
            self.pack = None;
        } else if let Some(root) = game.root.clone().filter(|_| self.pack.is_none()) {
            match Pack::new(root, Png) {
                Ok(pack) => self.pack = Some(pack),
                Err(e) => status.error = Some(e.to_string()),
            }
        }
    }

    pub fn begin(&mut self, device: &wgpu::Device, queue: &wgpu::Queue,
                 layout: &wgpu::BindGroupLayout, vram: &[u16]) {
        let Some(game) = &self.game else { return };
        for pixels in self.rig_pixels.drain(..) {
            self.rig_textures.push(upload(device, queue, layout, pixels.side, &pixels.rgba));
        }
        if let Some(pixels) = self.cast_pixels.take() {
            self.cast_texture = Some(upload(device, queue, layout, pixels.width(), pixels.as_raw()));
        }
        // The published seed is valid only on the first frame. Keep the mirror
        // current even if the user enables dumping halfway through a game.
        self.pages.get_or_insert_with(|| TexturePages::new(vram));
        let Some(pack) = &mut self.pack else { return };
        self.now = Some(Instant::now());
        self.frame += 1;
        let mut status = game.status.lock().unwrap_or_else(|e| e.into_inner());
        // Drain a bounded batch so the visible pages of a newly loaded
        // area can arrive together. Keep memory bounded for 4K PNGs.
        let mut uploaded = 0;
        while uploaded < 16 * 1024 * 1024 && let Some(update) = pack.poll() {
            match update {
                Update::Dumped => status.dumped += 1,
                Update::Error(id, e) => {
                    if let Some(id) = id { self.cache.remove(&id); }
                    status.error = Some(e);
                }
                Update::Remove(id) => { self.cache.remove(&id); }
                Update::Replace(id, image) => {
                    if !self.replace { pack.evict(id); continue; }
                    self.cache.remove(&id);
                    let bytes = image.rgba.len();
                    let mut size = self.cache.values().map(|e| e.bytes).sum::<usize>();
                    while size + bytes > 256 * 1024 * 1024 {
                        let Some((&old, _)) = self.cache.iter().min_by_key(|(_, e)| e.used) else { break };
                        size -= self.cache.remove(&old).unwrap().bytes;
                        pack.evict(old);
                    }
                    let binding = upload(device, queue, layout, image.side, &image.rgba);
                    self.cache.insert(id, Entry { binding, bytes, used: self.frame });
                    status.error = None;
                    uploaded += bytes;
                }
            }
        }
        status.loaded = self.cache.len();
    }

    pub(super) fn reseed(&mut self) { self.pages = None; }

    pub fn write(&mut self, op: &HwOp) {
        if let Some(pages) = &mut self.pages { pages.write(op); }
    }

    pub fn lookup(&mut self, prim: &HwPrim) -> Option<wgpu::BindGroup> {
        let pack = self.pack.as_mut()?;
        let page = self.pages.as_mut()?.lookup(prim)?;
        pack.observe(page, self.replace, self.dump, self.now?);
        let entry = self.cache.get_mut(&page.id)?;
        entry.used = self.frame;
        Some(entry.binding.clone())
    }
}
