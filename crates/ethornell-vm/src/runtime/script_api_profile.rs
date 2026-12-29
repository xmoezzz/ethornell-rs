use crate::runtime::{NativeRuntimeProfile, file_policy, game_config};
use crate::archive::{ResourceEntry, ResourceManager};
use crate::core::Result;
use crate::script::{
    BpOpcode, BpOperand, BpProgram,
    calls::{instruction_call_key, known_call_arg_count},
    native_abi::{InstructionVariants, NativeAbiProfile, lookup_profile},
    parse_bp_program_profile,
};
use crate::{VmRunReport, VmStopReason};
use std::{
    io::{self, Write},
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};

// Bump when the selection rules or relevant API set contracts change.
const ANALYSIS_REVISION: &[u8] = b"ethornell-bp-api-set-v8";
const API_SETS: &[(&str, NativeAbiProfile)] = &[
    ("tayutama", NativeAbiProfile::Tayutama),
    ("wave-master", NativeAbiProfile::WaveMaster),
    ("legacy-163", NativeAbiProfile::Legacy163),
    ("amachoco", NativeAbiProfile::Amachoco),
    ("anipani", NativeAbiProfile::Anipani),
    ("houkago-fd", NativeAbiProfile::HoukagoFd),
    ("harem-kingdom", NativeAbiProfile::HaremKingdom),
    ("modern", NativeAbiProfile::Modern),
    ("modern-fused", NativeAbiProfile::ModernFused),
];

#[derive(Clone, Copy)]
pub(super) enum DispatchEvidence {
    Unknown,
    Unfused {
        compatibility: Option<[u16; 2]>,
        variants: InstructionVariants,
    },
}

impl DispatchEvidence {
    fn variants(self) -> InstructionVariants {
        match self {
            Self::Unknown => InstructionVariants::default(),
            Self::Unfused { variants, .. } => variants,
        }
    }

    fn narrow(self, candidates: &mut Vec<Candidate>) {
        // Only break a tie among structurally valid, registered candidates.
        // A version string alone cannot identify any individual handler.
        if let Self::Unfused { compatibility: Some([1, 69 | 71]), variants } = self
            && variants.byte_string_equality && variants.getchar_three_results
            && variants.caret_without_status && variants.system_ee_result && variants.system_ef_result
            && candidates.len() > 1
            && candidates.iter().any(|c| c.matches_tables && c.abi == NativeAbiProfile::Tayutama)
        {
            candidates.retain(|c| c.abi == NativeAbiProfile::Tayutama);
        }
    }

    fn allows(self, abi: NativeAbiProfile) -> bool {
        // A confirmed extended legacy dispatch excludes both the early
        // sparse WaveMaster table and the later fused decoder.
        matches!(self, Self::Unknown)
            || !matches!(abi, NativeAbiProfile::ModernFused | NativeAbiProfile::WaveMaster | NativeAbiProfile::WaveMaster2 | NativeAbiProfile::Legacy163)
    }
}

pub(super) fn runtime_profile(abi: NativeAbiProfile) -> NativeRuntimeProfile {
    if abi.uses_wave_master() {
        return NativeRuntimeProfile {
            abi: abi.into(),
            se_channels: if abi == NativeAbiProfile::WaveMaster2 { 32 } else { 16 },
            ..NativeRuntimeProfile::default()
        };
    }
    let modern_pointer_tags = matches!(
        abi,
        NativeAbiProfile::Modern | NativeAbiProfile::ModernFused
    );
    if modern_pointer_tags || abi == NativeAbiProfile::HoukagoFd {
        NativeRuntimeProfile {
            abi: abi.into(),
            se_channels: 128,
            modern_gradient_blur: true,
            modern_pointer_tags,
            main_code_bytes: 0x800000,
            main_data_bytes: 0x400000,
            ..NativeRuntimeProfile::default()
        }
    } else {
        NativeRuntimeProfile {
            abi: abi.into(),
            ..NativeRuntimeProfile::default()
        }
    }
}

struct Fingerprint(u64);

impl Fingerprint {
    fn new() -> Self {
        let mut hash = Self(0xcbf29ce484222325);
        hash.add(ANALYSIS_REVISION);
        hash
    }

