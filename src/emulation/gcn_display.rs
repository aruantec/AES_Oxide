//! Cross-device RGBA handoff. The surface queue stays on the UI thread.
//! The cores draw with Vulkan. Only the window needs DX12, for the pictures of
//! external emulators. DX12 is also the fallback of a driver without the sharing.
//! A writer publishes after its COPY completes. The UI holds its lease
//! through retirement of the read on the other queue.
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering::Relaxed},
    mpsc,
};
use std::time::{Duration, Instant};
use wgpu::{Device, Queue, Texture, TextureUses};
use windows::Wdk::Graphics::Direct3D::{
    D3DKMT_CLOSEADAPTER, D3DKMT_NODE_PERFDATA, D3DKMT_OPENADAPTERFROMLUID, D3DKMT_QUERYADAPTERINFO, D3DKMTCloseAdapter,
    D3DKMTOpenAdapterFromLuid, D3DKMTQueryAdapterInfo, KMTQAITYPE_NODEPERFDATA,
};
use windows::Win32::{
    Foundation::CloseHandle,
    Graphics::{Direct3D12::*, Dxgi::Common::*, Dxgi::*},
};

struct Slot {
    writer: Texture,
    reader: Arc<Texture>,
}

// The guest alternates long draw fields and short repeat fields. Keep
// completed copies on a small, clocked queue so a long field cannot
// cause the next one to be thrown away by a catch-up heuristic.
type Publish = Box<dyn FnOnce(Arc<Texture>) + Send>;

enum Message {
    Picture {
        copy: Option<wgpu::SubmissionIndex>,
        reader: Arc<Texture>,
        due: Option<Instant>,
        publish: Publish,
    },
    Drain(mpsc::Sender<()>),
}

// After an overrun a burst of already-due copies would overwrite the
// last texture before the UI can consume it. Recover at most twice as
// fast as NTSC, returning to the absolute clock as soon as possible.
fn release_time(due: Instant, last: Option<Instant>) -> Instant {
    last.map_or(due, |t| due.max(t + Duration::from_millis(8)))
}

#[test]
fn gamecube_late_scanouts_recover_without_a_burst() {
    let t = Instant::now();
    let ms = Duration::from_millis;
    assert_eq!(release_time(t, None), t);
    let late = release_time(t + ms(16), Some(t + ms(25)));
    assert_eq!(late, t + ms(33));
    let next = release_time(t + ms(32), Some(late));
    assert_eq!(next, t + ms(41));
    assert_eq!(release_time(t + ms(50), Some(next)), t + ms(50));
}

fn presenter(device: Device, rx: mpsc::Receiver<Message>) {
    let mut last = None;
    while let Ok(message) = rx.recv() {
        match message {
            Message::Picture { copy, reader, due, publish } => {
                if let Some(idx) = copy {
                    if device.poll(wgpu::PollType::Wait {
                        submission_index: Some(idx),
                        timeout: Some(Duration::from_secs(5)),
                    }).is_err() {
                        return;
                    }
                }
                if let Some(due) = due {
                    let release = release_time(due, last);
                    std::thread::sleep(release.saturating_duration_since(Instant::now()));
                }
                publish(reader);
                last = due.map(|_| Instant::now());
            }
            Message::Drain(done) => {
                last = None;
                let _ = done.send(());
            }
        }
    }
}

/// Adds up how long the graphics chip still works on each picture after the processor is
/// done with it. A picture that has to wait for the one before counts from there.
struct Watch {
    tx: mpsc::Sender<(wgpu::SubmissionIndex, Instant)>,
    total: Arc<AtomicU64>,
}
impl Watch {
    fn start(device: Device) -> Option<Self> {
        let (tx, rx) = mpsc::channel::<(wgpu::SubmissionIndex, Instant)>();
        let total = Arc::<AtomicU64>::default();
        let sum = total.clone();
        std::thread::Builder::new().name("gcn-gpu-time".into()).spawn(move || {
            let mut last = None;
            while let Ok((id, sent)) = rx.recv() {
                let wait = wgpu::PollType::Wait {
                    submission_index: Some(id),
                    timeout: Some(Duration::from_secs(5)),
                };
                if device.poll(wait).is_err() {
                    return;
                }
                let done = Instant::now();
                let from = last.map_or(sent, |l: Instant| l.max(sent));
                sum.fetch_add(done.saturating_duration_since(from).as_nanos() as u64, Relaxed);
                last = Some(done);
            }
        }).ok()?;
        Some(Self { tx, total })
    }
}

