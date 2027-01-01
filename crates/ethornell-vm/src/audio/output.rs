//! A host session owns its mixer even when desktop and embedded features
//! are unified by Cargo. The legacy platform output remains available.
use kira::manager::backend::{Backend, Renderer};

#[cfg(all(
    feature = "device-audio",
    any(target_os = "android", target_os = "ios")
))]
use super::mobile_output::MobileOutput as Platform;
#[cfg(any(target_os = "vita", target_os = "horizon", target_arch = "wasm32"))]
use super::pump::PumpBackend as Platform;
#[cfg(all(
    not(any(target_os = "vita", target_os = "horizon", target_arch = "wasm32")),
    not(all(
        feature = "device-audio",
        any(target_os = "android", target_os = "ios")
    ))
))]
use kira::manager::backend::DefaultBackend as Platform;

#[derive(Default)]
pub enum Output {
    #[default]
    Platform,
    Pcm,
}

pub enum PlatformBackend {
    Platform(Platform),
    Pcm(Option<Box<Renderer>>),
}

/// Sole consumer of one embedded session's 48 kHz stereo mixer.
pub struct PcmRenderer(pub(super) Box<Renderer>);

impl PcmRenderer {
    /// Fill one host interval, processing queued sound commands at its start.
    pub fn render(&mut self, out: &mut [[f32; 2]]) {
        render(&mut self.0, out);
    }
}

fn render(renderer: &mut Renderer, out: &mut [[f32; 2]]) {
    if out.is_empty() {
        return;
    }
    renderer.on_start_processing();
    for frame in out {
        let f = renderer.process();
        *frame = [f.left, f.right];
    }
}

impl Backend for PlatformBackend {
    type Settings = Output;
    type Error = String;

    fn setup(output: Output) -> Result<(Self, u32), String> {
        match output {
            Output::Pcm => Ok((Self::Pcm(None), 48_000)),
            Output::Platform => Platform::setup(Default::default())
                .map(|(backend, rate)| (Self::Platform(backend), rate))
                .map_err(|e| format!("{e:?}")),
        }
    }

    fn start(&mut self, renderer: Renderer) -> Result<(), String> {
        match self {
            Self::Platform(backend) => backend.start(renderer).map_err(|e| format!("{e:?}")),
            Self::Pcm(slot) => {
                *slot = Some(Box::new(renderer));
                Ok(())
            }
        }
    }
}

impl PlatformBackend {
    pub(super) fn ready(&mut self) -> Result<bool, String> {
        #[cfg(all(
            feature = "device-audio",
            any(target_os = "android", target_os = "ios")
        ))]
        if let Self::Platform(device) = self {
            return device.ready();
        }
        Ok(true)
    }

    pub(super) fn mix(&mut self, count: usize, out: &mut Vec<[f32; 2]>) -> Result<(), String> {
        let Self::Pcm(Some(renderer)) = self else {
            return Ok(());
        };
        out.try_reserve(count).map_err(|e| e.to_string())?;
        let start = out.len();
        out.resize(start + count, [0.; 2]);
        render(renderer, &mut out[start..]);
        Ok(())
    }
}