    fn add(&mut self, bytes: &[u8]) {
        for byte in (bytes.len() as u64)
            .to_le_bytes()
            .into_iter()
            .chain(bytes.iter().copied())
        {
            self.0 = (self.0 ^ u64::from(byte)).wrapping_mul(0x100000001b3);
        }
    }

    fn filename(&self) -> String {
        format!("api-profile-{:016x}.toml", self.0)
    }
}

enum ProfileCache {
    Hosted(file_policy::SessionPolicy),
    Desktop(PathBuf),
}

impl ProfileCache {
    fn open() -> Option<Self> {
        if let Some(policy) = file_policy::active() {
            return Some(Self::Hosted(policy));
        }
        let root = if cfg!(target_os = "windows") {
            PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("Ethornell")
        } else if cfg!(target_os = "macos") {
            PathBuf::from(std::env::var_os("HOME")?).join("Library/Application Support/Ethornell")
        } else if cfg!(any(target_os = "linux", target_os = "freebsd")) {
            std::env::var_os("XDG_STATE_HOME")
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
                .or_else(|| {
                    std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/state"))
                })?
                .join("ethornell")
        } else {
            return None;
        };
        Some(Self::Desktop(root.join("api-profiles")))
    }

    fn read(&self, name: &str) -> Option<NativeAbiProfile> {
        let bytes = match self {
            Self::Hosted(policy) => policy.read_user(name),
            Self::Desktop(root) => std::fs::read(root.join(name)),
        }
        .ok()?;
        let document = std::str::from_utf8(&bytes)
            .ok()?
            .parse::<toml_edit::DocumentMut>()
            .ok()?;
        let id = document.get("api-set")?.as_str()?;
        API_SETS
            .iter()
            .find(|&&(name, _)| name == id)
            .map(|&(_, abi)| abi)
    }

    fn write(&self, name: &str, api_set: &str) -> io::Result<()> {
        let contents = format!("api-set = \"{api_set}\"\n");
        let root = match self {
            Self::Hosted(policy) => {
                return policy.write_profile_cache(name, contents.as_bytes());
            }
            Self::Desktop(root) => root,
        };
        std::fs::create_dir_all(root)?;
        static SERIAL: AtomicU64 = AtomicU64::new(0);
        let temp = root.join(format!(
            ".{name}-{}-{}.tmp",
            std::process::id(),
            SERIAL.fetch_add(1, Ordering::Relaxed),
        ));
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        let written = file
            .write_all(contents.as_bytes())
            .and_then(|()| file.sync_all());
        drop(file);
        let result = written.and_then(|()| std::fs::rename(&temp, root.join(name)));
        if result.is_err() {
            let _ = std::fs::remove_file(&temp);
        }
        result
    }
}

pub(super) struct PendingProfile {
    cache: ProfileCache,
    filename: String,
    api_set: &'static str,
}

impl PendingProfile {
    pub(super) fn finish_startup(&self, report: &VmRunReport) -> bool {
        match report.stop_reason {
            VmStopReason::UnknownOpcode
            | VmStopReason::UnknownDispatch
            | VmStopReason::Error
            | VmStopReason::WatchdogExceeded
            | VmStopReason::InterpreterTerminated => true,
            VmStopReason::Completed
            | VmStopReason::WaitingForInput
            | VmStopReason::WaitingForInputOrTime
                if report.steps > 0 && report.stubs.is_empty() =>
            {
                if let Err(error) = self.cache.write(&self.filename, self.api_set) {
                    tracing::warn!(%error, "could not save BP API set");
                }
                true
            }
            _ => false,
        }
    }
}