pub(crate) struct Display {
    watch: Option<Watch>,
    device: Device,
    queue: Queue,
    ui: Device,
    slots: Vec<Slot>,
    tx: mpsc::SyncSender<Message>,
    last: Option<(u64, Arc<Texture>)>,
    idle: bool,
}

pub(super) fn block_on<F: std::future::Future>(f: F) -> F::Output {
    struct Notify(std::thread::Thread);
    impl std::task::Wake for Notify {
        fn wake(self: Arc<Self>) {
            self.0.unpark()
        }
    }
    let waker = std::task::Waker::from(Arc::new(Notify(std::thread::current())));
    let mut context = std::task::Context::from_waker(&waker);
    let mut task = std::pin::pin!(f);
    loop {
        match task.as_mut().poll(&mut context) {
            std::task::Poll::Ready(result) => return result,
            std::task::Poll::Pending => std::thread::park(),
        }
    }
}

/// Tells how full the video memory is.
pub struct VideoMemory(IDXGIAdapter3);
impl VideoMemory {
    /// Whether this program has nearly all that the system leaves to it. Beyond that
    /// textures move to the main memory and every picture takes many times as long.
    pub fn full(&self) -> bool {
        let mut info = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
        // SAFETY: fills a local structure.
        let known = unsafe { self.0.QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut info) };
        known.is_ok() && info.Budget > 0 && info.CurrentUsage as f64 > info.Budget as f64 * 0.95
    }
}

/// The clock of the graphics chip that shows the pictures.
pub struct ChipClock(u32);
impl ChipClock {
    fn open(ui: &Device) -> Option<Self> {
        // SAFETY: fills a local structure. The handle is closed once, see `drop`.
        unsafe {
            let luid = dx(ui)?.GetAdapterLuid();
            let mut info = D3DKMT_OPENADAPTERFROMLUID { AdapterLuid: luid, ..Default::default() };
            D3DKMTOpenAdapterFromLuid(&mut info).is_ok().then_some(Self(info.hAdapter))
        }
    }
    /// Which share of its highest clock the chip runs at now. It lowers the clock when it has
    /// little to do, and needs longer for the same work then.
    pub fn share(&self) -> Option<f64> {
        let mut data = D3DKMT_NODE_PERFDATA::default();
        let mut query = D3DKMT_QUERYADAPTERINFO {
            hAdapter: self.0,
            Type: KMTQAITYPE_NODEPERFDATA,
            pPrivateDriverData: (&raw mut data).cast(),
            PrivateDriverDataSize: size_of_val(&data) as u32,
        };
        // SAFETY: the structure belongs to this kind of question and outlives the call.
        let known = unsafe { D3DKMTQueryAdapterInfo(&mut query) }.is_ok();
        (known && data.Frequency > 0 && data.MaxFrequency > 0).then(|| data.Frequency as f64 / data.MaxFrequency as f64)
    }
}
impl Drop for ChipClock {
    fn drop(&mut self) {
        // SAFETY: the handle is this one's own.
        let _ = unsafe { D3DKMTCloseAdapter(&D3DKMT_CLOSEADAPTER { hAdapter: self.0 }) };
    }
}

/// What the driver has made of pipelines, in a file from one session to the next.
pub struct PipelineFile {
    cache: wgpu::PipelineCache,
    path: std::path::PathBuf,
    size: usize,
}
impl PipelineFile {
    /// Files of another graphics chip or driver start again.
    pub fn open(device: &Device, path: std::path::PathBuf) -> Option<Self> {
        if !device.features().contains(wgpu::Features::PIPELINE_CACHE) {
            return None;
        }
        let data = std::fs::read(&path).ok();
        // SAFETY: the data comes from `save`. wgpu checks its head against the driver.
        let cache = unsafe {
            device.create_pipeline_cache(&wgpu::PipelineCacheDescriptor {
                label: Some("pipelines"),
                data: data.as_deref(),
                fallback: true,
            })
        };
        Some(Self { cache, path, size: data.map_or(0, |data| data.len()) })
    }
    pub fn cache(&self) -> wgpu::PipelineCache {
        self.cache.clone()
    }
    /// Writes the file if there is something new.
    pub fn save(&mut self) -> std::io::Result<()> {
        let Some(data) = self.cache.get_data().filter(|data| data.len() != self.size) else { return Ok(()) };
        if let Some(folder) = self.path.parent() {
            std::fs::create_dir_all(folder)?;
        }
        let new = self.path.with_extension(format!("{}.tmp", std::process::id()));
        std::fs::write(&new, &data)?;
        std::fs::rename(&new, &self.path)?;
        self.size = data.len();
        Ok(())
    }
}

