//! Launcher preferences stored outside the game directory.

use ethornell_vm::core::{EthornellError, Result};
use std::{io::ErrorKind, path::Path};

#[derive(Default)]
pub struct LauncherSettings {
    pub hidpi_text: bool,
}

impl LauncherSettings {
    pub fn read(path: &Path) -> Result<Self> {
        let contents = match std::fs::read_to_string(path) {
            Ok(contents) => contents,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Self::default()),
            Err(error) => {
                return Err(EthornellError::Other(format!(
                    "{}: {error}",
                    path.display()
                )));
            }
        };
        let document = contents
            .trim_start_matches('\u{feff}')
            .parse::<toml_edit::DocumentMut>()
            .map_err(|error| EthornellError::Parse(format!("{}: {error}", path.display())))?;
        let hidpi_text = match document.get("hidpi_text") {
            Some(value) => value.as_bool().ok_or_else(|| {
                EthornellError::Parse(format!("{}: hidpi_text must be a boolean", path.display()))
            })?,
            None => false,
        };
        Ok(Self { hidpi_text })
    }
}