pub(super) fn configured(
    manager: &ResourceManager,
    bootstrap_name: &str,
    bootstrap: &[u8],
    dispatch: DispatchEvidence,
) -> Result<Option<NativeRuntimeProfile>> {
    let file = match file_policy::active() {
        Some(policy) => policy.read_loose("bgi-resource/config.toml"),
        None => std::fs::read(manager.archives().root.join(game_config::CONFIG_FILE)),
    };
    let document = game_config::read(file)?;
    let Some(setting) = document
        .get("game")
        .and_then(toml_edit::Item::as_table_like)
        .and_then(|game| game.get("api-set"))
    else {
        return Ok(None);
    };
    let id = setting
        .as_str()
        .ok_or_else(|| game_config::invalid("game.api-set must be a string"))?;
    let mut profile = super::known_game::by_name(id)
        .or_else(|| {
            let key = super::known_game::key(id);
            API_SETS.iter()
                .find(|&&(name, _)| super::known_game::key(name) == key)
                .map(|&(_, abi)| runtime_profile(abi))
        })
        .ok_or_else(|| game_config::invalid(format!("unknown game.api-set {id:?}")))?;
    profile.abi.variants.merge(dispatch.variants());
    let abi = profile.abi.bp;
    if !dispatch.allows(abi) {
        return Err(game_config::invalid(format!(
            "game.api-set {id:?} conflicts with the executable's BP dispatch"
        )));
    }

    let validate = |name: &str, bytes: &[u8], is_bootstrap| {
        let program = parse_bp_program_profile(None, bytes, abi);
        let mut check_registration = false;
        if let Some(offset) = incompatible_instruction(
            &program, abi, profile.abi.variants, is_bootstrap, &mut check_registration,
        ) {
            return Err(game_config::invalid(format!(
                "game.api-set {id:?} is incompatible with {name} at BP offset 0x{offset:X}"
            )));
        }
        Ok(())
    };
    validate(bootstrap_name, bootstrap, true)?;
    for entry in bp_scripts(manager) {
        let bytes = manager.read_by_entry_decoded(&entry)?;
        validate(&entry.entry_name, &bytes, false)?;
    }
    tracing::info!(api_set = id, "using configured BP API set");
    Ok(Some(profile))
}

fn bp_scripts(manager: &ResourceManager) -> Vec<ResourceEntry> {
    let mut scripts = manager
        .entries_matching(|name| {
            name.rsplit_once('.')
                .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("_bp"))
        })
        .collect::<Vec<_>>();
    scripts.sort_by(|a, b| (&a.archive_path, &a.entry_name).cmp(&(&b.archive_path, &b.entry_name)));
    scripts
}

pub(super) fn detect(
    manager: &ResourceManager,
    bootstrap_name: &str,
    bootstrap: &[u8],
    dispatch: DispatchEvidence,
) -> Result<Option<(NativeRuntimeProfile, Option<PendingProfile>)>> {
    let scripts = bp_scripts(manager);
    let cache = ProfileCache::open();
    let mut hash = Fingerprint::new();
    if let DispatchEvidence::Unfused { compatibility, variants } = dispatch {
        hash.add(b"unfused-bp-dispatch");
        if let Some([major, minor]) = compatibility {
            hash.add(&major.to_le_bytes());
            hash.add(&minor.to_le_bytes());
        }
        hash.add(&[
            variants.byte_string_equality as u8,
            variants.getchar_three_results as u8,
            variants.caret_without_status as u8,
            variants.system_ee_result as u8,
            variants.system_ef_result as u8,
        ]);
    }
    hash.add(bootstrap_name.as_bytes());
    hash.add(bootstrap);
    for script in &scripts {
        let path = script
            .archive_path
            .strip_prefix(&manager.archives().root)
            .unwrap_or(&script.archive_path);
        // Use archive-relative names and the decoded bytes used by the VM.
        let name = path.to_string_lossy().replace('\\', "/");
        hash.add(name.as_bytes());
        hash.add(script.entry_name.as_bytes());
        hash.add(&manager.read_by_entry_decoded(script)?);
    }
    let filename = hash.filename();
    if let Some(abi) = cache
        .as_ref()
        .and_then(|cache| cache.read(&filename))
        .filter(|&abi| dispatch.allows(abi))
    {
        tracing::info!(?abi, "using saved BP API set");
        return Ok(Some((runtime_profile(abi), None)));
    }

    let mut candidates = candidates_for(dispatch);
    let mut modern = ModernEvidence::default();
    if let Some(program) = retain_candidates(&mut candidates, bootstrap_name, bootstrap, true) {
        modern.observe(&program);
    }
    for script in scripts {
        if candidates.is_empty() {
            break;
        }
        let bytes = manager.read_by_entry_decoded(&script)?;
        if let Some(program) = retain_candidates(&mut candidates, &script.entry_name, &bytes, false) {
            modern.observe(&program);
        }
    }
    // Only use historical registrations to break ties after checking *all*
    // modules. Mixed tables must not discard the only valid BP grammar.
    if candidates.iter().any(|c| c.matches_tables) {
        candidates.retain(|c| c.matches_tables);
    }
    dispatch.narrow(&mut candidates);
    // If all observed calls share a contract, use the common BP grammar.
    // A per-call override cannot be represented by the API-set-only cache.
    if let Some(profile) = shared_modern_profile(&candidates, &modern) {
        tracing::info!(abi = ?profile.abi, "resolved shared modern BP calls from script evidence");
        return Ok(Some((profile, None)));
    }
    let [Candidate { id: api_set, abi, .. }] = candidates.as_slice() else {
        tracing::warn!(?candidates, "BP analysis could not select a unique API set");
        return Ok(None);
    };
    tracing::info!(api_set, "selected API set from BP scripts");
    Ok(Some((
        runtime_profile(*abi),
        cache.map(|cache| PendingProfile {
            cache,
            filename,
            api_set,
        }),
    )))
}