/// The Vulkan adapter that is the same graphics chip as the DX12 device.
fn vulkan_adapter(instance: &wgpu::Instance, target: &ID3D12Device) -> Option<wgpu::Adapter> {
    use wgpu::hal::api::Vulkan;
    // SAFETY: reads properties only.
    let luid = unsafe { target.GetAdapterLuid() };
    let wanted = [luid.LowPart.to_ne_bytes(), luid.HighPart.to_ne_bytes()].concat();
    let all = block_on(instance.enumerate_adapters(wgpu::Backends::VULKAN));
    all.into_iter().find(|adapter| {
        if !adapter.features().contains(wgpu::Features::VULKAN_EXTERNAL_MEMORY_WIN32) {
            return false;
        }
        // SAFETY: the instance and the physical device live as long as the adapter.
        unsafe {
            let Some(hal) = adapter.as_hal::<Vulkan>() else { return false };
            let mut id = ash::vk::PhysicalDeviceIDProperties::default();
            let mut all = ash::vk::PhysicalDeviceProperties2::default().push_next(&mut id);
            hal.shared_instance()
                .raw_instance()
                .get_physical_device_properties2(hal.raw_physical_device(), &mut all);
            id.device_luid_valid == ash::vk::TRUE && id.device_luid[..] == wanted[..]
        }
    })
}

/// Opens a shared DX12 texture in a Vulkan device as the target of copies.
fn open_in_vulkan(
    device: &Device,
    handle: windows::Win32::Foundation::HANDLE,
    size: wgpu::Extent3d,
) -> Option<Texture> {
    use ash::vk;
    use wgpu::hal::{MemoryFlags, TextureDescriptor, api::Vulkan, vulkan::TextureMemory};
    const KIND: vk::ExternalMemoryHandleTypeFlags =
        vk::ExternalMemoryHandleTypeFlags::D3D12_RESOURCE;
    let (format, dimension) = (wgpu::TextureFormat::Rgba8Unorm, wgpu::TextureDimension::D2);
    // SAFETY: the image describes the resource behind the handle. An import does not take
    // the handle over. wgpu owns the image and its memory once they are wrapped, and
    // before that every error path destroys them.
    unsafe {
        let hal = device.as_hal::<Vulkan>()?;
        let raw = hal.raw_device();
        let instance = hal.shared_instance().raw_instance();
        let mut external = vk::ExternalMemoryImageCreateInfo::default().handle_types(KIND);
        let info = vk::ImageCreateInfo::default()
            .image_type(vk::ImageType::TYPE_2D)
            .format(vk::Format::R8G8B8A8_UNORM)
            .extent(vk::Extent3D { width: size.width, height: size.height, depth: 1 })
            .mip_levels(1)
            .array_layers(1)
            .samples(vk::SampleCountFlags::TYPE_1)
            .tiling(vk::ImageTiling::OPTIMAL)
            .usage(vk::ImageUsageFlags::TRANSFER_SRC | vk::ImageUsageFlags::TRANSFER_DST)
            .push_next(&mut external);
        let image = raw.create_image(&info, None).ok()?;
        let memory = (|| {
            let win32 = ash::khr::external_memory_win32::Device::new(instance, raw);
            let mut allowed = vk::MemoryWin32HandlePropertiesKHR::default();
            win32.get_memory_win32_handle_properties(KIND, handle.0 as _, &mut allowed).ok()?;
            let need = raw.get_image_memory_requirements(image);
            let bits = need.memory_type_bits & allowed.memory_type_bits;
            let types = instance.get_physical_device_memory_properties(hal.raw_physical_device());
            let local = vk::MemoryPropertyFlags::DEVICE_LOCAL;
            let list = types.memory_types_as_slice().iter().enumerate();
            let kind = list
                .filter(|(i, _)| bits >> i & 1 != 0)
                .max_by_key(|(_, t)| t.property_flags.contains(local))?
                .0;
            let mut own = vk::MemoryDedicatedAllocateInfo::default().image(image);
            let mut import = vk::ImportMemoryWin32HandleInfoKHR::default()
                .handle_type(KIND)
                .handle(handle.0 as _);
            import.p_next = std::ptr::from_mut(&mut own).cast();
            let info = vk::MemoryAllocateInfo::default()
                .allocation_size(need.size)
                .memory_type_index(kind as u32)
                .push_next(&mut import);
            let memory = raw.allocate_memory(&info, None).ok()?;
            if raw.bind_image_memory(image, memory, 0).is_err() {
                raw.free_memory(memory, None);
                return None;
            }
            Some(memory)
        })();
        let Some(memory) = memory else {
            raw.destroy_image(image, None);
            return None;
        };
        let label = Some("Shared scanout");
        let desc = TextureDescriptor {
            label,
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension,
            format,
            usage: TextureUses::COPY_SRC | TextureUses::COPY_DST,
            memory_flags: MemoryFlags::empty(),
            view_formats: vec![],
        };
        let texture = hal.texture_from_raw(image, &desc, None, TextureMemory::Dedicated(memory));
        drop(hal);
        Some(device.create_texture_from_hal::<Vulkan>(
            texture,
            &wgpu::TextureDescriptor {
                label,
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension,
                format,
                usage: wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            },
            TextureUses::UNINITIALIZED,
        ))
    }
}

