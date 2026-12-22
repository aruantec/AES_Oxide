//! Cross-device RGBA handoff. The surface queue stays on the UI thread.
//! A writer publishes after its COPY completes. The UI holds its lease
//! through retirement of the read on the other queue.
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};
use wgpu::{Device, Queue, Texture, TextureUses};
use windows::Win32::{
    Foundation::CloseHandle,
    Graphics::{Direct3D12::*, Dxgi::Common::*},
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

pub(super) struct Display {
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
        let target = dx(&ui)?;
        let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
        desc.backends = wgpu::Backends::DX12;
        let instance = wgpu::Instance::new(desc);
        let adapter = block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            ..Default::default()
        }))
        .ok()?;
        let (device, queue) = block_on(adapter.request_device(&Default::default())).ok()?;
        // Cross-adapter heaps have different format and layout requirements.
        if unsafe { dx(&device)?.GetAdapterLuid() != target.GetAdapterLuid() } {
            return None;
        }
        let (tx, rx) = mpsc::sync_channel(6);
        let worker = device.clone();
        std::thread::Builder::new().name("gcn-present".into())
            .spawn(move || presenter(worker, rx)).ok()?;
        Some(Self {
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
    fn slot(&self, size: wgpu::Extent3d) -> Option<Slot> {
        let writer = dx(&self.device)?;
        let reader = dx(&self.ui)?;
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
            ..Default::default()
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
            writer
                .CreateCommittedResource(
                    &heap,
                    D3D12_HEAP_FLAG_SHARED,
                    &desc,
                    D3D12_RESOURCE_STATE_COPY_SOURCE,
                    None,
                    &mut resource,
                )
                .ok()?;
            let resource = resource?;
            let handle = writer
                .CreateSharedHandle(&resource, None, 0x10000000, windows::core::PCWSTR::null())
                .ok()?;
            let mut opened: Option<ID3D12Resource> = None;
            let ok = reader.OpenSharedHandle(handle, &mut opened);
            let _ = CloseHandle(handle);
            ok.ok()?;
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

    #[cfg(test)]
    fn transfer(&mut self, source: &Texture) -> Result<Option<Arc<Texture>>, ()> {
        let (tx, rx) = std::sync::mpsc::channel();
        self.enqueue(source, None, None, move |texture| {
            let _ = tx.send(texture);
        })?;
        self.drain()?;
        Ok(rx.try_recv().ok())
    }
}

#[cfg(test)]
#[test]
#[ignore = "requires a DX12 GPU"]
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
    let mut display = Display::open(device.clone()).unwrap();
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