#[derive(Debug, PartialEq, Eq)]
struct Candidate {
    id: &'static str,
    abi: NativeAbiProfile,
    variants: InstructionVariants,
    matches_tables: bool,
}

#[derive(Debug, Default, PartialEq, Eq)]
struct ModernEvidence {
    shared_extension: bool,
    caret_return: bool,
    archive_query: bool,
    zero_status: bool,
    conflicting_layout: bool,
}

impl ModernEvidence {
    fn observe(&mut self, program: &BpProgram) {
        use NativeAbiProfile::{Modern, ModernFused};
        if self.conflicting_layout {
            return;
        }
        for (index, ins) in program.instructions.iter().enumerate() {
            // BP 7F consumes an extra selector in the fused grammar.
            if ins.opcode.code() == 0x7f {
                self.conflicting_layout = true;
                return;
            }
            let Some(key) = instruction_call_key(ins) else { continue };
            let (group, id) = (key.group, key.id);
            match (group, id) {
                // Registered on both sides of the fused BP transition.
                (0x81, 0x06 | 0x8c..=0x8f) | (0x91, 0xf9 | 0xfa) => self.shared_extension = true,
                (0x81, 0x39) => {
                    self.archive_query = true;
                    self.zero_status |= zero_status_query(&program.instructions[index + 1..]);
                }
                // Later scripts forward the result through the procedure
                // epilogue. This pattern alone also occurs in older games.
                (0x90, 0x9a) if matches!(&program.instructions[index + 1..],
                    [adjust, ret, ..] if adjust.opcode.code() == 0x12
                        && matches!(&*adjust.operands, [BpOperand::I32(n)] if *n < 0)
                        && ret.opcode.code() == 0x17) => self.caret_return = true,
                _ if lookup_profile(Modern, group, id) != lookup_profile(ModernFused, group, id) => {
                    self.conflicting_layout = true;
                    return;
                }
                _ => {}
            }
        }
    }
}

// Recognize a two-pass directory read. A nonzero result skips allocation
// and the second call. The compiler may spill the status to a frame slot.
fn zero_status_query(tail: &[crate::BpInstruction]) -> bool {
    use BpOperand::{I32, Offset, U8};
    let tail = match tail {
        [slot, store, same, load, rest @ ..]
            if slot.opcode.code() == 0x04 && same.raw == slot.raw
                && store.raw.as_ref() == [0x0a, 2] && load.raw.as_ref() == [0x08, 2] => rest,
        [store, load, rest @ ..]
            if store.opcode.code() == 0x0f && load.opcode.code() == 0x19
                && store.operands == load.operands => rest,
        _ => tail,
    };
    let Some((branch, body)) = tail.split_first() else { return false };
    let [U8(0), Offset(skip), I32(0)] = &*branch.operands else { return false };
    if branch.opcode.code() != 0x37 {
        return false;
    }
    let mut allocated = false;
    for ins in body.iter().take_while(|ins| ins.offset < u64::from(*skip)) {
        match &*ins.raw {
            [0x80, 0x20] => allocated = true,
            [0x81, 0x39] => return allocated,
            [0x17] => break,
            _ => {}
        }
    }
    false
}

