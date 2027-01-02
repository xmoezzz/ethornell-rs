#![cfg(feature = "embedded")]

use ethornell_vm::archive::ArchiveSource;
use ethornell_vm::runtime::{
    HostConfig, HostRuntime,
    hosted_files::{ResourceFiles, UserStore},
};
use std::collections::BTreeMap;
use std::io::{self, Cursor, Read, Seek, SeekFrom};
use std::sync::{Arc, Mutex};

#[derive(Debug)]
struct Bytes(Cursor<Arc<[u8]>>);
impl Read for Bytes {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        self.0.read(out)
    }
}
impl Seek for Bytes {
    fn seek(&mut self, from: SeekFrom) -> io::Result<u64> {
        self.0.seek(from)
    }
}
impl ArchiveSource for Bytes {
    fn byte_len(&mut self) -> io::Result<u64> {
        Ok(self.0.get_ref().len() as u64)
    }
}

struct Files(Arc<[u8]>);
impl ResourceFiles for Files {
    fn list(&self) -> Vec<(String, u64)> {
        vec![("system.arc".into(), self.0.len() as u64)]
    }
    fn open(&self, path: &str) -> io::Result<Box<dyn ArchiveSource>> {
        assert_eq!(path, "system.arc");
        Ok(Box::new(Bytes(Cursor::new(self.0.clone()))))
    }
}

#[derive(Default)]
struct Saves(Mutex<BTreeMap<String, Vec<u8>>>);
impl UserStore for Saves {
    fn persist(&self, path: &str, data: Option<&[u8]>) {
        let mut files = self.0.lock().unwrap();
        if let Some(data) = data {
            files.insert(path.to_owned(), data.to_vec());
        } else {
            files.remove(path);
        }
    }
}

fn session(store: &Arc<Saves>, first_call: u8) -> HostRuntime {
    // Save or restore BGI.gdb, yield twice, then end the program.
    let bp = [0x80, first_call, 0x80, 0x5f, 0x80, 0x5f, 0x17];
    let mut arc = b"BURIKO ARC20".to_vec();
    arc.extend_from_slice(&1u32.to_le_bytes());
    let mut entry = [0; 128];
    entry[..7].copy_from_slice(b"ipl._bp");
    entry[100..104].copy_from_slice(&(bp.len() as u32).to_le_bytes());
    arc.extend_from_slice(&entry);
    arc.extend_from_slice(&bp);
    let restored = store.0.lock().unwrap().clone().into_iter().collect();
    HostRuntime::create_with_storage(
        HostConfig::new("game", "user"),
        "system.arc:ipl._bp",
        Arc::new(Files(arc.into())),
        store.clone(),
        restored,
    )
    .unwrap()
}

#[test]
fn public_sessions_have_independent_saves_clocks_frames_and_pcm() {
    let a = Arc::new(Saves::default());
    let b = Arc::new(Saves::default());
    let mut first = session(&a, 0x81);
    let mut other = session(&b, 0x80);
    first.step(0).unwrap();
    other.step(0).unwrap();
    first.step(16_000_000).unwrap();
    let image = first.take_frame().unwrap();
    assert_eq!([image.width, image.height], first.logical_size());
    assert_eq!(image.rgba.len(), (image.width * image.height * 4) as usize);
    assert!(first.take_frame().is_none());
    assert_eq!(first.take_pcm().len(), 768);
    assert!(first.take_pcm().is_empty());
    assert!(other.take_pcm().is_empty());
    assert!(other.take_frame().is_none());
    assert!(
        a.0.lock()
            .unwrap()
            .iter()
            .any(|(name, data)| name.eq_ignore_ascii_case("BGI.gdb") && !data.is_empty())
    );
    assert!(b.0.lock().unwrap().is_empty());
    first.pause(1).unwrap();
    first.step(100_000_000).unwrap();
    first.pause(0).unwrap();
    first.step(200_000_000).unwrap();
    assert!(first.take_pcm().is_empty());
    first.input(4, 0.0, 0.0, 13, 0.0).unwrap();
    first.step(208_000_000).unwrap();
    assert_eq!(first.take_pcm().len(), 384);
    first.input(5, 0.0, 0.0, 13, 0.0).unwrap();
    first.step(216_000_000).unwrap();
    assert!(first.is_closed());
    drop(first);
    assert_eq!(Arc::strong_count(&a), 1);
    let mut restored = session(&a, 0x80);
    restored.step(0).unwrap();
    restored.step(16_000_000).unwrap();
    assert!(restored.take_frame().is_some());
    other.step(500_000).unwrap();
    assert_eq!(other.take_pcm().len(), 24);
    other.step(17_000_000).unwrap();
    assert_eq!(other.take_pcm().len(), 792);
}

#[cfg(not(console_backend))]
#[test]
fn host_owns_device_encoder_and_submission() {
    let instance = wgpu::Instance::default();
    let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
    let (device, queue) = pollster::block_on(adapter.request_device(&Default::default())).unwrap();
    for format in [wgpu::TextureFormat::Rgba8Unorm, wgpu::TextureFormat::Rgba8UnormSrgb] {
        render_host_target(&device, &queue, format);
    }
}

#[cfg(not(console_backend))]
fn render_host_target(device: &wgpu::Device, queue: &wgpu::Queue, format: wgpu::TextureFormat) {
    let mut game = session(&Arc::new(Saves::default()), 0x80);
    assert!(!game.needs_render());
    game.attach_graphics(device, queue, format, 320, 240)
        .unwrap();
    assert!(game.needs_render());
    game.step(0).unwrap();
    game.step(16_000_000).unwrap();
    assert!(game.take_frame().is_none());
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("embedded-test"),
        size: wgpu::Extent3d {
            width: 320,
            height: 240,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let view = texture.create_view(&Default::default());
    let mut encoder = device.create_command_encoder(&Default::default());
    game.render_to(&view, &mut encoder).unwrap();
    queue.submit([encoder.finish()]);
    assert!(!game.needs_render());
    game.step(16_000_000).unwrap();
    assert!(!game.needs_render());
    game.resize_surface(640, 480).unwrap();
    assert!(game.needs_render());
    assert_eq!(game.take_pcm().len(), 768);
    game.detach_graphics().unwrap();
    assert!(!game.needs_render());
    game.step(32_000_000).unwrap();
    game.step(48_000_000).unwrap();
    assert!(game.take_frame().is_some());
}
