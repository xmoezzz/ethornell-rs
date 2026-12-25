use crate::core::Result;
use objc2::{MainThreadMarker, rc::autoreleasepool};
use objc2_app_kit::{
    NSButton, NSControlStateValueOff, NSControlStateValueOn, NSModalResponseOK, NSOpenPanel, NSView,
};
use objc2_foundation::{NSPoint, NSRect, NSSize, NSUserDefaults, ns_string};
use std::path::{Path, PathBuf};

use crate::runtime::launcher_settings::LauncherSettings;

pub(super) fn default_hidpi_text() -> Result<bool> {
    if let Some(saved) = saved_hidpi_text() {
        return Ok(saved);
    }
    let exe = std::env::current_exe()?;
    if let Some(macos) = exe.parent()
        && macos.ends_with("MacOS")
        && let Some(contents) = macos.parent()
        && contents.ends_with("Contents")
        && contents
            .parent()
            .and_then(Path::extension)
            .is_some_and(|ext| ext == "app")
    {
        let settings = LauncherSettings::read(&contents.join("Resources/launcher.toml"))?;
        return Ok(settings.hidpi_text);
    }
    Ok(false)
}

fn saved_hidpi_text() -> Option<bool> {
    autoreleasepool(|_| {
        let preferences = NSUserDefaults::standardUserDefaults();
        let key = ns_string!("HiDPIText");
        preferences.objectForKey(key)?;
        Some(preferences.boolForKey(key))
    })
}

/// Asks for the game folder and its HiDPI text option. This runs from the
/// winit event loop's startup callback, so the application object and its
/// activation are already owned by winit.
pub(super) fn choose_game_folder(hidpi_text: bool, editable: bool) -> Option<(PathBuf, bool)> {
    if cfg!(test) || std::env::var_os("ETHORNELL_NO_HOST_DIALOGS").is_some() {
        return None;
    }
    let main_thread = MainThreadMarker::new()?;
    autoreleasepool(|_| {
        let panel = NSOpenPanel::openPanel(main_thread);
        panel.setTitle(Some(ns_string!("Ethornell")));
        panel.setMessage(Some(ns_string!(
            "Choose a game folder containing .arc files."
        )));
        panel.setPrompt(Some(ns_string!("Play")));
        panel.setCanChooseDirectories(true);
        panel.setCanChooseFiles(false);

        // The checkbox state is read after the panel closes, so it needs no action.
        let checkbox = unsafe {
            NSButton::checkboxWithTitle_target_action(
                ns_string!("HiDPI text"),
                None,
                None,
                main_thread,
            )
        };
        let state = if hidpi_text {
            NSControlStateValueOn
        } else {
            NSControlStateValueOff
        };
        checkbox.setState(state);
        checkbox.setEnabled(editable);
        checkbox.sizeToFit();
        checkbox.setFrameOrigin(NSPoint::new(16.0, 6.0));
        let size = checkbox.frame().size;
        let accessory = NSView::initWithFrame(
            main_thread.alloc(),
            NSRect::new(
                NSPoint::ZERO,
                NSSize::new(size.width + 32.0, size.height + 12.0),
            ),
        );
        accessory.addSubview(&checkbox);
        panel.setAccessoryView(Some(&accessory));
        panel.setAccessoryViewDisclosed(true);

        if panel.runModal() != NSModalResponseOK {
            return None;
        }
        let game = PathBuf::from(panel.URL()?.path()?.to_string());
        let hidpi_text = checkbox.state() == NSControlStateValueOn;
        if editable {
            NSUserDefaults::standardUserDefaults()
                .setBool_forKey(hidpi_text, ns_string!("HiDPIText"));
        }
        Some((game, hidpi_text))
    })
}