fn shared_modern_profile(
    candidates: &[Candidate],
    evidence: &ModernEvidence,
) -> Option<NativeRuntimeProfile> {
    use NativeAbiProfile::{Modern, ModernFused};
    if candidates.len() != 2 || evidence.conflicting_layout
        || ![Modern, ModernFused].iter().all(|abi| {
            candidates.iter().any(|c| c.abi == *abi && c.matches_tables)
        })
    {
        return None;
    }
    let mut profile = runtime_profile(Modern);
    // The 1.680 and 1.683.6 tables combine an unfused decoder with the
    // zero-status directory query and the status-returning caret wrapper.
    if evidence.zero_status {
        profile.archive_enumeration_success_status = Some(0);
        profile.abi.variants.caret_with_status = evidence.caret_return;
    } else if evidence.archive_query || evidence.caret_return || !evidence.shared_extension {
        return None;
    }
    Some(profile)
}

fn candidates_for(dispatch: DispatchEvidence) -> Vec<Candidate> {
    API_SETS.iter()
        .filter(|&&(_, abi)| dispatch.allows(abi))
        .map(|&(id, abi)| Candidate { id, abi, variants: dispatch.variants(), matches_tables: true })
        .collect()
}

// These combinations distinguish otherwise identical BP grammars in the
// audited native tables. Movie, inspector and text metric extensions occur
// on multiple generations and cannot identify the fused decoder.
fn matches_registration(abi: NativeAbiProfile, group: u8, id: u16) -> bool {
    use NativeAbiProfile::*;
    match (group, id) {
        (0x81, 0x00 | 0x21) | (0x92, 0x99) => !matches!(abi, Tayutama | HaremKingdom | WaveMaster | Legacy163),
        (0x81, 0x01..=0x03) | (0x91, 0x05) | (0x92, 0x0e) => {
            matches!(abi, HoukagoFd | Modern | ModernFused)
        }
        (0x81, 0x27 | 0x48 | 0x80 | 0xb9) => matches!(abi, Anipani | ModernFused),
        (0x81, 0x66 | 0x67 | 0x6c) => abi.supports_window_presentation_calls(),
        (0x81, 0xd8 | 0xda) => abi == Amachoco || abi.supports_incremental_sentence_tables(),
        (0x91, 0x00 | 0x09) => abi.supports_graph91_resource_mode(),
        (0x91, 0x0a) => matches!(abi, Anipani | HaremKingdom | HoukagoFd | Modern | ModernFused),
        (0x92, 0x0f) => matches!(abi, Modern | ModernFused),
        (0xb0, 0xc5) => abi.supports_charset_font_enumeration(),
        _ => true,
    }
}

// Reuse the parsed common grammar only while both modern decoders
// remain possible. Evidence from one module must not change the candidates
// before all other modules have passed structural validation.
fn retain_candidates(
    candidates: &mut Vec<Candidate>,
    script: &str,
    bytes: &[u8],
    bootstrap: bool,
) -> Option<BpProgram> {
    let mut legacy = None;
    let mut wave_master = None;
    let mut fused = None;
    candidates.retain_mut(|candidate| {
        let Candidate { id, abi, .. } = *candidate;
        // WaveMaster has its own pool boundary and trigonometry opcodes.
        // In fused BP, 7F consumes a second byte.
        let program = match abi {
            NativeAbiProfile::WaveMaster => &mut wave_master,
            NativeAbiProfile::ModernFused => &mut fused,
            _ => &mut legacy,
        };
        let program = program.get_or_insert_with(|| parse_bp_program_profile(None, bytes, abi));
        if let Some(offset) = incompatible_instruction(
            program, abi, candidate.variants, bootstrap, &mut candidate.matches_tables,
        ) {
            tracing::debug!(
                api_set = id,
                script,
                offset,
                "BP instruction rejected API set"
            );
            return false;
        }
        true
    });
    legacy.filter(|_| {
        candidates.iter().any(|c| c.abi == NativeAbiProfile::Modern)
            && candidates.iter().any(|c| c.abi == NativeAbiProfile::ModernFused)
    })
}

