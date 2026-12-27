//! Run a game on the caller's clock until it produces its first frame.
//! No window, speaker, environment changes, or game files are required at build time.
use ethornell_vm::runtime::{HostConfig, HostRuntime};
use std::time::Duration;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args_os().skip(1);
    let game = args.next().ok_or("expected a game directory")?;
    let saves = args.next().ok_or("expected a separate save directory")?;
    let mut session = HostRuntime::create_embedded(HostConfig::new(game, saves))?;
    // Use a deterministic clock for this example. In a player, pass the
    // elapsed nanoseconds since a monotonic host clock's origin.
    let mut now = Duration::ZERO;
    session.step(0)?;
    while !session.is_closed() {
        now += Duration::from_millis(16);
        session.step(now.as_nanos().try_into()?)?;
        let audio = session.take_pcm();
        while let Some(event) = session.poll_event() {
            match event.kind {
                2 | 5 => {
                    // A real player displays the request, then calls complete_request
                    // or complete_dialog with the user's response.
                    println!("Host request {} ({})", event.request_id, event.text);
                    return Ok(());
                }
                _ => {}
            }
        }
        if let Some(frame) = session.take_frame() {
            println!(
                "Frame {} at {} × {}, {} RGBA bytes, {} stereo samples",
                frame.sequence,
                frame.width,
                frame.height,
                frame.rgba.len(),
                audio.len()
            );
            return Ok(());
        }
    }
    Err("game exited before presenting a frame".into())
}
