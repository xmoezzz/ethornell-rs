use ethornell_vm::core::{EthornellError, Result};
use std::io;
use toml_edit::DocumentMut;

pub(crate) const CONFIG_FILE: &str = "config.toml";

pub(crate) fn invalid(message: impl std::fmt::Display) -> EthornellError {
    EthornellError::Parse(format!("{CONFIG_FILE}: {message}"))
}

pub(crate) fn read(file: io::Result<Vec<u8>>) -> Result<DocumentMut> {
    let bytes = match file {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(DocumentMut::default()),
        Err(error) => return Err(error.into()),
    };
    let text = std::str::from_utf8(&bytes).map_err(invalid)?;
    let document = text
        .trim_start_matches('\u{feff}')
        .parse::<DocumentMut>()
        .map_err(invalid)?;
    if document
        .get("game")
        .is_some_and(|game| game.as_table_like().is_none())
    {
        return Err(invalid("game must be a table"));
    }
    Ok(document)
}