fn incompatible_instruction(
    program: &BpProgram,
    abi: NativeAbiProfile,
    variants: InstructionVariants,
    bootstrap: bool,
    matches_tables: &mut bool,
) -> Option<u64> {
    let fused = abi == NativeAbiProfile::ModernFused;
    let mut entry_stack = bootstrap.then_some(0usize);
    for instruction in program.instructions.iter() {
        let code = instruction.opcode.code();
        if matches!(instruction.opcode, BpOpcode::Unknown(_))
            || instruction.warning.as_ref().is_some_and(|warning| warning.starts_with("truncated"))
            || (!fused && matches!(code, 0xd4..=0xd8 | 0xda..=0xdf | 0xe2 | 0xe8..=0xea |
                0xf0..=0xf2 | 0xf4..=0xf5 | 0xf7..=0xfb))
            || (matches!(code, 0x13 | 0x15 | 0x37 | 0x3b | 0xdc..=0xdf | 0xee)
                && instruction.operands.iter().any(|operand| {
                    matches!(operand, BpOperand::Offset(target) if !program.labels.contains_key(target))
                }))
        {
            return Some(instruction.offset);
        }
        let selector = instruction_call_key(instruction)
            .map(|key| (key.group, key.id))
            .or_else(|| match (code, instruction.operands.first()) {
                (0xd0 | 0xe0, Some(BpOperand::U8(id))) => Some((code, u16::from(*id))),
                (0x7f, Some(BpOperand::U8(id))) if fused => Some((code, u16::from(*id))),
                _ => None,
            });
        let effect = if let Some((group, id)) = selector {
            if abi == NativeAbiProfile::Legacy163 && group == 0x81 {
                return Some(instruction.offset);
            }
            if *matches_tables {
                *matches_tables = matches_registration(abi, group, id);
            }
            if let Some(contract) = variants.contract(group, id).or_else(|| lookup_profile(abi, group, id)) {
                (!contract.installs_procedure).then_some((contract.argc, contract.stack_outputs))
            } else if known_call_arg_count(group, id).is_some()
                && !API_SETS
                    .iter()
                    .any(|&(_, candidate)| lookup_profile(candidate, group, id).is_some())
            {
                // Calls with legacy corrections remain available, but their
                // stack effects do not establish a profile.
                None
            } else {
                return Some(instruction.offset);
            }
        } else {
            match code {
                0x00..=0x02 | 0x04..=0x06 => Some((0, 1)),
                0x40 | 0x41 if abi == NativeAbiProfile::WaveMaster => Some((1, 1)),
                0x40 => Some((3, 1)),
                0x76 => Some((2, 0)),
                0x08 => Some((1, 1)),
                0x09 | 0x69 => Some((2, 1)),
                0x6c if variants.getchar_three_results => Some((1, 3)),
                _ => None,
            }
        };
        // Only the straight-line startup prefix has a known incoming operand
        // stack. Leave dynamic control flow and procedure results to the VM.
        if let (Some(depth), Some((pops, pushes))) = (entry_stack, effect) {
            let Some(depth) = depth.checked_sub(pops) else {
                return Some(instruction.offset);
            };
            entry_stack = Some(depth + pushes);
        } else {
            entry_stack = None;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unfused() -> DispatchEvidence {
        DispatchEvidence::Unfused { compatibility: None, variants: InstructionVariants::default() }
    }

    #[test]
    fn compatibility_only_breaks_ties_with_matching_handlers_and_scripts() {
        let classic = crate::runtime::known_game::classic_handlers();
        for (minor, variants, choose) in [
            (69, classic, true),
            (71, classic, true),
            (72, classic, false),
            (71, InstructionVariants::default(), false),
            (71, InstructionVariants { system_ef_result: false, ..classic }, false),
        ] {
            let evidence = DispatchEvidence::Unfused { compatibility: Some([1, minor]), variants };
            let mut candidates = candidates_for(evidence);
            let before = candidates.len();
            evidence.narrow(&mut candidates);
            assert_eq!(candidates.len(), if choose { 1 } else { before });
            if choose {
                assert_eq!(candidates[0].abi, NativeAbiProfile::Tayutama);
            }
            let mut remaining = candidates_for(evidence);
            remaining.retain(|c| c.abi != NativeAbiProfile::Tayutama);
            evidence.narrow(&mut remaining);
            assert_eq!(remaining.len(), before - 1);
        }
    }

    #[test]
    fn detected_results_participate_in_bootstrap_validation() {
        let program = parse_bp_program_profile(
            None, &[0x80, 0xee, 0x80, 0xef, 0x17], NativeAbiProfile::Tayutama,
        );
        let check = |variants| {
            let mut registered = true;
            incompatible_instruction(&program, NativeAbiProfile::Tayutama, variants, true, &mut registered)
        };
        assert_eq!(check(InstructionVariants::default()), Some(2));
        assert_eq!(check(crate::runtime::known_game::classic_handlers()), None);
    }

    #[test]
    fn early_registration_and_window_calls_agree_across_modules() {
        let mut candidates = candidates_for(DispatchEvidence::Unknown);
        retain_candidates(&mut candidates, "ipl._bp", &[0x80, 0xec, 0x17], true);
        retain_candidates(&mut candidates, "title._bp", &[0x90, 0x8b, 0x17], false);
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].abi, NativeAbiProfile::Legacy163);
        retain_candidates(&mut candidates, "later._bp", &[0x81, 0, 0x17], false);
        assert!(candidates.is_empty());
    }

    #[test]
    fn early_grammar_is_selected_only_by_distinguishing_evidence() {
        let mut candidates = candidates_for(DispatchEvidence::Unknown);
        retain_candidates(&mut candidates, "ipl._bp", &[0, 0, 0x41, 0x17], true);
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].abi, NativeAbiProfile::WaveMaster);
        assert_eq!(runtime_profile(candidates[0].abi).se_channels, 16);
        let mut ordinary = candidates_for(DispatchEvidence::Unknown);
        retain_candidates(&mut ordinary, "movie._bp", &[0x91, 0xfa, 0x17], false);
        assert_eq!(ordinary, candidates_for(DispatchEvidence::Unknown));
        assert!(!unfused().allows(NativeAbiProfile::WaveMaster));
    }

    #[test]
    fn script_evidence_selects_an_api_set_only_when_unique() {
        let mut candidates = candidates_for(DispatchEvidence::Unknown);
        retain_candidates(&mut candidates, "ipl._bp", &[0x17], true);
        assert_eq!(candidates, candidates_for(DispatchEvidence::Unknown));

        // Graph91:0A has the same ABI in several profiles.
        let raster_option = [0x00, 1, 0x00, 2, 0x91, 0x0a, 0x17];
        retain_candidates(&mut candidates, "ipl._bp", &raster_option, true);
        assert!(candidates.len() > 1);
        assert!(
            !candidates
                .iter()
                .any(|c| c.matches_tables && c.abi == NativeAbiProfile::Tayutama)
        );

        assert!(candidates.iter().any(|c| c.abi == NativeAbiProfile::Tayutama));

        // The later module requires a fused frame opcode.
        retain_candidates(&mut candidates, "title._bp", &[0xd4, 0, 0, 0x17], false);
        assert_eq!(
            candidates,
            [Candidate { id: "modern-fused", abi: NativeAbiProfile::ModernFused, variants: InstructionVariants::default(), matches_tables: true }]
        );
    }

    #[cfg(fd_policy)]
    #[test]
    fn configured_api_set_resolves_ambiguous_game_and_rejects_incompatible_calls() {
        use crate::runtime::{RuntimeEngine, text_encoding::GameEncodings};

        let root = std::env::temp_dir().join(format!(
            "ethornell-configured-api-set-{}",
            std::process::id()
        ));
        let resource = root.join("resource");
        let user = root.join("user");
        std::fs::create_dir_all(&resource).unwrap();
        std::fs::create_dir_all(&user).unwrap();
        let config = resource.join(game_config::CONFIG_FILE);
        std::fs::write(&config, "[game]\napi-set = \"anipani\"\n").unwrap();
        let policy = file_policy::FilePolicy::new(&resource, &user).unwrap();
        let manager = ResourceManager::open_game(&resource).unwrap();
        let bootstrap = [0x00, 1, 0x00, 2, 0x91, 0x0a, 0x17];
        let label = "system.arc:ipl._bp";
        let start = |script: &[u8]| {
            file_policy::scope(&policy, || {
                RuntimeEngine::new(
                    label,
                    script,
                    manager.clone(),
                    resource.clone(),
                    false,
                    true,
                    false,
                    GameEncodings::default(),
                )
            })
        };
        let mut runtime = start(&bootstrap).unwrap();
        assert_eq!(runtime.vm.native_abi_profile(), NativeAbiProfile::Anipani);
        assert!(runtime.pending_api_profile.is_none());
        assert_eq!(runtime.tick_vm().stop_reason, VmStopReason::Completed);

        std::fs::write(&config, "[game]\napi-set = \"tayutama\"\n").unwrap();
        let mut runtime = start(&bootstrap).unwrap();
        assert_eq!(runtime.vm.native_abi_profile(), NativeAbiProfile::Tayutama);
        assert_eq!(runtime.tick_vm().stop_reason, VmStopReason::Completed);
        let Err(error) = start(&[0xd4, 0, 0, 0x17]) else {
            panic!("an incompatible API set was accepted");
        };
        assert!(
            error
                .to_string()
                .contains("incompatible with system.arc:ipl._bp at BP offset 0x0")
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(fd_policy)]
    #[test]
    fn runtime_saves_only_the_api_set_and_reads_it_back_for_the_same_scripts() {
        use crate::runtime::{RuntimeEngine, text_encoding::GameEncodings};

        let root =
            std::env::temp_dir().join(format!("ethornell-api-profile-{}", std::process::id()));
        let resource = root.join("resource");
        let user = root.join("user");
        std::fs::create_dir_all(&resource).unwrap();
        std::fs::create_dir_all(&user).unwrap();
        let path = resource.join("sysprg.arc");
        let write_archive = |script: &[u8]| {
            let mut archive = b"PackFile    ".to_vec();
            archive.extend_from_slice(&1u32.to_le_bytes());
            let mut record = [0u8; 32];
            record[..9].copy_from_slice(b"title._bp");
            record[20..24].copy_from_slice(&(script.len() as u32).to_le_bytes());
            archive.extend_from_slice(&record);
            archive.extend_from_slice(script);
            std::fs::write(&path, archive).unwrap();
        };
        write_archive(&[0x17]);
        let policy = file_policy::FilePolicy::new(&resource, &user).unwrap();
        let manager = ResourceManager::open_game(&resource).unwrap();
        let bootstrap = [0xd4, 0, 0, 0x17];
        let label = "system.arc:ipl._bp";
        file_policy::scope(&policy, || {
            // The script uses call contracts shared by Modern and ModernFused.
            let shared = [0x00, 1, 0x81, 0x03, 0xb0, 0xc5, 0x17];
            assert!(
                detect(&manager, label, &shared, DispatchEvidence::Unknown)
                    .unwrap()
                    .is_none()
            );
            let (profile, pending) = detect(&manager, label, &shared, unfused())
                .unwrap()
                .unwrap();
            assert_eq!(profile.abi, NativeAbiProfile::Modern.into());
            let pending = pending.unwrap();
            pending.cache.write(&pending.filename, "modern-fused").unwrap();
            let (profile, pending) = detect(&manager, label, &shared, unfused())
                .unwrap()
                .unwrap();
            assert_eq!(profile.abi, NativeAbiProfile::Modern.into());
            assert!(pending.is_some());
            assert!(
                detect(&manager, label, &bootstrap, unfused())
                    .unwrap()
                    .is_none()
            );

            let mut runtime = RuntimeEngine::new(
                label,
                &bootstrap,
                manager.clone(),
                resource.clone(),
                false,
                true,
                false,
                GameEncodings::default(),
            )
            .unwrap();
            let pending = runtime.pending_api_profile.as_ref().unwrap();
            let filename = pending.filename.clone();
            assert_eq!(
                runtime.vm.native_abi_profile(),
                NativeAbiProfile::ModernFused
            );
            assert!(!user.join(&filename).exists());
            assert_eq!(runtime.tick_vm().stop_reason, VmStopReason::Completed);
            assert!(runtime.pending_api_profile.is_none());
            assert_eq!(
                std::fs::read_to_string(user.join(&filename)).unwrap(),
                "api-set = \"modern-fused\"\n"
            );

            let (cached, pending) = detect(&manager, label, &bootstrap, DispatchEvidence::Unknown)
                .unwrap()
                .unwrap();
            assert_eq!(cached.abi, NativeAbiProfile::ModernFused.into());
            assert!(pending.is_none());
            assert_eq!(std::fs::read_dir(&resource).unwrap().count(), 1);

            write_archive(&[0x00, 1, 0x17]);
            let patched = ResourceManager::open_game(&resource).unwrap();
            let (_, pending) = detect(&patched, label, &bootstrap, DispatchEvidence::Unknown)
                .unwrap()
                .unwrap();
            assert_ne!(pending.unwrap().filename, filename);
        });
        std::fs::remove_dir_all(&root).unwrap();
    }
}