fn dx(device: &Device) -> Option<ID3D12Device> {
    // SAFETY: retain a COM reference and leave the wgpu-owned queue alone.
    unsafe {
        Some(
            device
                .as_hal::<wgpu::hal::api::Dx12>()?
                .raw_device()
                .clone(),
        )
    }
}

impl Display {
    pub fn open(ui: Device) -> Option<Self> {
        Self::open_with(ui, |_| Default::default())
    }
    /// Widest and highest picture that the window can show.
    pub fn limit(&self) -> u32 {
        self.ui.limits().max_texture_dimension_2d
    }
    /// The Wii U renderer needs more of the device than the others.
    pub fn open_wiiu(ui: Device) -> Option<Self> {
        Self::open_with(ui, |adapter| wgpu::DeviceDescriptor {
            label: Some("Wii U"),
            required_features: aruangcx::wiiu::gpu_features(adapter),
            required_limits: aruangcx::wiiu::gpu_limits(adapter),
            ..Default::default()
        })
    }
    /// The renderer of the original Xbox draws on this device.
    pub fn open_xbox(ui: Device) -> Option<Self> {
        Self::open_with(ui, |adapter| wgpu::DeviceDescriptor {
            label: Some("Xbox"),
            required_features: aruanbox::nv::render::features(adapter),
            required_limits: aruanbox::nv::render::limits(adapter),
            ..Default::default()
        })
    }
    /// The renderer of the PS4 draws on this device and needs its adapter, too. It only
    /// knows Vulkan, and checks the arguments of indirect draws on its own.
    pub fn open_ps4(ui: Device) -> Option<(Self, wgpu::Adapter)> {
        let mut inst = wgpu::InstanceDescriptor::new_without_display_handle();
        inst.flags.remove(wgpu::InstanceFlags::VALIDATION_INDIRECT_CALL);
        Self::on_vulkan(ui, inst, &|adapter| wgpu::DeviceDescriptor {
            label: Some("PS4"),
            required_features: aruanps4::gpu_features(adapter),
            required_limits: adapter.limits(),
            ..Default::default()
        })
    }
    /// Nanoseconds that the graphics chip needed so far behind the last draw of a picture.
    /// Counting begins with the first call.
    pub fn gpu_ns(&mut self) -> u64 {
        if self.watch.is_none() {
            self.watch = Watch::start(self.device.clone());
        }
        self.watch.as_ref().map_or(0, |w| w.total.load(Relaxed))
    }
    /// The video memory of the graphics chip that shows the pictures.
    pub fn memory(&self) -> Option<VideoMemory> {
        // SAFETY: asks the system for objects of its own.
        unsafe {
            let factory: IDXGIFactory4 = CreateDXGIFactory1().ok()?;
            Some(VideoMemory(factory.EnumAdapterByLuid(dx(&self.ui)?.GetAdapterLuid()).ok()?))
        }
    }
    /// The clock of the graphics chip that shows the pictures.
    pub fn clock(&self) -> Option<ChipClock> {
        ChipClock::open(&self.ui)
    }
    pub fn renderer(&self) -> (Device, Queue) {
        (self.device.clone(), self.queue.clone())
    }
    fn open_with(
        ui: Device,
        desc: impl Fn(&wgpu::Adapter) -> wgpu::DeviceDescriptor<'static>,
    ) -> Option<Self> {
        Self::open_vulkan(ui.clone(), &desc).or_else(|| Self::open_dx12(ui, &desc))
    }
    fn open_vulkan(
        ui: Device,
        desc: impl Fn(&wgpu::Adapter) -> wgpu::DeviceDescriptor<'static>,
    ) -> Option<Self> {
        let inst = wgpu::InstanceDescriptor::new_without_display_handle();
        Self::on_vulkan(ui, inst, &desc).map(|(display, _)| display)
    }
    fn on_vulkan(
        ui: Device,
        mut inst: wgpu::InstanceDescriptor,
        desc: &dyn Fn(&wgpu::Adapter) -> wgpu::DeviceDescriptor<'static>,
    ) -> Option<(Self, wgpu::Adapter)> {
        inst.backends = wgpu::Backends::VULKAN;
        let adapter = vulkan_adapter(&wgpu::Instance::new(inst), &dx(&ui)?)?;
        let mut desc = desc(&adapter);
        desc.required_features |= wgpu::Features::VULKAN_EXTERNAL_MEMORY_WIN32;
        let (device, queue) = block_on(adapter.request_device(&desc)).ok()?;
        let display = Self::start(ui, device, queue)?;
        // Some drivers offer the extension but refuse a texture of DX12.
        display.slot(wgpu::Extent3d { width: 64, height: 64, depth_or_array_layers: 1 })?;
        Some((display, adapter))
    }
    fn open_dx12(
        ui: Device,
        desc: impl Fn(&wgpu::Adapter) -> wgpu::DeviceDescriptor<'static>,
    ) -> Option<Self> {
        let target = dx(&ui)?;
        let mut inst = wgpu::InstanceDescriptor::new_without_display_handle();
        inst.backends = wgpu::Backends::DX12;
        let instance = wgpu::Instance::new(inst);
        let adapter = block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            ..Default::default()
        }))
        .ok()?;
        let (device, queue) = block_on(adapter.request_device(&desc(&adapter))).ok()?;
        // Cross-adapter heaps have different format and layout requirements.
        if unsafe { dx(&device)?.GetAdapterLuid() != target.GetAdapterLuid() } {
            return None;
        }
        Self::start(ui, device, queue)
    }
    fn start(ui: Device, device: Device, queue: Queue) -> Option<Self> {
        let (tx, rx) = mpsc::sync_channel(6);
        let worker = device.clone();
        std::thread::Builder::new().name("gcn-present".into())
            .spawn(move || presenter(worker, rx)).ok()?;
        Some(Self {
            watch: None,
            device,
            queue,
            ui,
            slots: vec![],
            tx,
            last: None,
            idle: true,
        })
    }
    pub fn attach(&self, core: &mut aruangcx::GameCube) {
        core.set_gpu_device(&self.device, &self.queue);
    }
    pub fn attach_wiiu(&self, core: &mut aruangcx::wiiu::WiiU) -> aruangcx::wiiu::Scanout {
        core.set_gpu(&self.device, &self.queue);
        aruangcx::wiiu::Scanout::new(&self.device, &self.queue)
    }
    pub fn composer(&self) -> aruangcx::wiiu::screens::Composer {
        aruangcx::wiiu::screens::Composer::new(&self.device, &self.queue)
    }
    fn slot(&self, size: wgpu::Extent3d) -> Option<Slot> {
        let writer = dx(&self.device);
        let reader = dx(&self.ui)?;
        // The window makes the texture if the core has no DX12 device.
        let maker = writer.as_ref().unwrap_or(&reader);
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: size.width as u64,
            Height: size.height,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            // Another API leaves a texture in the common state. The window only copies from
            // it, and with this flag that needs no change of the state.
            Flags: match writer {
                Some(_) => D3D12_RESOURCE_FLAG_NONE,
                None => D3D12_RESOURCE_FLAG_ALLOW_SIMULTANEOUS_ACCESS,
            },
            ..Default::default()
        };
        let state = match writer {
            Some(_) => D3D12_RESOURCE_STATE_COPY_SOURCE,
            None => D3D12_RESOURCE_STATE_COMMON,
        };
        let heap = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_DEFAULT,
            CreationNodeMask: 1,
            VisibleNodeMask: 1,
            ..Default::default()
        };
        // SAFETY: descriptors on both devices describe the same single
        // subresource. No raw handle survives this call. Both views start
        // in COPY_SOURCE and the writer returns to it before publication.
        unsafe {
            let mut resource: Option<ID3D12Resource> = None;
            maker
                .CreateCommittedResource(
                    &heap,
                    D3D12_HEAP_FLAG_SHARED,
                    &desc,
                    state,
                    None,
                    &mut resource,
                )
                .ok()?;
            let resource = resource?;
            let handle = maker
                .CreateSharedHandle(&resource, None, 0x10000000, windows::core::PCWSTR::null())
                .ok()?;
            let wrap = |dev: &Device, res, usage| {
                let format = wgpu::TextureFormat::Rgba8Unorm;
                let dimension = wgpu::TextureDimension::D2;
                let tex =
                    wgpu::hal::dx12::Device::texture_from_raw(res, format, dimension, size, 1, 1);
                dev.create_texture_from_hal::<wgpu::hal::api::Dx12>(
                    tex,
                    &wgpu::TextureDescriptor {
                        label: Some("GameCube shared scanout"),
                        size,
                        mip_level_count: 1,
                        sample_count: 1,
                        dimension,
                        format,
                        usage: wgpu::TextureUsages::COPY_SRC | usage,
                        view_formats: &[],
                    },
                    TextureUses::COPY_SRC,
                )
            };
            if writer.is_none() {
                let writer = open_in_vulkan(&self.device, handle, size);
                let _ = CloseHandle(handle);
                let reader = Arc::new(wrap(&self.ui, resource, wgpu::TextureUsages::empty()));
                return Some(Slot { writer: writer?, reader });
            }
            let mut opened: Option<ID3D12Resource> = None;
            let ok = reader.OpenSharedHandle(handle, &mut opened);
            let _ = CloseHandle(handle);
            ok.ok()?;
            Some(Slot {
                writer: wrap(&self.device, resource, wgpu::TextureUsages::COPY_DST),
                reader: Arc::new(wrap(&self.ui, opened?, wgpu::TextureUsages::empty())),
            })
        }
    }

    // Submission order is publication order, including repeated fields.
    // The cached reader keeps the last image leased across repeated fields.
    pub fn enqueue(
        &mut self,
        source: &Texture,
        picture: Option<u64>,
        due: Option<Instant>,
        publish: impl FnOnce(Arc<Texture>) + Send + 'static,
    ) -> Result<bool, ()> {
        let size = source.size();
        if self.slots.first().is_some_and(|s| s.writer.size() != size) {
            self.drain()?;
            self.slots.clear();
        }
        let (reader, copy) = if let Some((id, reader)) = &self.last
            && picture == Some(*id)
        {
            (reader.clone(), None)
        } else {
            self.last = None;
            // Up to three queued copies in addition to the UI's leases.
            let capacity = if due.is_some() { 6 } else { 3 };
            let idx = if let Some(i) = self
                .slots
                .iter()
                .position(|s| Arc::strong_count(&s.reader) == 1)
            {
                i
            } else if self.slots.len() < capacity {
                self.slots.push(self.slot(size).ok_or(())?);
                self.slots.len() - 1
            } else {
                // A suspended window must never stall guest execution.
                return Ok(false);
            };
            let slot = &self.slots[idx];
            let mut enc = self.device.create_command_encoder(&Default::default());
            enc.copy_texture_to_texture(source.as_image_copy(), slot.writer.as_image_copy(), size);
            enc.transition_resources(
                std::iter::empty(),
                std::iter::once(wgpu::TextureTransition {
                    texture: &slot.writer,
                    selector: None,
                    state: TextureUses::COPY_SRC,
                }),
            );
            let reader = slot.reader.clone();
            let id = self.queue.submit([enc.finish()]);
            if let Some(watch) = &self.watch {
                let _ = watch.tx.send((id.clone(), Instant::now()));
            }
            self.last = picture.map(|n| (n, reader.clone()));
            (reader, Some(id))
        };
        self.idle = false;
        self.tx.send(Message::Picture { copy, reader, due, publish: Box::new(publish) }).map_err(|_| ())?;
        Ok(true)
    }

    pub fn drain(&mut self) -> Result<(), ()> {
        if self.idle { return Ok(()); }
        self.last = None;
        let (tx, rx) = mpsc::channel();
        self.tx.send(Message::Drain(tx)).map_err(|_| ())?;
        rx.recv_timeout(Duration::from_secs(6)).map_err(|_| ())?;
        self.idle = true;
        Ok(())
    }

    // A core that already owns its rendering device can use the same
    // leased output ring without opening another adapter.
    pub fn from_renderer(ui:Device, device:Device, queue:Queue) -> Option<Self> {
        let target=dx(&ui)?;
        if let Some(writer)=dx(&device) {
            // SAFETY: the two COM device handles own their references.
            if unsafe { writer.GetAdapterLuid()!=target.GetAdapterLuid() } { return None; }
            return Self::start(ui,device,queue);
        }
        if !device.features().contains(wgpu::Features::VULKAN_EXTERNAL_MEMORY_WIN32) {
            return None;
        }
        // A shared D3D texture must belong to this exact physical device.
        // SAFETY: the hal guard holds the live Vulkan device during the query.
        unsafe {
            let hal=device.as_hal::<wgpu::hal::api::Vulkan>()?;
            let mut ids=ash::vk::PhysicalDeviceIDProperties::default();
            let mut props=ash::vk::PhysicalDeviceProperties2::default().push_next(&mut ids);
            hal.shared_instance().raw_instance().get_physical_device_properties2(hal.raw_physical_device(),&mut props);
            let luid=target.GetAdapterLuid();
            if ids.device_luid_valid==0 || ids.device_luid[..4]!=luid.LowPart.to_le_bytes()
                || ids.device_luid[4..]!=luid.HighPart.to_le_bytes() { return None; }
        }
        Self::start(ui,device,queue)
    }

    #[cfg(test)]
    pub fn transfer(&mut self, source: &Texture) -> Result<Option<Arc<Texture>>, ()> {
        let (tx, rx) = std::sync::mpsc::channel();
        self.enqueue(source, None, None, move |texture| {
            let _ = tx.send(texture);
        })?;
        self.drain()?;
        Ok(rx.try_recv().ok())
    }
}

