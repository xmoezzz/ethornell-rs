//! Names are configuration aliases. Automatic recognition requires both decoded scripts.
use super::{
    GetcharLayout, InstructionVariants, NativeRuntimeProfile, script_api_profile::runtime_profile,
};
use crate::archive::ResourceManager;
use crate::script::native_abi::NativeAbiProfile;
use crate::script::native_abi::NativeAbiProfile::*;

pub(super) fn classic_handlers() -> InstructionVariants {
    InstructionVariants {
        byte_string_equality: true,
        getchar_three_results: true,
        system_ee_result: true,
        system_ef_result: true,
        caret_without_status: true,
        append_string: true,
        bp_7f_no_operands: true,
        ..Default::default()
    }
}

type Fingerprint = (usize, u64);

fn fingerprint(bytes: &[u8]) -> Fingerprint {
    let hash = bytes.iter().fold(0xcbf29ce484222325u64, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x100000001b3)
    });
    (bytes.len(), hash)
}

#[derive(Clone, Copy)]
enum Profile {
    Base(NativeAbiProfile),
    LegacyStatus { font_exists: bool },
    AmachocoByteCount,
    HoukagoFirst,
    ModernZeroStatus { disable_icon_item: bool },
}

impl Profile {
    fn runtime(self) -> NativeRuntimeProfile {
        match self {
            // BGI 1.656.3 retained legacy pointers after BP 6C gained a byte count.
            Self::Base(HaremKingdom) => NativeRuntimeProfile {
                known_getchar_layout: Some(GetcharLayout::WithByteCount),
                ..runtime_profile(HaremKingdom)
            },
            Self::Base(abi) => runtime_profile(abi),
            Self::LegacyStatus { font_exists } => {
                let mut profile = runtime_profile(Tayutama);
                profile.abi.variants = classic_handlers();
                profile.abi.variants.font_exists = font_exists;
                profile
            }
            Self::AmachocoByteCount => NativeRuntimeProfile {
                known_getchar_layout: Some(GetcharLayout::WithByteCount),
                ..runtime_profile(Amachoco)
            },
            // The first FD uses the expanded SE bank and main regions only.
            Self::HoukagoFirst => NativeRuntimeProfile {
                se_channels: 128,
                main_code_bytes: 0x800000,
                main_data_bytes: 0x400000,
                ..runtime_profile(Tayutama)
            },
            Self::ModernZeroStatus { disable_icon_item } => {
                let mut profile = runtime_profile(Modern);
                profile.archive_enumeration_success_status = Some(0);
                profile.abi.variants.caret_with_status = true;
                profile.extended_icon_item_draw_disable = disable_icon_item.then_some(true);
                profile
            }
        }
    }
}

struct Game {
    names: &'static [&'static str],
    profile: Profile,
    scripts: Option<(Fingerprint, Fingerprint)>,
}

