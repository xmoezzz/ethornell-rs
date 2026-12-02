//! Explicit game code pages shared by desktop and hosted runtimes.

use encoding_rs::{Encoding, GBK, SHIFT_JIS, UTF_8};
use ethornell_core::{EthornellError, Result};
use std::{collections::BTreeMap, io, path::Path};

const CONFIG_FILE: &str = "config.toml";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TextEncoding {
    #[default]
    ShiftJis,
    Gbk,
    Utf8,
}

impl std::str::FromStr for TextEncoding {
    type Err = String;

    fn from_str(label: &str) -> std::result::Result<Self, Self::Err> {
        match label.trim().to_ascii_lowercase().as_str() {
            "shift_jis" | "shift-jis" | "sjis" | "cp932" => Ok(Self::ShiftJis),
            "gbk" | "cp936" | "windows-936" => Ok(Self::Gbk),
            "utf8" | "utf-8" => Ok(Self::Utf8),
            _ => Err(format!(
                "unsupported text encoding {label:?}; use sjis, gbk or utf8"
            )),
        }
    }
}

impl TextEncoding {
    fn resolve(self) -> &'static Encoding {
        match self {
            Self::ShiftJis => SHIFT_JIS,
            Self::Gbk => GBK,
            Self::Utf8 => UTF_8,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct GameEncodings {
    pub system_nls: TextEncoding,
    pub nls: Option<TextEncoding>,
    script_nls: BTreeMap<String, TextEncoding>,
}

impl GameEncodings {
    pub(crate) fn read(root: &Path) -> Result<Self> {
        Self::from_file(std::fs::read(root.join(CONFIG_FILE)))
    }

    pub(crate) fn from_file(file: io::Result<Vec<u8>>) -> Result<Self> {
        let bytes = match file {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(error) => return Err(error.into()),
        };
        let invalid = |message: String| EthornellError::Parse(format!("{CONFIG_FILE}: {message}"));
        let text = std::str::from_utf8(&bytes).map_err(|error| invalid(error.to_string()))?;
        let document = text
            .trim_start_matches('\u{feff}')
            .parse::<toml_edit::DocumentMut>()
            .map_err(|error| invalid(error.to_string()))?;
        let Some(game) = document.get("game") else {
            return Ok(Self::default());
        };
        let game = game
            .as_table_like()
            .ok_or_else(|| invalid("game must be a table".into()))?;
        let parse_encoding = |key: &str, item: &toml_edit::Item| -> Result<TextEncoding> {
            item.as_str()
                .ok_or_else(|| invalid(format!("game.{key} must be a string")))?
                .parse()
                .map_err(|error| invalid(format!("game.{key}: {error}")))
        };
        let read_encoding = |key: &str| {
            game.get(key)
                .map(|item| parse_encoding(key, item))
                .transpose()
        };
        let mut script_nls = BTreeMap::new();
        if let Some(scripts) = game.get("script_nls") {
            let scripts = scripts
                .as_table_like()
                .ok_or_else(|| invalid("game.script_nls must be a table".into()))?;
            for (name, item) in scripts.iter() {
                let key = name.to_ascii_lowercase();
                if key.is_empty() || key.contains(['/', '\\']) {
                    return Err(invalid(format!("invalid BCS resource name {name:?}")));
                }
                let encoding = parse_encoding(&format!("script_nls.{name}"), item)?;
                if script_nls.insert(key, encoding).is_some() {
                    return Err(invalid(format!("duplicate BCS resource name {name:?}")));
                }
            }
        }
        Ok(Self {
            system_nls: read_encoding("system_nls")?.unwrap_or_default(),
            nls: read_encoding("nls")?,
            script_nls,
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

    pub(crate) fn system(&self) -> &'static Encoding {
        self.system_nls.resolve()
    }

    pub(crate) fn scenario(&self) -> &'static Encoding {
        self.nls.unwrap_or(self.system_nls).resolve()
    }

    pub(crate) fn open_game(&self, root: &Path) -> Result<ethornell_archive::ResourceManager> {
        ethornell_archive::ResourceManager::open_game_with_encoding(
            root,
            ethornell_archive::ResourceBudget::default(),
            self.system(),
        )
    }

    pub(crate) fn use_cjk_font(&self) -> bool {
        self.system() != SHIFT_JIS || self.scenario() != SHIFT_JIS
            || self.script_nls.values().any(|encoding| *encoding != TextEncoding::ShiftJis)
    }

    pub(crate) fn configure_vm(&self, vm: &mut ethornell_vm::Vm) {
        vm.set_game_encodings(self.system(), self.scenario());
        vm.set_script_encodings(
            self.script_nls
                .iter()
                .map(|(name, encoding)| (name.clone(), encoding.resolve()))
                .collect(),
        );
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
        let mixed = read("[game.script_nls]\n\"Side.BCS\" = \"gbk\"").unwrap();
        assert_eq!(mixed.scenario(), SHIFT_JIS);
        assert_eq!(mixed.script_nls["side.bcs"], TextEncoding::Gbk);
        assert!(mixed.use_cjk_font());
        assert!(read("[game.script_nls]\nSide = \"gbk\"\nside = \"sjis\"").is_err());
    }
}