/// The pixels of a texture on the UI device, four bytes each.
#[cfg(test)]
pub(in crate::emulation) fn read(device: &Device, queue: &Queue, tex: &Texture) -> Vec<u8> {
    let (row, rows) = (4 * tex.width(), tex.height());
    let pitch = row.next_multiple_of(256);
    let out = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: u64::from(pitch * rows),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut enc = device.create_command_encoder(&Default::default());
    let layout = wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(pitch), rows_per_image: None };
    enc.copy_texture_to_buffer(tex.as_image_copy(),
        wgpu::TexelCopyBufferInfo { buffer: &out, layout }, tex.size());
    let id = queue.submit([enc.finish()]);
    out.slice(..).map_async(wgpu::MapMode::Read, |r| r.unwrap());
    device.poll(wgpu::PollType::Wait { submission_index: Some(id), timeout: None }).unwrap();
    let bytes = out.slice(..).get_mapped_range().unwrap();
    bytes.chunks_exact(pitch as usize).flat_map(|line| &line[..row as usize]).copied().collect()
}

#[cfg(test)]
#[test]
#[ignore = "requires a GPU with DX12 and Vulkan"]
fn gamecube_display_holds_slots_across_resize() {
    let _guard = crate::emulation::wgc::GPU_TEST_LOCK.lock().unwrap();
    let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
    desc.backends = wgpu::Backends::DX12;
    let instance = wgpu::Instance::new(desc);
    let adapter = block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .unwrap();
    let (device, queue) = block_on(adapter.request_device(&Default::default())).unwrap();
    for vulkan in [true, false] {
        let display = match vulkan {
            true => Display::open_vulkan(device.clone(), |_| Default::default()),
            false => Display::open_dx12(device.clone(), |_| Default::default()),
        };
        holds_slots(display.unwrap(), &device, &queue);
    }
    let display = Display::open(device).unwrap();
    assert!(dx(&display.device).is_none(), "Vulkan comes first");
}

