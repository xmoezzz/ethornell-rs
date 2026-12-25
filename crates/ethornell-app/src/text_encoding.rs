//! Explicit game code pages shared by desktop and hosted runtimes.

use encoding_rs::{BIG5, Encoding, GBK, SHIFT_JIS, UTF_8};
use ethornell_vm::core::{EthornellError, Result};
use std::{io, path::Path};

use crate::game_config::{self, CONFIG_FILE, invalid};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TextEncoding {
    #[default]
    ShiftJis,
    Gbk,
    Big5,
    Utf8,
}

impl std::str::FromStr for TextEncoding {
    type Err = String;

    fn from_str(label: &str) -> std::result::Result<Self, Self::Err> {
        match label.trim().to_ascii_lowercase().as_str() {
            "shift_jis" | "shift-jis" | "sjis" | "cp932" => Ok(Self::ShiftJis),
            "gbk" | "cp936" | "windows-936" => Ok(Self::Gbk),
            "big5" | "big-5" | "cp950" => Ok(Self::Big5),
            "utf8" | "utf-8" => Ok(Self::Utf8),
            _ => Err(format!(
                "unsupported text encoding {label:?}; use sjis, gbk, big5 or utf8"
            )),
        }
    }
}

impl TextEncoding {
    fn resolve(self) -> &'static Encoding {
        match self {
            Self::ShiftJis => SHIFT_JIS,
            Self::Gbk => GBK,
            Self::Big5 => BIG5,
            Self::Utf8 => UTF_8,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct GameEncodings {
    pub system_nls: TextEncoding,
    pub nls: Option<TextEncoding>,
    native_graph_nls: Option<TextEncoding>,
}

impl GameEncodings {
    pub(crate) fn read(root: &Path) -> Result<Self> {
        Self::from_file(std::fs::read(root.join(CONFIG_FILE)))
    }

    pub(crate) fn from_file(file: io::Result<Vec<u8>>) -> Result<Self> {
        let document = game_config::read(file)?;
        let Some(game) = document.get("game").and_then(toml_edit::Item::as_table_like) else {
            return Ok(Self::default());
        };
        let read_encoding = |key: &str| -> Result<Option<TextEncoding>> {
            game.get(key)
                .map(|item| {
                    item.as_str()
                        .ok_or_else(|| invalid(format!("game.{key} must be a string")))?
                        .parse()
                        .map_err(|error| invalid(format!("game.{key}: {error}")))
                })
                .transpose()
        };
        Ok(Self {
            system_nls: read_encoding("system_nls")?.unwrap_or_default(),
            nls: read_encoding("nls")?,
            native_graph_nls: None,
        })
    }

    pub(crate) fn with_desktop_override(mut self, encoding: Option<TextEncoding>) -> Result<Self> {
        let legacy = std::env::var("ETHORNELL_TEXT_ENCODING").ok();
        self.nls = match encoding {
            Some(encoding) => Some(encoding),
            None => match legacy.as_deref() {
                Some(label) => Some(label.parse().map_err(|error| {
                    EthornellError::Parse(format!("ETHORNELL_TEXT_ENCODING: {error}"))
                })?),
                None => self.nls,
            },
        };
        Ok(self)
    }

    pub(crate) fn system(self) -> &'static Encoding {
        self.system_nls.resolve()
    }

    pub(crate) fn scenario(self) -> &'static Encoding {
        self.nls.unwrap_or(self.system_nls).resolve()
    }

    pub(crate) fn apply_native_locale(&mut self, encoding: Option<TextEncoding>) {
        self.nls = self.nls.or(encoding);
        self.native_graph_nls = encoding;
    }

    pub(crate) fn open_game(self, root: &Path) -> Result<ethornell_vm::archive::ResourceManager> {
        ethornell_vm::archive::ResourceManager::open_game_with_encoding(
            root,
            ethornell_vm::archive::ResourceBudget::default(),
            self.system(),
        )
    }

    pub(crate) fn use_cjk_font(self) -> bool {
        self.system() != SHIFT_JIS || self.scenario() != SHIFT_JIS
    }

    pub(crate) fn configure_vm(self, vm: &mut ethornell_vm::Vm) {
        vm.set_game_encodings(self.system(), self.scenario());
        if let Some(encoding) = self.native_graph_nls {
            vm.set_graph_text_encoding(encoding.resolve());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn game_encodings_are_explicit_and_scenario_inherits_system() {
        let read =
            |text: &str| GameEncodings::from_file(Ok(format!("[game]\n{text}").into_bytes()));
        let default = GameEncodings::from_file(Err(io::ErrorKind::NotFound.into())).unwrap();
        assert_eq!(default.system(), SHIFT_JIS);
        assert_eq!(default.scenario(), SHIFT_JIS);
        let inherited = read("system_nls = \"gbk\"").unwrap();
        assert_eq!(inherited.system(), GBK);
        assert_eq!(inherited.scenario(), GBK);
        let separate = read("system_nls = \"sjis\"\nnls = \"UTF-8\"").unwrap();
        assert_eq!(separate.system(), SHIFT_JIS);
        assert_eq!(separate.scenario(), UTF_8);
        assert!(read("nls = \"auto\"").is_err());
        assert!(read("system_nls = 932").is_err());
    }

    #[test]
    fn publisher_locale_keeps_explicit_scenario_and_system_code_pages() {
        let mut configured = GameEncodings::from_file(Ok(
            b"[game]\nsystem_nls = \"sjis\"\nnls = \"utf8\"".to_vec(),
        ))
        .unwrap();
        configured.apply_native_locale(Some(TextEncoding::Big5));
        let mut vm = ethornell_vm::Vm::new();
        configured.configure_vm(&mut vm);
        assert_eq!(configured.system(), SHIFT_JIS);
        assert_eq!(configured.scenario(), UTF_8);
        assert_eq!(vm.graph_text_encoding(), BIG5);
    }
}