// Multiple releases can share a profile without adding detection candidates.
const GAMES: &[Game] = &[
    Game {
        names: &["lamb", "ラム", "Lamb -ラム-"],
        profile: Profile::Base(WaveMaster2),
        scripts: Some(((1392, 0x7f0971f454a5ccf1), (2512, 0x57e60b996906285b))),
    },
    Game {
        names: &["magical-charming", "magicha"],
        profile: Profile::LegacyStatus { font_exists: true },
        scripts: Some(((4272, 0x5a5fd498a1348cbb), (10688, 0xd3d83a23d18e8aca))),
    },
    Game {
        names: &["prism-rhythm", "プリズムリズム"],
        profile: Profile::LegacyStatus { font_exists: false },
        scripts: Some(((3888, 0x30e5b5b157177430), (10176, 0x2d6763928301f31b))),
    },
    Game {
        names: &["yoake", "夜明け前より瑠璃色な", "yoake-mae-yori-ruriiro-na"],
        profile: Profile::Base(Legacy163),
        scripts: Some(((1984, 0xde36ef7e08676e16), (6080, 0x311c24a543136b80))),
    },
    Game {
        names: &["platinum-wind", "プラチナウインド"],
        profile: Profile::Base(WaveMaster),
        scripts: None,
    },
    Game {
        names: &["tayutama-2", "タユタマ2", "タユタマ"],
        profile: Profile::Base(Tayutama),
        scripts: None,
    },
    Game {
        names: &["animal-panic", "anipani"],
        profile: Profile::Base(Anipani),
        scripts: Some(((7664, 0x8ba4d6240ac73523), (26064, 0xec4630efb73656f1))),
    },
    Game {
        names: &["wonderful-everyday-steam-2269636"],
        profile: Profile::Base(Anipani),
        scripts: None,
    },
    Game {
        names: &["amairo-chocolata", "あまいろショコラータ"],
        profile: Profile::Base(Amachoco),
        scripts: Some(((7536, 0xaa1f17da017b7c27), (24368, 0xe221d8b4be4f097a))),
    },
    Game {
        names: &["amachoco-byte-count"],
        profile: Profile::AmachocoByteCount,
        scripts: Some(((10176, 0x9f5e9248ec3ad577), (26272, 0xc6bdd0d97d4f4893))),
    },
    Game {
        names: &["houkago-cinderella-fd", "放課後シンデレラFD"],
        profile: Profile::HoukagoFirst,
        scripts: Some(((12608, 0x46f725982b5b8cd6), (20608, 0x603c84fe0ba8bc49))),
    },
    Game {
        names: &["houkago-cinderella-2-fd", "放課後シンデレラ2FD"],
        profile: Profile::Base(HoukagoFd),
        scripts: Some(((10144, 0x93e09e85cc7cc4b2), (14864, 0x2ae5953033ee96e5))),
    },
    Game {
        names: &["harem-kingdom", "ハーレムキングダム"],
        profile: Profile::Base(HaremKingdom),
        scripts: Some(((11856, 0xdd5169ae43df328f), (15104, 0x0ea897ebfe086a0a))),
    },
    Game {
        names: &["lovepical-poppy", "ラブピカルポッピー！"],
        profile: Profile::ModernZeroStatus { disable_icon_item: true },
        scripts: Some(((14320, 0xce17f41f47bd9ebd), (13200, 0xe03d3384de352602))),
    },
    Game {
        names: &[
            "dokai-lovepical-poppy",
            "ドカイチャ！！ラブピカルポッピー！",
        ],
        profile: Profile::ModernZeroStatus { disable_icon_item: false },
        scripts: Some(((14320, 0xc2ea2dbd2a040102), (13200, 0x23b31f6761fd962c))),
    },
];

pub(super) fn key(name: &str) -> String {
    name.chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, '-' | '_' | '!' | '！'))
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

pub(super) fn by_name(name: &str) -> Option<NativeRuntimeProfile> {
    let name = key(name);
    GAMES
        .iter()
        .find(|game| game.names.iter().any(|id| key(id) == name))
        .map(|game| game.profile.runtime())
}

pub(super) fn identify(
    manager: &ResourceManager,
    bootstrap: &[u8],
) -> Option<NativeRuntimeProfile> {
    let ipl = fingerprint(bootstrap);
    let mut candidates = GAMES
        .iter()
        .filter(|g| g.scripts.is_some_and(|(key, _)| key == ipl))
        .peekable();
    candidates.peek()?;
    let title = fingerprint(
        &manager
            .read_decoded_from_archive("sysprg.arc", "title._bp")
            .ok()?,
    );
    let game = candidates.find(|g| g.scripts == Some((ipl, title)))?;
    tracing::info!(
        api_set = game.names[0],
        "matched BP bootstrap and title scripts"
    );
    Some(game.profile.runtime())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aliases_are_unique_and_share_only_the_verified_contracts() {
        let mut names = std::collections::BTreeMap::new();
        for game in GAMES {
            for name in game.names {
                assert_eq!(
                    *names.entry(key(name)).or_insert(game.names[0]),
                    game.names[0]
                );
                assert_eq!(by_name(name).unwrap().abi, game.profile.runtime().abi);
            }
        }
        let lamb = by_name("Lamb -ラム-").unwrap();
        assert_eq!(lamb.abi.bp, WaveMaster2);
        assert_eq!(lamb.se_channels, 32);
        assert_eq!(by_name("platinum-wind").unwrap().abi.bp, WaveMaster);
        let prism = by_name("PrismRhythm").unwrap();
        let mut magical = prism.abi;
        magical.variants.font_exists = true;
        assert_eq!(by_name("MAGICAL_charming！").unwrap().abi, magical);
        assert_eq!(by_name("magicha").unwrap().abi, magical);
        assert_eq!(by_name("Prism Rhythm").unwrap().abi, prism.abi);
        assert_eq!(by_name("MAGICAL-CHARMING").unwrap().abi, magical);
        assert_eq!(by_name("プリズムリズム").unwrap().abi, prism.abi);
        assert_eq!(prism.abi.lookup(0x80, 0xee).unwrap().stack_outputs, 1);
        assert_eq!(
            runtime_profile(Tayutama)
                .abi
                .lookup(0x80, 0xee)
                .unwrap()
                .stack_outputs,
            0
        );
        assert!(by_name("my-prism-rhythm-folder").is_none());
    }
}