#[cfg(test)]
fn holds_slots(mut display: Display, device: &Device, queue: &Queue) {
    let mut held = Vec::new();
    for width in [128, 64, 256, 64] {
        let size = wgpu::Extent3d {
            width,
            height: 16,
            depth_or_array_layers: 1,
        };
        let source = display.device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let mut leases = Vec::new();
        for r in [1, 2, 3] {
            display.queue.write_texture(
                source.as_image_copy(),
                &[r, 0x24, 0xab, 255].repeat((width * 16) as usize),
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(4 * width),
                    rows_per_image: None,
                },
                size,
            );
            leases.push(display.transfer(&source).unwrap().unwrap());
        }
        assert!(display.transfer(&source).unwrap().is_none());
        let first = leases.remove(0);
        drop(leases);
        assert!(display.transfer(&source).unwrap().is_some());
        let (tx, rx) = mpsc::channel();
        for picture in [7, 7, 8] {
            let tx = tx.clone();
            assert!(display.enqueue(&source, Some(picture), Some(Instant::now()), move |reader| {
                tx.send(reader).unwrap();
            }).unwrap());
        }
        display.drain().unwrap();
        let same = rx.try_recv().unwrap();
        assert!(Arc::ptr_eq(&same, &rx.try_recv().unwrap()));
        assert!(!Arc::ptr_eq(&same, &rx.try_recv().unwrap()));
        held.push(first);
    }
    for tex in held {
        let out = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 256,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = device.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(
            tex.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &out,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(256),
                    rows_per_image: None,
                },
            },
            wgpu::Extent3d {
                width: 64,
                height: 1,
                depth_or_array_layers: 1,
            },
        );
        let id = queue.submit([enc.finish()]);
        let slice = out.slice(..);
        slice.map_async(wgpu::MapMode::Read, |r| r.unwrap());
        device
            .poll(wgpu::PollType::Wait {
                submission_index: Some(id),
                timeout: None,
            })
            .unwrap();
        assert_eq!(
            &slice.get_mapped_range().unwrap()[..],
            &[1, 0x24, 0xab, 255].repeat(64)
        );
        out.unmap();
    }
}

#[cfg(test)]
#[test]
#[ignore = "requires AES_GCN_GAME and DX12"]
fn gamecube_disc_reaches_ui_device_at_four_times_scale() {
    let _guard = crate::emulation::wgc::GPU_TEST_LOCK.lock().unwrap();
    let path = std::path::PathBuf::from(std::env::var_os("AES_GCN_GAME").unwrap());
    let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
    desc.backends = wgpu::Backends::DX12;
    let instance = wgpu::Instance::new(desc);
    let adapter = block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .unwrap();
    let (device, _queue) = block_on(adapter.request_device(&Default::default())).unwrap();
    let session = super::Session::start(&path, Some(device), None, false, Vec::new()).unwrap();
    let mut held = vec![];
    for k in [1, 4, 1, 4] {
        let start = std::time::Instant::now();
        let seq = session.frames().lock().unwrap().seq;
        session.configure(&crate::settings::RenderOpts {
            gcn_upscale: k,
            ..Default::default()
        });
        loop {
            assert!(!session.finished(), "{:?}", session.load_error());
            assert!(start.elapsed().as_secs() < 90, "no {k}x GPU output");
            {
                let slot = session.frames().lock().unwrap();
                if slot.seq > seq
                    && let Some(tex) = session.take_texture()
                {
                    assert_eq!(
                        (slot.w, slot.h),
                        (tex.width() as usize, tex.height() as usize)
                    );
                    if session.active_upscale() == u32::from(k) && (tex.width() > 1024) == (k == 4)
                    {
                        // Guest VI width can change during boot. Compare scales
                        // on the same paused picture after the first frame.
                        session.set_paused(true);
                        held.push(tex);
                        break;
                    }
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
    session.stop();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while !session.finished() {
        assert!(
            std::time::Instant::now() < deadline,
            "GameCube worker did not stop"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    for i in [1, 3] {
        assert_eq!(held[2].width() * 4, held[i].width());
        assert_eq!(held[2].height() * 4, held[i].height());
    }
}
