//! Read native configuration as bounded PE data; never load or execute it.
//! Allocation sizes, SE bank bounds and BP pointer tags are independent.
use super::*;

const EXECUTABLE_INSPECTION_BUDGET: u64 = 64 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Capabilities {
    archive_enumeration_success_status: Option<i32>,
    raster_wait: RasterWaitVariant,
    variants: InstructionVariants,
    version: NativeVersion,
    regions: Option<(u32, u32)>,
    sound: Option<usize>,
    display_modes: Option<[(i32,i32);16]>,
    modern_tags: bool,
    wave_master: bool,
    fused_bp: bool,
    legacy_dispatch_with_bp76: bool,
    legacy_graph_extensions: bool,
    legacy_utf8_strings: bool,
}

/// BGI's declared compatibility line is a baseline, not a complete native ABI.
/// 1.653.3, 1.686.4 and 1.687 all declare 1.72 but differ in their dispatchers.
/// Keep the executable version and observed layout alongside that declaration.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct NativeVersion {
    engine: Option<[u16; 4]>,
    compatibility: Option<[u16; 2]>,
}

fn unsupported(message: impl Into<String>) -> EthornellError {
    EthornellError::UnsupportedFormat(format!("native BGI profile: {}", message.into()))
}

fn version_parts<const N: usize>(text: &str) -> Option<[u16; N]> {
    let mut result = [0; N];
    let mut count = 0;
    for (i, part) in text.trim().split('.').enumerate() {
        if i >= N || part.is_empty() || !part.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        result[i] = part.parse().ok()?;
        count += 1;
    }
    (count >= 2).then_some(result)
}

impl NativeVersion {
    fn read(fixed: Option<[u16; 4]>, text: Option<&str>) -> Result<Self> {
        let mut result = Self { engine: fixed, compatibility: None };
        let Some(text) = text else { return Ok(result) };
        let text = text.trim();
        // Older resources use "1.69" or "ver 1.69 ( build : ... )";
        // current resources use "Version : ... - Compatibility : ...".
        // Himanatsu 1.571.1 and PureConnect 1.610.1 put Compatibility on
        // the next line; later builds use a hyphen in the same field.
        let (engine, compatibility) = if let Some((engine, compatibility)) = text.split_once("Compatibility") {
            let compatibility = compatibility.trim_start().strip_prefix(':')
                .ok_or_else(|| unsupported("malformed compatibility declaration"))?.trim();
            let engine = engine.trim_end().trim_end_matches('-').trim_end();
            (engine, Some(compatibility))
        } else {
            (text, None)
        };
        let build = engine.split_once("( build :")
            .and_then(|(_, s)| s.split_once(')'))
            .and_then(|(s, _)| version_parts::<2>(s.trim()));
        let engine = engine.strip_prefix("Version : ")
            .or_else(|| engine.strip_prefix("ver ")).unwrap_or(engine)
            .split_whitespace().next().unwrap_or_default();
        if let Some(parsed) = version_parts::<4>(engine) {
            // Old "build" suffixes are separate from the displayed version.
            let agrees = fixed.is_none_or(|fixed| fixed == parsed
                || (compatibility.is_none() && fixed[..2] == parsed[..2]));
            if !agrees { return Err(unsupported("fixed and string file versions disagree")); }
            let mut identity = fixed.unwrap_or(parsed);
            if let Some(build) = build
                && compatibility.is_none() && parsed[2..] == [0, 0]
            {
                if identity[2..] != [0, 0] && identity[2..] != build {
                    return Err(unsupported("fixed and string build numbers disagree"));
                }
                identity[2..].copy_from_slice(&build);
            }
            result.engine = Some(identity);
        } else if compatibility.is_some() {
            return Err(unsupported("malformed engine version"));
        }
        if let Some(text) = compatibility {
            let parsed = version_parts::<2>(text)
                .ok_or_else(|| unsupported("malformed compatibility version"))?;
            if !matches!(parsed, [1, 69] | [1, 71] | [1, 72]) {
                return Err(unsupported(format!("unrecognized Compatibility {text}")));
            }
            result.compatibility = Some(parsed);
        }
        Ok(result)
    }

    // Only the surveyed x86 builds select these contracts. A compatibility
    // number alone does not identify the operand layout of any selector.
    fn legacy_handlers(self) -> InstructionVariants {
        let Some([1, minor, build, revision]) = self.engine else {
            return InstructionVariants::default();
        };
        let version = (minor, build, revision);
        let trial = version == (58, 389, 2);
        let pre_169 = matches!(version, (58, 389, 2) | (63, 396, 2) | (64, 398, 3) | (66, 428, 6));
        let early_169 = matches!(version, (69, 438, 1) | (69, 444, 2));
        let retail = version == (69, 451, 3);
        let hd = version == (69, 472, 2);
        let raw = pre_169 || early_169 || retail;
        let close_handle_only = matches!(version, (547, 0, 0) | (553, 3, 0));
        let font_exists = close_handle_only
            || matches!(version, (529, 2, 0) | (535, 1, 0) | (573, 2, 0));
        InstructionVariants {
            early_window: trial,
            early_sprite_scale: trial,
            early_text_layout: trial,
            status_only_global_load: pre_169 || early_169,
            error_on_unknown_thread: pre_169,
            raw_range_read: raw,
            stop_audio_on_minimize: raw,
            synchronous_movie: retail,
            unconditional_window_move: retail,
            secondary_offset_92: hd,
            program_path: version == (492, 1, 0),
            muldiv_store: version == (492, 1, 0),
            close_handle_only,
            font_exists,
            append_string: raw || hd || font_exists
                || matches!(version, (492, 1, 0) | (494, 0, 0) | (588, 3, 0)),
            ..Default::default()
        }
    }

    // BP 6C gained the byte-count result in engine 1.654. Both layouts occur
    // under Compatibility 1.72.
    fn getchar_layout(self) -> Option<GetcharLayout> {
        self.engine.map(|version| {
            if version >= [1, 654, 0, 0] {
                GetcharLayout::WithByteCount
            } else {
                GetcharLayout::Legacy
            }
        })
    }

    fn archive_enumeration_success_status(self) -> Option<i32> {
        match self.engine {
            // Madokino 499680 pushes the result of 474780, whose size query
            // and directory copy both write the out parameter and return 1.
            Some([1, 663, 3, 0]) => Some(1),
            // Lovepical 1.680's anmdef._bp continues loading on status zero.
            Some([1, 680, 0, 0]) => Some(0),
            _ => None,
        }
    }

    fn extended_icon_item_draw_disable(self) -> Option<bool> {
        match self.engine {
            // Lovepical 1.680 constructs each DCIPIconEx item child with
            // draw-enabled = !(item+0xC0 & 0x40) (4A18AC -> 4A198B ->
            // 47C400 -> 46C760). The 1.622 reference does not consume bit 6,
            // so only the audited build enables this interpretation.
            Some([1, 680, 0, 0]) => Some(true),
            _ => None,
        }
    }

    fn fused(self, width: usize, complete: bool, compact: bool) -> Result<bool> {
        // 1.685.3 and NSM 1.686.4 omit D4..DF, unlike Triple Pairing 1.687.
        // All three have the x64 E2/E8..EA/F0..F2/F4/F5/F7..FB fused family
        // and the same audited native contracts. No import name or game-name
        // whitelist.
        let audited = matches!(
            self.engine,
            Some([1, 685, 3, 0] | [1, 686, 4, 0] | [1, 687, 0, 0])
        );
        if audited && (width != 8 || !compact || self.compatibility.is_some_and(|c| c != [1, 72])) {
            return Err(unsupported(
                "declared 1.685.3/1.686.4/1.687 conflicts with native dispatch layout",
            ));
        }
        if width == 8 && compact && !complete && !audited {
            return Err(unsupported("unreviewed compact native ABI build"));
        }
        let fused = complete || (audited && compact);
        if fused && self.compatibility.is_some_and(|c| c != [1, 72]) {
            return Err(unsupported("fused dispatch conflicts with declared compatibility"));
        }
        Ok(fused)
    }

    fn identifies_wrapped_legacy_dispatch(self, table: &[u64]) -> bool {
        // The audited 32-bit 1.663.3 runtime uses the legacy frame tag
        // with BP76 present. Its wrapper leaves the dispatch table intact
        // even when the opcode bodies cannot be read on disk.
        self.engine == Some([1, 663, 3, 0])
            && self.compatibility == Some([1, 72])
            && table[0x76] != 0
            && table[0x77] != 0
            && [0xd4, 0xe2, 0xf4, 0xfa, 0xfb]
                .into_iter()
                .all(|opcode| table[opcode] == 0)
    }
}

struct Executable<'a> {
    pe: pelite::PeFile<'a>,
    base: u64,
    width: usize,
}

fn x86_dispatch_address(code: &[u8]) -> Option<u32> {
    // 1.656.2 loads table[selector] into EAX and calls the checked register.
    if code.get(30..36) == Some(&[0x0f, 0xb6, 0xc8, 0x8b, 0x04, 0x8d])
        && code.get(40..47) == Some(&[0x85, 0xc0, 0x74, 0x15, 0x56, 0xff, 0xd0])
    {
        return Some(u32::from_le_bytes(code[36..40].try_into().ok()?));
    }
    let load = code.get(29..36)?;
    let call = code.get(71..78)?;
    if !load.starts_with(&[0x8b, 0x04, 0xb5])
        || !call.starts_with(&[0xff, 0x14, 0xb5])
        || load[3..] != call[3..]
    {
        return None;
    }
    Some(u32::from_le_bytes(load[3..].try_into().ok()?))
}

// Match complete x86 instructions at the observed offsets. A relative call
// target is compared by address within each wrapper, never by file offset.
fn same_x86_calls(body: &[u8], positions: &[usize]) -> bool {
    let mut target = None;
    for &pos in positions {
        let Some([0xe8, a, b, c, d]) = body.get(pos..pos + 5) else {
            return false;
        };
        let destination = pos as i64 + 5 + i64::from(i32::from_le_bytes([*a, *b, *c, *d]));
        if target.replace(destination).is_some_and(|old| old != destination) {
            return false;
        }
    }
    true
}

fn x86_variants(eq: &[u8], get: &[u8], ee: &[u8], ef: &[u8], caret: &[u8]) -> InstructionVariants {
    InstructionVariants {
        // 44BF70 / 45C110 compare the raw byte strings in pairs.
        byte_string_equality: same_x86_calls(eq, &[8, 16])
            && eq.get(21..32)
                == Some(&[
                    0x83, 0xc4, 8, 0x8a, 0x10, 0x8a, 0x1e, 0x8a, 0xca, 0x3a, 0xd3,
                ]),
        // 44C040 / 45C1E0 call the operand writer three times.
        getchar_three_results: same_x86_calls(get, &[35, 43, 64])
            && get.get(69..74) == Some(&[0x5f, 0x33, 0xc0, 0x5e, 0xc3]),
        // 453500 / 463EA0 pop three cells and return directly after the setter.
        caret_without_status: same_x86_calls(caret, &[9, 18, 27])
            && caret.get(32..36) == Some(&[0x57, 0x53, 0x50, 0xe8])
            && caret.get(40..49) == Some(&[0x83, 0xc4, 0x0c, 0x33, 0xc0, 0x5f, 0x5e, 0x5b, 0xc3]),
        // 45C160 / 46EF20 and 45C180 / 46EF40 push EAX before returning.
        system_ee_result: ee.first() == Some(&0xe8)
            && ee.get(5..11) == Some(&[0x8b, 0x4c, 0x24, 4, 0x50, 0xe8])
            && ee.get(15..18) == Some(&[0x33, 0xc0, 0xc3]),
        system_ef_result: ef.starts_with(&[0x56, 0x8b, 0x74, 0x24, 8, 0x8b, 0xce, 0xe8])
            && ef.get(12..14) == Some(&[0x50, 0xe8])
            && ef.get(18..25) == Some(&[0x83, 0xc4, 4, 0x8b, 0xce, 0x50, 0xe8])
            && ef.get(29..33) == Some(&[0x33, 0xc0, 0x5e, 0xc3]),
        ..Default::default()
    }
}

impl<'a> Executable<'a> {
    fn code(&self, va: u64) -> Option<&'a [u8]> {
        let rva = u32::try_from(va.checked_sub(self.base)?).ok()?;
        let section = self.pe.section_headers().iter().find(|s| {
            s.Characteristics & 0x20000000 != 0
                && rva >= s.VirtualAddress
                && rva - s.VirtualAddress < s.SizeOfRawData
        })?;
        self.pe
            .get_section_bytes(section)
            .ok()?
            .get((rva - section.VirtualAddress) as usize..)
    }

    fn tables(&self, required: &[usize], absent: &[usize]) -> Vec<Vec<u64>> {
        let mut found = Vec::new();
        for section in self.pe.section_headers() {
            let Ok(bytes) = self.pe.get_section_bytes(section) else {
                continue;
            };
            let size = 256 * self.width;
            for start in (0..bytes.len().saturating_sub(size).saturating_add(1)).step_by(self.width)
            {
                let Some(table) = bytes.get(start..start + size) else {
                    continue;
                };
                let pointer = |index: usize| {
                    table[index * self.width..(index + 1) * self.width]
                        .iter()
                        .enumerate()
                        .fold(0u64, |v, (i, b)| v | (u64::from(*b) << (i * 8)))
                };
                if absent.iter().all(|&i| pointer(i) == 0)
                    && required.iter().all(|&i| self.code(pointer(i)).is_some())
                {
                    found.push((0..256).map(pointer).collect());
                    if found.len() > 8 {
                        return Vec::new();
                    }
                }
            }
        }
        found
    }

    fn calls(&self, function: u64) -> Vec<u64> {
        let Some(bytes) = self.code(function) else {
            return Vec::new();
        };
        bytes[..bytes.len().min(96)]
            .windows(5)
            .enumerate()
            .filter_map(|(offset, bytes)| {
                if bytes[0] != 0xe8 {
                    return None;
                }
                let displacement = i32::from_le_bytes(bytes[1..5].try_into().ok()?);
                let address = function
                    .checked_add(offset as u64 + 5)?
                    .checked_add_signed(i64::from(displacement))?;
                self.code(address).map(|_| address)
            })
            .collect()
    }

    // Arcana 484AA0 and Amairo 2 484AF0 load the selector into ECX,
    // check the target, then call it through EAX. Only slot zero is present.
    fn x86_sort_dispatch(&self, code: &[u8]) -> Option<u32> {
        if code.get(30..36) != Some(&[0x0f, 0xb6, 0xc8, 0x8b, 0x04, 0x8d])
            || code.get(40..47) != Some(&[0x85, 0xc0, 0x74, 0x15, 0x56, 0xff, 0xd0])
        {
            return None;
        }
        let address = u32::from_le_bytes(code[36..40].try_into().ok()?);
        let sort = self.x86_table_body(address)?;
        // The worker takes four integers and a guest pointer, then pushes
        // the status of the record sort (Arcana 4A2580, Amairo 2 4A25E0).
        let matches = sort.starts_with(&[0x55, 0x8b, 0xec, 0x51, 0x8b, 0x4d, 8, 0x53, 0x56, 0x57])
            && [10, 18, 25, 32, 39, 53, 65].iter().all(|&i| sort.get(i) == Some(&0xe8))
            && sort.get(58..65) == Some(&[0x8b, 0x4d, 8, 0x83, 0xc4, 0x0c, 0x50])
            && sort.get(70..79) == Some(&[0x5f, 0x5e, 0x33, 0xc0, 0x5b, 0x8b, 0xe5, 0x5d, 0xc3]);
        matches.then_some(address)
    }

    /// Follow the x86 dispatcher's checked table load and indirect call.
    /// Only use a selector when both instructions reference the same table.
    fn selector_body(&self, dispatcher: u64, id: u8) -> Option<&'a [u8]> {
        self.code(self.selector_address(dispatcher, id)?)
    }

    fn selector_address(&self, dispatcher: u64, id: u8) -> Option<u64> {
        let code = self.code(dispatcher)?.get(..78)?;
        let address = x86_dispatch_address(code)?.checked_add(u32::from(id) * 4)?;
        self.x86_table_pointer(address)
    }

    fn x86_table_body(&self, address: u32) -> Option<&'a [u8]> {
        self.code(self.x86_table_pointer(address)?)
    }

    fn x86_table_pointer(&self, address: u32) -> Option<u64> {
        self.data_pointer(u64::from(address), 4)
    }

    fn data_pointer(&self, address: u64, width: usize) -> Option<u64> {
        let rva = u32::try_from(address.checked_sub(self.base)?).ok()?;
        let section = self.pe.section_headers().iter().find(|s| {
            s.Characteristics & 0x20000000 == 0
                && rva >= s.VirtualAddress
                && rva - s.VirtualAddress < s.SizeOfRawData
        })?;
        let offset = usize::try_from(rva - section.VirtualAddress).ok()?;
        let slot = self
            .pe
            .get_section_bytes(section)
            .ok()?
            .get(offset..)?
            .get(..width)?;
        match width {
            4 => Some(u64::from(u32::from_le_bytes(slot.try_into().ok()?))),
            8 => Some(u64::from_le_bytes(slot.try_into().ok()?)),
            _ => None,
        }
    }

    // The x64 system dispatcher loads its table with a RIP-relative LEA.
    // Keep this recognition local to the surveyed system wrappers.
    fn system_handler(&self, dispatcher: u64, id: u8) -> Option<u64> {
        if self.width == 4 {
            return self.selector_address(dispatcher, id);
        }
        let code = self.code(dispatcher)?;
        if code.get(17..24)? != [0x44, 0x0f, 0xb6, 0xc0, 0x48, 0x8d, 0x15]
            || code.get(28..35)? != [0x4a, 0x8b, 0x14, 0xc2, 0x48, 0x85, 0xd2]
        {
            return None;
        }
        let disp = i32::from_le_bytes(code[24..28].try_into().ok()?);
        let table = dispatcher.checked_add(28)?.checked_add_signed(i64::from(disp))?;
        self.data_pointer(table.checked_add(u64::from(id) * 8)?, 8)
    }

    // Sys81:39 pops three pointers, passes them to the directory helper,
    // then pushes its return register. The wrapper itself always returns zero.
    fn archive_enumeration_status(&self, dispatcher: u64) -> Option<i32> {
        let handler = self.system_handler(dispatcher, 0x39)?;
        let wrapper = self.code(handler)?;
        let offset = match self.width {
            4 if same_x86_calls(wrapper, &[11, 20, 29])
                && wrapper.get(34..39)? == [0x57, 0x8b, 0xd6, 0x8b, 0xc8]
                && wrapper.get(44..51)? == [0x83, 0xc4, 4, 0x8b, 0xcb, 0x50, 0xe8] => 39,
            8 if same_x86_calls(wrapper, &[18, 29, 40])
                && wrapper.get(45..54)? == [0x4c, 0x8b, 0xc7, 0x48, 0x8b, 0xd3, 0x48, 0x8b, 0xc8]
                && wrapper.get(59..65)? == [0x8b, 0xd0, 0x48, 0x8b, 0xce, 0xe8] => 54,
            _ => return None,
        };
        let body = self.code(self.x86_call_target(handler, offset)?)?;
        // Both the copy and size paths write through size_out, release the
        // same directory buffer and clear EAX after the release call.
        let zero = match self.width {
            // 1.678 / 1.680 x86
            4 => body.get(206..208)? == [0x89, 0x01]
                && body.get(293..295)? == [0x89, 0x31]
                && same_x86_calls(body, &[208, 295])
                && [213, 300].into_iter().all(|i| {
                    body.get(i..i + 5) == Some(&[0x83, 0xc4, 4, 0x33, 0xc0])
                }),
            // 1.683.6 x64 (1400E8CB0 -> 1400B8020), also 1.686.4 and 1.687.
            8 => body.get(208..211)? == [0x44, 0x89, 0x17]
                && body.get(301..304)? == [0x44, 0x89, 0x0f]
                && same_x86_calls(body, &[211, 304])
                && body.get(216..218)? == [0x33, 0xc0]
                && body.get(309..311)? == [0x33, 0xc0],
            _ => false,
        };
        zero.then_some(0)
    }

    // Graph90:9A translates 0x80000008 to 1 and pushes it even on
    // interpreters without fused BP instructions.
    fn caret_with_status(&self, dispatcher: u64) -> Option<bool> {
        let body = self.code(self.system_handler(dispatcher, 0x9a)?)?;
        Some(match self.width {
            4 => same_x86_calls(body, &[9, 16, 23])
                && body.get(48..53)? == [0x3d, 8, 0, 0, 0x80]
                && body.get(58..65)? == [0xbb, 1, 0, 0, 0, 0x53, 0xe8],
            8 => same_x86_calls(body, &[7, 18, 29])
                && body.get(54..59)? == [0x3d, 8, 0, 0, 0x80]
                && body.get(61..67)? == [0x41, 0xba, 1, 0, 0, 0]
                && body.get(70..74)? == [0x41, 0x8b, 0xd2, 0xe8],
            _ => false,
        })
    }

    fn raster_wait_variant(&self, dispatcher: u64) -> Option<RasterWaitVariant> {
        let flag = self.system_handler(dispatcher, 0x6e)?;
        let body = self.code(flag)?;
        if self.width == 4 && body.starts_with(&[0x8b, 0x4c, 0x24, 4, 0xe8])
            && body.get(9..11)? == [0x50, 0xe8]
            && body.get(15..21)? == [0x83, 0xc4, 4, 0x33, 0xc0, 0xc3]
        {
            return Some(RasterWaitVariant::FlagOnly);
        }
        // 1.656.2/3, 1.680 and 1.687/1.689.1 respectively. Match the
        // shared display setup callee, independently of the API set.
        let setup = self.system_handler(dispatcher, 0x60)?;
        let (flag_call, setup_call) = match self.width {
            4 if body.get(41..48)? == [0x83, 0xc4, 4, 0x33, 0xc0, 0x5d, 0xc3] => (36, 42),
            4 if body.get(47..54)? == [0x83, 0xc4, 12, 0x33, 0xc0, 0x5d, 0xc3] => (42, 49),
            8 if body.get(54..61)? == [0x33, 0xc0, 0x48, 0x83, 0xc4, 0x38, 0xc3] => (49, 64),
            _ => return None,
        };
        let target = self.x86_call_target(flag, flag_call)?;
        self.code(target)?;
        (target == self.x86_call_target(setup, setup_call)?)
            .then_some(RasterWaitVariant::Reconfigure)
    }

    fn x86_call_target(&self, address: u64, offset: usize) -> Option<u64> {
        let [0xe8, a, b, c, d] = self.code(address)?.get(offset..offset + 5)? else {
            return None;
        };
        address.checked_add(offset as u64 + 5)?
            .checked_add_signed(i64::from(i32::from_le_bytes([*a, *b, *c, *d])))
    }

    // 1.656.2 4957E0 / 495810 / 495830. The opening and closing wrappers
    // identify the pointer pop, integer pop and result push used by EE.
    fn x86_extension_modules(&self, dispatcher: u64) -> Option<bool> {
        let open = self.selector_address(dispatcher, 0xec)?;
        let close = self.selector_address(dispatcher, 0xed)?;
        let invoke = self.selector_address(dispatcher, 0xee)?;
        let pointer = self.x86_call_target(open, 10)?;
        let integer = self.x86_call_target(close, 6)?;
        let push = self.x86_call_target(open, 36)?;
        let body = self.code(invoke)?;
        Some(pointer != integer
            && self.x86_call_target(open, 19)? == pointer
            && self.x86_call_target(close, 22)? == push
            && self.x86_call_target(invoke, 131)? == push
            && body.get(20..28) == Some(&[0xf7, 0xc6, 0, 0, 0xff, 0xff, 0x74, 7])
            && body.get(45..50) == Some(&[0x66, 0x85, 0xf6, 0x74, 7])
            && [28, 50, 82].iter().all(|&i| self.x86_call_target(invoke, i) == Some(pointer))
            && [13, 35, 57, 68, 75].iter().all(|&i| self.x86_call_target(invoke, i) == Some(integer)))
    }

    fn graph_control_enables_draw(&self, dispatcher: u64) -> Option<bool> {
        // 90:20 and 90:21 share a factory. Its alpha-only path forwards
        // to the same initializer as the position/alpha path.
        let alpha = self.selector_address(dispatcher, 0x20)?;
        let position = self.selector_address(dispatcher, 0x21)?;
        let factory = self.x86_call_target(alpha, 0x76)?;
        if self.x86_call_target(position, 0xa0)? != factory {
            return None;
        }
        let init = self.x86_call_target(factory, 0xca)?;
        let alpha_init = self.x86_call_target(factory, 0xd8)?;
        // The shared initializer calls the draw-enable virtual with true,
        // before invalidating the target through the next virtual.
        Some(self.x86_call_target(alpha_init, 0x30)? == init
            && self.code(init)?.get(0x8e..0xa3) == Some(&[
                0x6a, 1, 0x89, 0x4e, 0x5c, 0x8b, 0x4e, 0x24, 0x8b, 0x11, 0xff, 0x52,
                4, 0x8b, 0x4e, 0x24, 0x8b, 1, 0xff, 0x50, 8,
            ]))
    }

    fn instruction_variants(&self, table: &[u64]) -> InstructionVariants {
        let bp = |index: usize| self.code(table[index]).unwrap_or_default();
        let handler = |group: usize, id| self.selector_body(table[group], id).unwrap_or_default();
        // 1.494 and 1.573.2 use the same x86 wrappers with relocated calls.
        // Check each body independently, including the return sequence.
        let mut variants = x86_variants(
            bp(0x69),
            bp(0x6c),
            handler(0x80, 0xee),
            handler(0x80, 0xef),
            handler(0x90, 0x9a),
        );
        variants.extension_modules = self.x86_extension_modules(table[0x80]) == Some(true);
        variants.control_enables_draw = self.graph_control_enables_draw(table[0x90]) == Some(true);
        // The 1.29 background controller pops two flags and forwards them
        // without pushing a result. Later builds place this call at 90:4C.
        let background = handler(0x90, 0x48);
        variants.background_control_48 = background.starts_with(&[0x56, 0x8b, 0x74, 0x24, 8, 0x57, 0x8b, 0xce])
            && same_x86_calls(background, &[8, 17])
            && background.get(13..17) == Some(&[0x8b, 0xce, 0x8b, 0xf8])
            && background.get(22..25) == Some(&[0x57, 0x50, 0xe8])
            && background.get(29..37) == Some(&[0x83, 0xc4, 8, 0x33, 0xc0, 0x5f, 0x5e, 0xc3]);
        // 4265C0 binds two bitmap regions and a mask, then sets alpha.
        // The nine-operand handler also takes a mask shift.
        let masked_background = handler(0x90, 0x43);
        variants.background_mask_without_shift = masked_background.starts_with(&[0x81, 0xec, 0x14, 1, 0, 0, 0x53, 0x55, 0x56])
            && same_x86_calls(masked_background, &[19, 28, 37, 48, 59, 70, 79, 90])
            && masked_background.get(101) == Some(&0xe8)
            && masked_background.get(134) == Some(&0xe8)
            && masked_background.get(139..146) == Some(&[0x83, 0xc4, 0x28, 0x48, 0x83, 0xf8, 4]);
        // Build 337.2 retrieves the launch mode and pushes it without
        // consuming any guest operands.
        let launcher = handler(0x80, 0xfc);
        variants.launcher_mode_fc = launcher.first() == Some(&0xe8)
            && launcher.get(5..11) == Some(&[0x8b, 0x4c, 0x24, 4, 0x50, 0xe8])
            && launcher.get(15..18) == Some(&[0x33, 0xc0, 0xc3]);
        // 429D80 queries a scope using its high-byte tag and pushes the bits.
        let input = handler(0x80, 0x1b);
        variants.input_query_1b = input.starts_with(&[0x56, 0x8b, 0x74, 0x24, 8, 0x8b, 0xce, 0xe8])
            && input.get(12..23) == Some(&[0xc1, 0xe0, 0x18, 0x05, 0xff, 0xff, 0xff, 0, 0x50, 0x50, 0xe8])
            && input.get(27..34) == Some(&[0x83, 0xc4, 8, 0x8b, 0xce, 0x50, 0xe8])
            && input.get(38..42) == Some(&[0x33, 0xc0, 0x5e, 0xc3]);
        // 429DB0 sends six operands to the cursor interpolator and returns
        // without the input-state result of the later 80:1C.
        let motion = handler(0x80, 0x1c);
        variants.cursor_motion_1c = motion.starts_with(&[0x51, 0x53, 0x55, 0x56])
            && same_x86_calls(motion, &[11, 20, 29, 38, 49, 60])
            && motion.get(73..80) == Some(&[0x57, 0x53, 0x55, 0x51, 0x52, 0x50, 0xe8])
            && motion.get(84..95) == Some(&[0x83, 0xc4, 0x18, 0x33, 0xc0, 0x5f, 0x5e, 0x5d, 0x5b, 0x59, 0xc3]);
        let message = handler(0x80, 0xff);
        variants.message_box_ff = message.starts_with(&[0x8b, 0x44, 0x24, 4, 0x50, 0xe8])
            && message.get(16..22) == Some(&[0x83, 0xc4, 4, 0x6a, 0x40, 0x68])
            && message.get(26..30) == Some(&[0x50, 0x51, 0xff, 0x15])
            && message.get(34..37) == Some(&[0x33, 0xc0, 0xc3]);
        let load = handler(0x80, 0x80);
        variants.status_only_global_load = load.starts_with(&[0x56, 0xe8])
            && load.get(10..21) == Some(&[0x85, 0xc0, 0x74, 0x3e, 0x3d, 1, 0, 0, 0x80, 0x74, 0x26])
            && same_x86_calls(load, &[50, 67, 81])
            && load.get(86..90) == Some(&[0x33, 0xc0, 0x5e, 0xc3]);
        let title = handler(0x80, 0x64);
        variants.window_title_64 = title.starts_with(&[0x8b, 0x44, 0x24, 4, 0x50, 0xe8])
            && title.get(10..12) == Some(&[0x8b, 0x0d])
            && title.get(16..23) == Some(&[0x83, 0xc4, 4, 0x50, 0x51, 0xff, 0x15])
            && title.get(27..30) == Some(&[0x33, 0xc0, 0xc3]);
        let cursor = handler(0x80, 0x62);
        variants.cursor_index_62 = cursor.starts_with(&[0x81, 0xec, 0, 1, 0, 0, 0x56, 0x57])
            && cursor.get(22..33) == Some(&[0x8b, 0xf0, 0x85, 0xf6, 0x7c, 5, 0x83, 0xfe, 4, 0x7e, 0x1e])
            && cursor.get(63..65) == Some(&[0x89, 0x35])
            && cursor.get(69..80) == Some(&[0x5f, 0x33, 0xc0, 0x5e, 0x81, 0xc4, 0, 1, 0, 0, 0xc3]);
        // The older graphics wrappers keep distinct selector numbers even
        // when the runtime can reuse their later equivalents.
        let text = handler(0x90, 0x1a);
        variants.bitmap_text_1a = text.starts_with(&[0x81, 0xec, 0x20, 1, 0, 0, 0x53, 0x55, 0x56])
            && same_x86_calls(text, &[19, 30, 41, 52, 63, 72, 94, 105, 116])
            && text.get(80) == Some(&0xe8)
            && text.get(340) == Some(&0xe8);
        // 425E40 allocates the output from two 16.16 scale factors.
        let scale = handler(0x90, 0x1c);
        variants.scale_bitmap_1c = scale.starts_with(&[0x81, 0xec, 8, 1, 0, 0])
            && same_x86_calls(scale, &[19, 28, 39, 50, 59])
            && scale.get(74..80) == Some(&[0x55, 0x50, 0x51, 0x57, 0x53, 0xe8])
            && scale.get(84..96) == Some(&[0x83, 0xc4, 0x14, 0x48, 0x74, 0x13, 0x48, 0x74, 0x2e, 0x48, 0x74, 0x49]);
        let invert = handler(0x90, 0x1e);
        variants.invert_gray_bitmap_1e = invert.starts_with(&[0x56, 0x8b, 0x74, 0x24, 8, 0x8b, 0xce, 0xe8])
            && invert.get(12..14) == Some(&[0x50, 0xe8])
            && invert.get(18..32) == Some(&[0x83, 0xc4, 4, 0x33, 0xc9, 0x85, 0xc0, 0x0f, 0x94, 0xc1, 0x51, 0x8b, 0xce, 0xe8])
            && invert.get(36..40) == Some(&[0x33, 0xc0, 0x5e, 0xc3]);
        let sprite = handler(0x90, 0x55);
        variants.sprite_bitmap_55 = sprite.starts_with(&[0x83, 0xec, 0x0c, 0x53, 0x55, 0x56])
            && same_x86_calls(sprite, &[13, 22, 31, 40, 51, 62, 73])
            && sprite.get(142..149) == Some(&[0x83, 0xc4, 0x3c, 0x85, 0xc0, 0x75, 0x0e]);
        let dual = handler(0x90, 0x56);
        variants.dual_sprite_56 = dual.starts_with(&[0x83, 0xec, 0x14, 0x53, 0x55, 0x56])
            && same_x86_calls(dual, &[13, 24, 33, 42, 51, 62, 73, 84, 95])
            && same_x86_calls(dual, &[110, 121])
            && dual.get(180) == Some(&0xe8)
            && dual.get(185..192) == Some(&[0x83, 0xc4, 0x4c, 0x85, 0xc0, 0x75, 0x0e]);
        let font = handler(0x90, 0x87);
        variants.window_font_87 = font.starts_with(&[0x81, 0xec, 0x10, 1, 0, 0, 0x53, 0x55, 0x56])
            && same_x86_calls(font, &[19, 28, 37, 48, 59, 70, 79])
            && font.get(123..129) == Some(&[0x83, 0xc4, 0x24, 0x83, 0xf8, 3]);
        let spacing = handler(0x90, 0x8a);
        variants.window_spacing_8a = spacing.starts_with(&[0x81, 0xec, 0, 1, 0, 0, 0x56])
            && same_x86_calls(spacing, &[17, 26])
            && spacing.get(31..34) == Some(&[0x57, 0x50, 0xe8])
            && spacing.get(38..50) == Some(&[0x83, 0xc4, 8, 0x83, 0xf8, 1, 0x74, 0x10, 0x83, 0xf8, 0xff, 0x74]);
        let mask = handler(0x90, 0x8b);
        variants.window_mask_8b = mask.starts_with(&[0x53, 0x56, 0x8b, 0x74, 0x24, 0x0c, 0x57, 0x8b, 0xce])
            && same_x86_calls(mask, &[9, 18, 27])
            && mask.get(32..36) == Some(&[0x57, 0x53, 0x50, 0xe8])
            && mask.get(40..47) == Some(&[0x83, 0xc4, 0x0c, 0x85, 0xc0, 0x75, 0x0e]);
        let clear = handler(0x90, 0x8c);
        variants.window_clear_8c = clear.starts_with(&[0x56, 0x8b, 0x74, 0x24, 8, 0x8b, 0xce, 0xe8])
            && clear.get(12..14) == Some(&[0x50, 0xe8])
            && clear.get(18..25) == Some(&[0x83, 0xc4, 4, 0x85, 0xc0, 0x75, 0x0e])
            && clear.get(39..43) == Some(&[0x33, 0xc0, 0x5e, 0xc3]);
        let bitmap = handler(0x90, 0x8d);
        variants.window_bitmap_8d = bitmap.starts_with(&[0x81, 0xec, 0x0c, 1, 0, 0, 0x53, 0x55, 0x56])
            && same_x86_calls(bitmap, &[19, 28, 37, 46, 57, 68])
            && bitmap.get(121..134) == Some(&[0x83, 0xc4, 0x30, 0x83, 0xf8, 1, 0x74, 0x18, 0x83, 0xf8, 2, 0x74, 0x31]);
        let layout = handler(0x91, 0x98);
        variants.four_arg_text_layout = layout.starts_with(&[0x81, 0xec, 0, 1, 0, 0])
            && same_x86_calls(layout, &[19, 28, 37, 46])
            && layout.get(51..56) == Some(&[0x53, 0x57, 0x55, 0x50, 0xe8])
            && layout.get(60..70) == Some(&[0x83, 0xc4, 0x10, 0x3d, 1, 0, 0, 0x80, 0x75, 0x1e]);
        // The snow routines at 424750, 424800 and 4248C0 predate the
        // separate particle kinds. Only the style ends in a guest pointer.
        let count = handler(0xc0, 0x10);
        variants.snow_count_10 = same_x86_calls(count, &[19, 28, 37, 46])
            && count.get(51..56) == Some(&[0x53, 0x55, 0x57, 0x50, 0xe8])
            && count.get(60..71) == Some(&[0x83, 0xc4, 0x10, 0x83, 0xe8, 5, 0x74, 0x18, 0x48, 0x74, 0x33]);
        let snow = handler(0xc0, 0x14);
        variants.snow_bitmap_14 = same_x86_calls(snow, &[18, 27])
            && snow.get(32..37) == Some(&[0x8b, 0xd8, 0x57, 0x53, 0xe8])
            && snow.get(41..51) == Some(&[0x83, 0xc4, 8, 0x3d, 2, 0, 0, 0x80, 0x74, 0x1a])
            && snow.get(58..65) == Some(&[0x3d, 5, 0, 0, 0x80, 0x74, 0x48]);
        let style = handler(0xc0, 0x15);
        variants.snow_style_15 = style.get(17..19) == Some(&[0x56, 0xe8])
            && same_x86_calls(style, &[30, 39, 50, 61, 72, 83, 94, 105, 116, 127])
            && style.get(138..144) == Some(&[0x8b, 3, 0x8d, 0x4c, 0x24, 0x30])
            && style.get(187) == Some(&0xe8)
            && style.get(192..199) == Some(&[0x83, 0xc4, 0x2c, 0x85, 0xc0, 0x75, 0x1e]);
        // Build 337.2 leaves archive loading at A0:11. A0:12 pops a
        // channel and play flag and forwards its inverse as pause.
        let playback = handler(0xa0, 0x12);
        variants.bgm_playback_12 = playback.starts_with(&[0x53, 0x56, 0x8b, 0x74, 0x24, 0x0c, 0x57, 0x8b, 0xce])
            && same_x86_calls(playback, &[9, 18])
            && playback.get(32..42) == Some(&[0x33, 0xc0, 0x85, 0xdb, 0x0f, 0x94, 0xc0, 0x50, 0x57, 0xe8])
            && playback.get(46..55) == Some(&[0x83, 0xc4, 0x10, 0x33, 0xc0, 0x5f, 0x5e, 0x5b, 0xc3]);
        let ramp = handler(0xa0, 0x14);
        variants.bgm_ramp_14 = ramp.starts_with(&[0x53, 0x55, 0x56, 0x8b, 0x74, 0x24, 0x10, 0x57, 0x8b, 0xce])
            && same_x86_calls(ramp, &[10, 19, 28])
            && ramp.get(49..53) == Some(&[0x55, 0x57, 0x53, 0xe8])
            && ramp.get(57..67) == Some(&[0x83, 0xc4, 0x1c, 0x33, 0xc0, 0x5f, 0x5e, 0x5d, 0x5b, 0xc3]);
        // A direct return (46AD70, 4406D0) takes no BP operands.
        let hook = bp(0x7f);
        // Itsusora 43AE40 and KiraKira 43FE80 use only local buffers.
        variants.bp_7f_no_operands = hook.starts_with(&[0x33, 0xc0, 0xc3])
            || (hook.starts_with(&[0x81, 0xec, 8, 1, 0, 0, 0x8d, 0x44, 0x24, 0, 0x8d, 0x4c, 0x24, 4])
                && hook.get(33..35) == Some(&[0xff, 0x15])
                && hook.get(39..48) == Some(&[0x33, 0xc0, 0x81, 0xc4, 8, 1, 0, 0, 0xc3]));
        if let Some(address) = self.x86_sort_dispatch(hook) {
            variants.bp_7f_sort = true;
            // Haruka CN 1.680 table 521878 also contains the binary and
            // text buffer handlers, independent of fused BP instructions.
            variants.bp_7f_buffers = (0x80..=0x86).chain(0x88..=0x8b).all(|id| {
                address.checked_add(id * 4).and_then(|slot| self.x86_table_body(slot)).is_some()
            });
        }
        // The older string-table insertion wrappers return immediately
        // after cleaning the two host arguments, without pushing an index.
        let add = handler(0x80, 0xdc);
        variants.append_string = add.starts_with(&[0x56, 0x8b, 0x74, 0x24, 8, 0x57, 0x56, 0xe8])
            && add.get(19) == Some(&0xe8)
            && add.get(24..27) == Some(&[0x57, 0x50, 0xe8])
            && add.get(31..39) == Some(&[0x83, 0xc4, 8, 0x33, 0xc0, 0x5f, 0x5e, 0xc3]);
        variants
    }

    fn sound_bound(&self, function: u64) -> Option<usize> {
        let calls = self.calls(function);
        // A0:09 pops volume and channel, checks volume, then checks SE index.
        // FD 49B0B0, Lovepical 4E5F30, Dokai 1400E3210 use this order.
        if calls.len() < 4 || calls[0] != calls[1] {
            return None;
        }
        let bytes = self.code(calls[3])?;
        let mut bounds = bytes[..bytes.len().min(40)].windows(7).filter_map(|s| {
            match s {
                [0x81, 0xf9, a, b, c, d, 0x73] => {
                    Some(u32::from_le_bytes([*a, *b, *c, *d]) as usize)
                }
                [0x3d, a, b, c, d, 0x72, _] => Some(u32::from_le_bytes([*a, *b, *c, *d]) as usize),
                [0x83, 0xf8, bound, 0x72, ..] if *bound < 128 => Some(*bound as usize),
                _ => None,
            }
            .filter(|n| matches!(n, 64 | 128))
        });
        let bound = bounds.next()?;
        bounds.all(|other| other == bound).then_some(bound)
    }

    fn follow_thunks(&self, mut address: u64) -> Option<&'a [u8]> {
        for _ in 0..4 {
            let bytes = self.code(address)?;
            if bytes.first() != Some(&0xe9) {
                return Some(bytes);
            }
            let displacement = i32::from_le_bytes(bytes.get(1..5)?.try_into().ok()?);
            address = address
                .checked_add(5)?
                .checked_add_signed(i64::from(displacement))?;
        }
        None
    }

    fn legacy_graph_extensions(&self) -> bool {
        if self.width != 4 {
            return false;
        }
        // Confirm the old extended Graph91 table's two actual algorithms,
        // independently of IPL/title bytes (translations can change those).
        self.tables(&[0, 3, 6, 9, 10, 11, 12, 13, 14, 15], &[1, 2, 4, 5, 7, 8])
            .iter()
            .any(|table| {
                let mode = self.calls(table[9]);
                let option = self.calls(table[10]);
                if mode.len() < 3
                    || option.len() < 4
                    || option[0] != option[1]
                    || option[0] != mode[0]
                {
                    return false;
                }
                let (Some(mode), Some(option)) =
                    (self.follow_thunks(mode[1]), self.follow_thunks(option[2]))
                else {
                    return false;
                };
                let mode = &mode[..mode.len().min(32)];
                let option = &option[..option.len().min(80)];
                // 464000 and 4631B0 implement the same unsigned mode<=1
                // policy with separate-return and shared-return codegen.
                // 408840 / 407F30 accept exactly these two keys, return 25
                // otherwise, and store both supplied values unchanged.
                let mode_guard = (mode.starts_with(&[0x83, 0xf9, 1, 0x77])
                    && mode.windows(3).any(|s| s == [0x33, 0xc0, 0xc3]))
                    || mode.starts_with(&[0x33, 0xc0, 0x83, 0xf9, 1, 0x77]);
                mode_guard
                    && mode.windows(2).any(|s| s == [0x89, 0x0d])
                    && mode.windows(6).any(|s| s == [0xb8, 1, 0, 0, 0, 0xc3])
                    && option.windows(6).any(|s| s == [0x81, 0xf9, 0, 0, 0x22, 1])
                    && option
                        .windows(6)
                        .any(|s| s == [0x81, 0xf9, 0, 0x16, 0x11, 0x80])
                    && option.windows(5).any(|s| s == [0xb8, 25, 0, 0, 0])
                    && option.windows(3).any(|s| s == [0x33, 0xc0, 0xc3])
                    && option.windows(2).filter(|s| *s == [0x89, 0x15]).count() >= 2
            })
    }

    fn legacy_utf8_strings(&self) -> bool {
        if self.width != 4 { return false; }
        // ESchoolLife 1.683: 81:00 -> 494970 -> 49E510. Identify the
        // original CP932/UTF-8 selector independently of translated IPL/title
        // bytes and of unrelated Graph91 additions in the same release.
        self.tables(
            &[0, 4, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 0x20, 0x21, 0x27, 0x28, 0x30, 0x60, 0x62, 0x68],
            &[5, 0x12, 0x13, 0x15, 0x1a, 0x1c, 0x22, 0x23, 0x24, 0x25, 0x26],
        ).iter().any(|table| {
            let calls = self.calls(table[0]);
            let Some(code) = calls.get(1).and_then(|&call| self.follow_thunks(call)) else { return false };
            let code = &code[..code.len().min(80)];
            let stores: Vec<(u32, u32)> = code.windows(10).filter_map(|bytes| {
                (bytes[..2] == [0xc7, 0x05]).then(|| (
                    u32::from_le_bytes(bytes[2..6].try_into().unwrap()),
                    u32::from_le_bytes(bytes[6..10].try_into().unwrap()),
                ))
            }).collect();
            stores.iter().any(|&(address, value)| value == 65001 && stores.contains(&(address, 932)))
                && stores.iter().any(|&(address, value)| value == 1 && stores.contains(&(address, 0)))
                && code.windows(3).any(|bytes| bytes == [0x83, 0xe9, 1])
                && code.windows(3).any(|bytes| bytes == [0x33, 0xc0, 0xc3])
                && code.windows(5).any(|bytes| bytes == [0xb8, 1, 0, 0, 0])
        })
    }

    fn display_modes(&self) -> Option<[(i32,i32);16]> {
        // 1.687 heights[16] at 1401CB780, widths[16] at 1401CB7C0.
        // Discover their values rather than treating later size IDs as aliases
        // for old modes. Both prefixes and all sixteen dimensions must agree.
        for section in self.pe.section_headers() {
            if section.Characteristics & 0x20000000 != 0 {continue;}
            let Ok(bytes)=self.pe.get_section_bytes(section) else {continue};
            for data in bytes.windows(128).step_by(4) {
                let word=|i:usize|i32::from_le_bytes(data[i*4..i*4+4].try_into().unwrap());
                if (0..5).any(|i|word(i)!=[240,480,600,768,576][i] || word(16+i)!=[320,640,800,1024,1024][i]) {continue;}
                let sizes=std::array::from_fn(|i|(word(16+i),word(i)));
                if sizes.iter().all(|&(w,h)|(1..=16384).contains(&w)&&(1..=16384).contains(&h)) {return Some(sizes);}
            }
        }
        None
    }

    fn regions(&self) -> Option<(u32, u32)> {
        let mut found = None;
        for section in self
            .pe
            .section_headers()
            .iter()
            .filter(|s| s.Characteristics & 0x20000000 != 0)
        {
            let Ok(bytes) = self.pe.get_section_bytes(section) else {
                continue;
            };
            for s in bytes.windows(48) {
                // x86: push data; push code; push operand-ring; two stack LEAs;
                // call initialization. x64: stack data, r9d code, r8d ring.
                let pair = if self.width == 4
                    && s[0] == 0x68
                    && s[5] == 0x68
                    && s[10..15] == [0x68, 0, 0x10, 0, 0]
                    && s[15..17] == [0x8d, 0x95]
                    && s[21..23] == [0x8d, 0x8d]
                    && s[27] == 0xe8
                {
                    Some((
                        u32::from_le_bytes(s[6..10].try_into().ok()?),
                        u32::from_le_bytes(s[1..5].try_into().ok()?),
                    ))
                } else if self.width == 8
                    && s[..4] == [0xc7, 0x44, 0x24, 0x20]
                    && s[8..10] == [0x41, 0xb9]
                    && s[14..20] == [0x41, 0xb8, 0, 0x10, 0, 0]
                    && s[20..23] == [0x48, 0x8d, 0x54]
                    && s[25..29] == [0x48, 0x8d, 0x8c, 0x24]
                    && s[33] == 0xe8
                {
                    Some((
                        u32::from_le_bytes(s[10..14].try_into().ok()?),
                        u32::from_le_bytes(s[4..8].try_into().ok()?),
                    ))
                } else {
                    None
                };
                if let Some(pair) =
                    pair.filter(|&(code, data)| code == 0x800000 && data == 0x400000)
                {
                    if found.is_some_and(|old| old != pair) {
                        return None;
                    }
                    found = Some(pair);
                }
            }
        }
        found
    }
}

enum InspectOutcome {
    Ignored,
    Detected(Capabilities),
    /// Executable carries Ethornell's version resource, but its BP dispatch
    /// layout cannot be confirmed from the on-disk image.
    MissingDispatchLayout {
        version: NativeVersion,
        error: EthornellError,
        display_modes: Option<[(i32, i32); 16]>,
    },
}

fn versions_compatible(detected: NativeVersion, companion: NativeVersion) -> bool {
    let engine_ok = match (detected.engine, companion.engine) {
        (Some(a), Some(b)) => a == b,
        _ => true,
    };
    let compat_ok = match (detected.compatibility, companion.compatibility) {
        (Some(a), Some(b)) => a == b,
        _ => true,
    };
    engine_ok && compat_ok
}

fn inspect_pre_169(exe: &Executable<'_>) -> Option<Capabilities> {
    // These builds may lack VERSIONINFO. Match the full runtime banner,
    // the pre-81 dispatcher and frame-relative BP04 together.
    if exe.width != 4 {
        return None;
    }
    let banners: &[(&[u8], [u16; 4])] = &[
        (b"Ethornell - Buriko General Interpreter ver 1.29 ( build : 337.2 )", [1, 29, 337, 2]),
        (b"Ethornell - Buriko General Interpreter ver 1.58 ( build : 389.2 )", [1, 58, 389, 2]),
        (b"Ethornell - Buriko General Interpreter ver 1.63 ( build : 396.2 )", [1, 63, 396, 2]),
        (b"Ethornell - Buriko General Interpreter ver 1.64 ( build : 398.3 )", [1, 64, 398, 3]),
        (b"Ethornell - Buriko General Interpreter ver 1.66 ( build : 428.6 )", [1, 66, 428, 6]),
    ];
    let mut matches = banners.iter().filter(|(banner, _)| {
        exe.pe.section_headers().iter().any(|s| {
            s.Characteristics & 0x20000000 == 0
                && exe.pe.get_section_bytes(s).is_ok_and(|data| {
                    data.windows(banner.len()).any(|window| window == *banner)
                })
        })
    });
    let engine = matches.next()?.1;
    if matches.next().is_some() {
        return None;
    }
    let version = NativeVersion { engine: Some(engine), compatibility: None };
    let tables = exe.tables(
        &[0, 1, 2, 4, 5, 6, 8, 9, 10, 11, 12, 0x40, 0x48, 0x49,
          0x80, 0x90, 0x91, 0xa0, 0xb0, 0xc0],
        &[3, 7, 0x3d, 0x41, 0x76, 0x81],
    );
    let [table] = tables.as_slice() else { return None };
    // 1.66 adds the main FF dispatcher before the 81 family appears.
    if (engine[1] == 29 && table[0x92] != 0)
        || (engine[1] != 29 && exe.code(table[0x92]).is_none())
        || (engine[1] == 66 && exe.code(table[0xff]).is_none())
        || (engine[1] != 66 && table[0xff] != 0)
        || !exe.code(table[4])?.get(..40)?.windows(5).any(|s| s == [0x0d, 0, 0, 0, 0x10])
    {
        return None;
    }
    let mut variants = version.legacy_handlers();
    variants.merge(exe.instruction_variants(table));
    Some(Capabilities {
        archive_enumeration_success_status: None,
        raster_wait: RasterWaitVariant::Unknown,
        variants,
        version,
        regions: exe.regions(),
        sound: None,
        display_modes: exe.display_modes(),
        modern_tags: false,
        wave_master: false,
        fused_bp: false,
        legacy_dispatch_with_bp76: false,
        legacy_graph_extensions: false,
        legacy_utf8_strings: false,
    })
}

fn inspect_wave_master(exe: &Executable<'_>) -> Option<Capabilities> {
    // Build 265.5 predates the Ethornell VERSIONINFO identity. Its ASCII
    // banner and sparse x86 dispatch table identify the runtime together.
    const BANNER: &[u8] =
        b"Ethornell with WaveMaster - Buriko General Interpreter ver 1.00 ( build : 265.5 )\0";
    const SECOND: &[u8] =
        b"Ethornell with WaveMaster II - Buriko General Interpreter ver 1.08 ( build : 297.25 )\0";
    if exe.width != 4 {
        return None;
    }
    let has_banner = |banner: &[u8]| {
        exe.pe.section_headers().iter().any(|section| {
            section.Characteristics & 0x20000000 == 0
                && exe.pe.get_section_bytes(section).is_ok_and(|data| {
                    data.windows(banner.len()).any(|window| window == banner)
                })
        })
    };
    // The installer has a different banner (297.22). Never use its version
    // to select the game runtime. BP table 44BCE4 moved sine/cosine to 48/49.
    let second = has_banner(SECOND);
    if !second && !has_banner(BANNER) {
        return None;
    }
    let tables = if second {
        exe.tables(
            &[0, 1, 2, 4, 5, 6, 8, 9, 10, 11, 12, 0x40, 0x48, 0x49, 0x70, 0x71, 0x80, 0x90, 0xa0, 0xb0],
            &[7, 0x3d, 0x41, 0x76, 0x81, 0x91, 0x92, 0xc0, 0xff],
        )
    } else {
        exe.tables(
            &[0, 1, 2, 4, 5, 6, 8, 9, 10, 11, 12, 0x40, 0x41, 0x70, 0x71, 0x80, 0x90, 0xa0],
            &[7, 0x3d, 0x76, 0x81, 0x91, 0x92, 0xb0, 0xc0, 0xff],
        )
    };
    let [table] = tables.as_slice() else { return None };
    // BP04 at 416FA0 / 41A800 tags frame-relative addresses with 0x10000000.
    let push_frame = exe.code(table[4])?.get(..40)?;
    if !push_frame.windows(5).any(|bytes| bytes == [0x0d, 0, 0, 0, 0x10]) {
        return None;
    }
    Some(Capabilities {
        archive_enumeration_success_status: None,
        raster_wait: RasterWaitVariant::Unknown,
        variants: InstructionVariants::default(),
        version: NativeVersion {
            engine: Some(if second { [1, 8, 297, 25] } else { [1, 0, 265, 5] }),
            compatibility: None,
        },
        regions: None,
        // The SE validators at 41EE10 and 423F30 accept 16 and 32 channels.
        sound: Some(if second { 32 } else { 16 }),
        display_modes: None,
        modern_tags: false,
        wave_master: true,
        fused_bp: false,
        legacy_dispatch_with_bp76: false,
        legacy_graph_extensions: false,
        legacy_utf8_strings: false,
    })
}

fn inspect_image(bytes: &[u8]) -> Result<InspectOutcome> {
    let Ok(pe) = pelite::PeFile::from_bytes(bytes) else { return Ok(InspectOutcome::Ignored) };
    if pe.section_headers().as_slice().len() > 96
        || pe
            .section_headers()
            .iter()
            .map(|s| u64::from(s.SizeOfRawData))
            .sum::<u64>()
            > bytes.len() as u64 * 2
    {
        return Ok(InspectOutcome::Ignored);
    }
    if let pelite::Wrap::T32(header) = pe.optional_header() {
        let exe = Executable { pe, base: u64::from(header.ImageBase), width: 4 };
        if let Some(caps) = inspect_wave_master(&exe).or_else(|| inspect_pre_169(&exe)) {
            return Ok(InspectOutcome::Detected(caps));
        }
    }
    let Ok(resources) = pe.resources() else { return Ok(InspectOutcome::Ignored) };
    let Ok(version) = resources.version_info() else { return Ok(InspectOutcome::Ignored) };
    if !version
        .translation()
        .iter()
        .any(|&lang| version.value(lang, "InternalName").as_deref() == Some("Ethornell"))
    {
        return Ok(InspectOutcome::Ignored);
    }
    let fixed = version.fixed().map(|fixed| {
        let v = fixed.dwFileVersion;
        [v.Major, v.Minor, v.Patch, v.Build]
    });
    let mut declared = None;
    for &lang in version.translation() {
        if let Some(text) = version.value(lang, "FileVersion") {
            let parsed = NativeVersion::read(fixed, Some(&text))?;
            if declared.is_some_and(|old| old != parsed) {
                return Err(unsupported("conflicting localized version declarations"));
            }
            declared = Some(parsed);
        }
    }
    let declared = declared.unwrap_or(NativeVersion::read(fixed, None)?);
    inspect_layout(pe, declared)
}

fn inspect_layout(pe: pelite::PeFile<'_>, version: NativeVersion) -> Result<InspectOutcome> {
    let (base, width, entrypoint) = match pe.optional_header() {
        pelite::Wrap::T32(h) => (u64::from(h.ImageBase), 4, h.AddressOfEntryPoint),
        pelite::Wrap::T64(h) => (h.ImageBase, 8, h.AddressOfEntryPoint),
    };
    let exe = Executable { pe, base, width };
    let tables = exe.tables(
        &[
            0, 1, 2, 4, 5, 6, 8, 9, 10, 11, 12, 16, 17, 20, 21, 22, 23, 128, 144, 145, 146,
            160, 176, 192, 255,
        ],
        &[7, 0x3d, 0x41, 0x72],
    );
    // Early 1.69 (KiraKira table 484490) predates the 81 dispatcher.
    // Later compatibility-declaring builds still require that dispatcher.
    let tables: Vec<_> = tables
        .into_iter()
        .filter(|table| {
            (version.compatibility.is_none() || exe.code(table[0x81]).is_some())
                && (table[0x76] == 0 || exe.code(table[0x76]).is_some())
        })
        .collect();
    let mut layouts = tables.iter().filter_map(|table| {
        let code = exe.code(table[4])?;
        let code = &code[..code.len().min(40)];
        // Native BP04: OR EAX,08000000/20000000, or BTS EAX,29 on x64.
        let old = code.windows(5).any(|s| s == [0x0d, 0, 0, 0, 8])
            // KiraKira BP04 at 43E670 uses the early 24-bit 0x12 frame
            // tag. Retain this family's existing canonical VM handling;
            // it must not be classified as the later 28-bit pointer ABI.
            || (version.compatibility.is_none()
                && matches!(version.engine, Some([1,69,_,_]))
                && code.windows(5).any(|s| s == [0x0d, 0, 0, 0, 0x12]));
        let modern = code.windows(5).any(|s| s == [0x0d, 0, 0, 0, 0x20])
            || code.windows(4).any(|s| s == [0x0f, 0xba, 0xe8, 29]);
        (old != modern).then_some((modern, table[0x76] != 0))
    });
    let pointer_layout = layouts.next().or_else(|| {
        let [table] = tables.as_slice() else { return None };
        let wrapped_x86 = width == 4
            && pe.section_headers().iter().any(|section| {
                section.Name == *b".bind\0\0\0"
                    && entrypoint.checked_sub(section.VirtualAddress)
                        .is_some_and(|offset| offset < section.SizeOfRawData)
            });
        (wrapped_x86 && version.identifies_wrapped_legacy_dispatch(table))
            .then_some((false, true))
    });
    let Some((modern_tags, mut has_bp76)) = pointer_layout else {
        return Ok(InspectOutcome::MissingDispatchLayout {
            version,
            error: unsupported("unrecognized BP pointer layout"),
            display_modes: exe.display_modes(),
        });
    };
    for (modern, has_handler) in layouts {
        if modern != modern_tags {
            return Err(unsupported("conflicting BP pointer layouts"));
        }
        has_bp76 |= has_handler;
    }
    let sound_tables = exe.tables(
        &[
            0, 8, 9, 16, 17, 18, 20, 21, 22, 23, 24, 25, 28, 32, 33, 34, 35, 36, 37, 38, 39, 40,
            44, 47, 128, 129, 132, 133, 134, 192,
        ],
        &[1, 2, 3, 4, 5, 6, 7, 10, 11, 12, 13, 14, 15, 19],
    );
    let mut sound = sound_tables
        .iter()
        .filter_map(|table| exe.sound_bound(table[9]));
    let bound = sound.next();
    if sound.any(|other| Some(other) != bound) {
        return Err(unsupported("conflicting sound channel bounds"));
    }
    let complete = tables.iter().any(|t| [0xd4,0xd5,0xd6,0xd7,0xd8,0xda,0xdb,0xdc,0xdd,0xde,0xdf,0xf4,0xf5,0xfa,0xfb].iter().all(|&i| exe.code(t[i]).is_some()));
    let compact = tables.iter().any(|t| [0xe2,0xe8,0xe9,0xea,0xf0,0xf1,0xf2,0xf4,0xf5,0xf7,0xf8,0xf9,0xfa,0xfb].iter().all(|&i| exe.code(t[i]).is_some()));
    let fused_bp = version.fused(width, complete, compact)?;
    if fused_bp && !modern_tags {
        return Err(unsupported("fused dispatch conflicts with BP pointer layout"));
    }
    let mut variants = match tables.as_slice() {
        [table] if width == 4 => {
            let mut flags = exe.instruction_variants(table);
            flags.merge(version.legacy_handlers());
            flags
        }
        _ => InstructionVariants::default(),
    };
    let raster_wait = match tables.as_slice() {
        [table] => exe.raster_wait_variant(table[0x80]).unwrap_or_default(),
        _ => RasterWaitVariant::Unknown,
    };
    let archive_enumeration_success_status = if let [table] = tables.as_slice() {
        if modern_tags && !fused_bp {
            variants.caret_with_status = exe.caret_with_status(table[0x90]).unwrap_or(false);
        }
        exe.archive_enumeration_status(table[0x81])
    } else {
        None
    };
    Ok(InspectOutcome::Detected(Capabilities {
        archive_enumeration_success_status,
        raster_wait,
        variants,
        version,
        regions: exe.regions(),
        sound: bound,
        display_modes: exe.display_modes(),
        modern_tags,
        wave_master: false,
        fused_bp,
        legacy_dispatch_with_bp76: !modern_tags && has_bp76,
        legacy_graph_extensions: exe.legacy_graph_extensions(),
        legacy_utf8_strings: exe.legacy_utf8_strings(),
    }))
}

// The 32-bit launcher in Triple Pairing 1.687 embeds the complete x64
// Ethornell PE at file offset 0x48000. Inspect it as data, never load it.
// Require the same version-resource identity and verified dispatch shapes
// as a standalone engine; an arbitrary MZ sequence is not a native profile.
fn inspect_outcome(bytes: &[u8]) -> Result<InspectOutcome> {
    // A launcher may carry Ethornell's version resource but no VM. Give its
    // bounded embedded runtime a chance before reporting the outer error.
    let (mut detected, outer_missing, outer_error) = match inspect_image(bytes) {
        Ok(InspectOutcome::Ignored) => (None, None, None),
        Ok(InspectOutcome::Detected(caps)) => (Some(caps), None, None),
        Ok(missing @ InspectOutcome::MissingDispatchLayout { .. }) => (None, Some(missing), None),
        Err(error) => (None, None, Some(error)),
    };
    let mut candidates = 0;
    for (offset, magic) in bytes.windows(2).enumerate().skip(1) {
        if magic != b"MZ" || offset % 16 != 0 { continue; }
        let nested = &bytes[offset..];
        let Some(pe_offset) = nested.get(0x3c..0x40).and_then(|s| <[u8;4]>::try_from(s).ok()).map(u32::from_le_bytes) else { continue };
        if nested.get(pe_offset as usize..).and_then(|s| s.get(..4)) != Some(b"PE\0\0") { continue; }
        candidates += 1;
        if candidates > 8 { return Err(unsupported("too many embedded PE candidates")); }
        let caps = match inspect_image(nested)? {
            InspectOutcome::Ignored => continue,
            InspectOutcome::Detected(caps) => caps,
            InspectOutcome::MissingDispatchLayout { error, .. } => return Err(error),
        };
        if detected.is_some_and(|old| old != caps) { return Err(unsupported("conflicting embedded runtime profiles")); }
        detected = Some(caps);
    }
    if let Some(caps) = detected {
        return Ok(InspectOutcome::Detected(caps));
    }
    if let Some(error) = outer_error {
        return Err(error);
    }
    if let Some(missing) = outer_missing {
        return Ok(missing);
    }
    Ok(InspectOutcome::Ignored)
}

#[cfg(test)]
fn inspect(bytes: &[u8]) -> Result<Option<Capabilities>> {
    match inspect_outcome(bytes)? {
        InspectOutcome::Ignored => Ok(None),
        InspectOutcome::Detected(caps) => Ok(Some(caps)),
        InspectOutcome::MissingDispatchLayout { error, .. } => Err(error),
    }
}

enum ExecutableCapabilities {
    Confirmed(Capabilities),
    Unavailable {
        version: NativeVersion,
        error: Option<EthornellError>,
        display_modes: Option<[(i32, i32); 16]>,
    },
}

fn resolve_capabilities<I, F>(names: I, mut inspect_name: F) -> Result<ExecutableCapabilities>
where
    I: IntoIterator<Item = String>,
    F: FnMut(&str) -> Result<InspectOutcome>,
{
    let mut detected = None;
    let mut deferred_missing = Vec::new();
    for name in names {
        match inspect_name(&name)? {
            InspectOutcome::Ignored => continue,
            InspectOutcome::Detected(caps) => {
                if detected.is_some_and(|previous| previous != caps) {
                    return Err(unsupported("conflicting native executable configurations"));
                }
                detected = Some(caps);
            }
            InspectOutcome::MissingDispatchLayout { version, error, display_modes } => {
                deferred_missing.push((name, version, error, display_modes));
            }
        }
    }
    if let Some(mut caps) = detected {
        for (name, version, error, _) in deferred_missing {
            if !versions_compatible(caps.version, version) {
                return Err(unsupported("conflicting native executable configurations"));
            }
            caps.version.engine = caps.version.engine.or(version.engine);
            tracing::warn!(
                executable = %name,
                ?version,
                %error,
                "could not confirm Ethornell BP layout; using sibling runtime executable"
            );
        }
        return Ok(ExecutableCapabilities::Confirmed(caps));
    }
    let mut identity = NativeVersion::default();
    let mut error = None;
    let mut display_modes = None;
    for (_, version, missing, sizes) in deferred_missing {
        if !versions_compatible(identity, version) {
            return Err(unsupported("conflicting native executable configurations"));
        }
        identity.engine = identity.engine.or(version.engine);
        identity.compatibility = identity.compatibility.or(version.compatibility);
        if let Some(sizes) = sizes {
            if display_modes.is_some_and(|old| old != sizes) {
                return Err(unsupported("conflicting native display mode tables"));
            }
            display_modes = Some(sizes);
        }
        error.get_or_insert(missing);
    }
    Ok(ExecutableCapabilities::Unavailable { version: identity, error, display_modes })
}

pub(super) enum ProfileInspection {
    Confirmed,
    LegacyDispatch(LegacyDispatch),
    Unavailable(Option<EthornellError>),
}

pub(super) struct LegacyDispatch {
    pub(super) variants: InstructionVariants,
    pub(super) compatibility: Option<[u16; 2]>,
    regions: Option<(u32, u32)>,
    sound: Option<usize>,
}

impl LegacyDispatch {
    pub(super) fn apply(&self, profile: &mut NativeRuntimeProfile) {
        profile.modern_pointer_tags = false;
        profile.abi.variants.merge(self.variants);
        if let Some((code, data)) = self.regions {
            profile.main_code_bytes = code;
            profile.main_data_bytes = data;
        }
        if let Some(channels) = self.sound {
            profile.se_channels = channels;
        }
    }
}

pub(super) fn is_runtime_executable(root: &std::path::Path, name: &str) -> bool {
    let policy = file_policy::active();
    read_executable(root, policy.as_ref(), name, EXECUTABLE_INSPECTION_BUDGET).is_some_and(|bytes| {
        matches!(
            inspect_outcome(&bytes),
            Ok(InspectOutcome::Detected(_) | InspectOutcome::MissingDispatchLayout { .. })
        )
    })
}

fn read_executable(
    root: &std::path::Path,
    policy: Option<&file_policy::SessionPolicy>,
    name: &str,
    remaining: u64,
) -> Option<Vec<u8>> {
    if let Some(policy) = policy {
        return policy.read_resource(&format!("bgi-resource/{name}"), remaining).ok();
    }
    use std::io::Read;
    let file = std::fs::File::open(root.join(name)).ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() || metadata.len() > remaining {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(remaining + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= remaining).then_some(bytes)
}

fn executable_names(root: &Path, policy: Option<&file_policy::SessionPolicy>) -> Vec<String> {
    let mut names = if let Some(policy) = policy {
        policy
            .enumerate("bgi-resource/*.exe", false, 16, false)
            .unwrap_or_default()
    } else {
        std::fs::read_dir(root)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|name| name.to_ascii_lowercase().ends_with(".exe"))
            .take(16)
            .collect()
    };
    names.retain(|name| {
        let name = name.to_ascii_lowercase();
        !(name.contains("uninst")
            || name.contains("setup")
            || name == "bhvc.exe"
            || name == "bgiforinstalling.exe")
    });
    names.sort();
    names
}

fn imported_archive_language(bytes: &[u8]) -> Option<crate::archive::ArchiveLanguage> {
    use pelite::pe32::{Pe, imports::Import};

    let pelite::Wrap::T32(exe) = pelite::PeFile::from_bytes(bytes).ok()? else {
        return None;
    };
    let mut languages = exe
        .imports()
        .ok()?
        .into_iter()
        .filter(|library| {
            library
                .dll_name()
                .is_ok_and(|name| name.as_ref().eq_ignore_ascii_case(b"util.dll"))
        })
        .filter_map(|library| library.int().ok())
        .flatten()
        .filter_map(|import| {
            let Import::ByName { name, .. } = import.ok()? else {
                return None;
            };
            let symbol = std::str::from_utf8(name.as_ref()).ok()?;
            let tag = symbol.strip_prefix("InitUtility_")?.strip_suffix('_')?;
            crate::archive::ArchiveLanguage::from_tag(tag)
        });
    let first = languages.next()?;
    languages.all(|language| language == first).then_some(first)
}

pub(super) fn select_native_bootstrap(
    manager: &ResourceManager,
) -> Result<(ResourceManager, Option<TextEncoding>)> {
    use crate::archive::ArchiveLanguage;

    let fallback = manager.for_native_bootstrap(manager.archive_language())?;
    if manager.archive_language().is_some() || fallback.archive_language().is_none() {
        return Ok((fallback, None));
    }
    // The publisher's regional launchers import a locale-specific entry from
    // util.dll. All editions can ship the same tagged archives.
    let root = &manager.archives().root;
    let policy = file_policy::active();
    let mut remaining = EXECUTABLE_INSPECTION_BUDGET;
    let mut languages = executable_names(root, policy.as_ref())
        .into_iter()
        .filter_map(|name| {
            let bytes = read_executable(root, policy.as_ref(), &name, remaining)?;
            remaining = remaining.saturating_sub(bytes.len() as u64);
            imported_archive_language(&bytes)
        });
    let Some(language) = languages.next() else {
        return Ok((fallback, None));
    };
    if languages.any(|other| other != language) {
        return Ok((fallback, None));
    }
    match manager.for_native_bootstrap(Some(language)) {
        Ok(selected) => {
            // The CN and TC publisher builds use CP936 and CP950 respectively
            // for localized scenario strings. BP control strings retain CP932.
            let scenario_encoding = match language {
                ArchiveLanguage::SimplifiedChinese => Some(TextEncoding::Gbk),
                ArchiveLanguage::TraditionalChinese => Some(TextEncoding::Big5),
                _ => None,
            };
            tracing::info!(?language, ?scenario_encoding, "selected the archive language declared by the executable");
            Ok((selected, scenario_encoding))
        }
        Err(error) => {
            tracing::warn!(?language, %error, "executable archive language is unavailable");
            Ok((fallback, None))
        }
    }
}

pub(super) fn apply(
    manager: &ResourceManager,
    profile: &mut NativeRuntimeProfile,
) -> Result<ProfileInspection> {
    let policy = file_policy::active();
    let names = executable_names(&manager.archives().root, policy.as_ref());
    let mut remaining = EXECUTABLE_INSPECTION_BUDGET;
    let detected = resolve_capabilities(names, |name| {
        let Some(bytes) = read_executable(&manager.archives().root, policy.as_ref(), name, remaining)
        else {
            return Ok(InspectOutcome::Ignored);
        };
        remaining = remaining.saturating_sub(bytes.len() as u64);
        inspect_outcome(&bytes)
    })?;
    let version = match &detected {
        ExecutableCapabilities::Confirmed(caps) => caps.version,
        ExecutableCapabilities::Unavailable { version, .. } => *version,
    };
    if let Some(layout) = version.getchar_layout() {
        profile.known_getchar_layout = Some(layout);
    }
    if version.engine.is_some() {
        // An unknown version supplies no evidence against a verified resource pair.
        if let Some(status) = version.archive_enumeration_success_status() {
            profile.archive_enumeration_success_status = Some(status);
        }
        profile.extended_icon_item_draw_disable = version.extended_icon_item_draw_disable();
    }
    let caps = match detected {
        ExecutableCapabilities::Confirmed(caps) => caps,
        ExecutableCapabilities::Unavailable { error, display_modes, .. } => {
            profile.display_modes = display_modes;
            return Ok(ProfileInspection::Unavailable(error));
        }
    };
    if caps.version.compatibility.is_none() {
        tracing::info!(
            engine = ?caps.version.engine,
            "BGI Compatibility not declared; using executable dispatch-layout evidence"
        );
    }
    profile.display_modes = caps.display_modes;
    profile.raster_wait = caps.raster_wait;
    if let Some(status) = caps.archive_enumeration_success_status {
        profile.archive_enumeration_success_status = Some(status);
    }
    tracing::info!(?caps, "read native runtime configuration");
    if caps.legacy_dispatch_with_bp76 {
        // The extended dispatch retains the old pointer layout. Its opcode
        // table alone does not establish the native call contracts.
        return Ok(ProfileInspection::LegacyDispatch(LegacyDispatch {
            variants: caps.variants,
            // Neither extension belongs to the classic table family.
            compatibility: caps.version.compatibility.filter(|_| {
                !caps.legacy_graph_extensions && !caps.legacy_utf8_strings
            }),
            regions: caps.regions,
            sound: caps.sound,
        }));
    }
    if let Some((code, data)) = caps.regions {
        profile.main_code_bytes = code;
        profile.main_data_bytes = data;
    }
    if let Some(channels) = caps.sound {
        profile.se_channels = channels;
    }
    profile.modern_pointer_tags = caps.modern_tags;
    profile.modern_gradient_blur |= caps.modern_tags;
    profile.abi = caps.resolve_abi(profile.abi);
    profile.abi.variants.merge(caps.variants);
    Ok(ProfileInspection::Confirmed)
}

impl Capabilities {
    fn resolve_abi(self, mut abi: NativeAbi) -> NativeAbi {
        use crate::NativeAbiProfile::*;

        // These checks identify complete, audited dispatch generations.
        if matches!(self.version.engine, Some([1, 58, 389, 2] | [1, 63, 396, 2] | [1, 64, 398, 3]))
            && self.version.compatibility.is_none()
            && !self.modern_tags && !self.fused_bp
        {
            return Legacy163.into();
        }
        if self.wave_master {
            return if self.version.engine == Some([1, 8, 297, 25]) {
                WaveMaster2.into()
            } else {
                WaveMaster.into()
            };
        }
        if self.modern_tags {
            return if self.fused_bp { ModernFused } else { Modern }.into();
        }

        // With no resource match, retain the established legacy defaults.
        // The extended table also occurs alongside the CP932/UTF-8 selector.
        if abi == NativeAbi::default() {
            if self.legacy_graph_extensions {
                abi = Anipani.into();
            } else if self.legacy_utf8_strings {
                abi = Amachoco.into();
            }
        }
        // A verified Graph91 extension can refine an older resource preset
        // without changing BP 7F, string defaults or the A0 sound handlers.
        if self.legacy_graph_extensions && matches!(abi.graph91, Tayutama | Amachoco) {
            abi.graph91 = Anipani;
        }
        if self.legacy_utf8_strings && abi.system == Tayutama {
            abi.system = Amachoco;
        }
        abi
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_builds_select_only_their_observed_handler_changes() {
        let flags = |s| NativeVersion::read(None, Some(s)).unwrap().legacy_handlers();
        let old = flags("ver 1.69 ( build : 444.2 )");
        let retail = flags("ver 1.69 ( build : 451.3 )");
        let hd = flags("ver 1.69 ( build : 472.2 )");
        assert!(old.status_only_global_load && !retail.status_only_global_load);
        assert!(retail.raw_range_read && !hd.raw_range_read);
        assert!(retail.unconditional_window_move && retail.synchronous_movie);
        assert!(!hd.unconditional_window_move && hd.secondary_offset_92);
        assert!(flags("1.492.1").program_path && !flags("1.494").program_path);
        assert!(flags("1.492.1").muldiv_store);
        for version in ["1.492", "1.494", "1.662.1"] {
            assert!(!flags(version).muldiv_store);
        }
        assert!(flags("1.547").close_handle_only && flags("1.553.3").close_handle_only);
        assert!(flags("1.573.2").font_exists && !flags("1.573.2").close_handle_only);
        assert!(!flags("1.588.3").font_exists && flags("1.588.3").append_string);
        assert!(!flags("1.599").append_string);
        assert_eq!(flags("1.69"), InstructionVariants::default());
        assert_eq!(flags("1.69.451.4"), InstructionVariants::default());
        assert!(NativeVersion::read(Some([1,69,444,2]), Some("ver 1.69 ( build : 451.3 )")).is_err());
    }

    #[test]
    fn selector_evidence_requires_consistent_tables_and_complete_handlers() {
        let mut code = [0u8; 78];
        code[29..36].copy_from_slice(&[0x8b, 0x04, 0xb5, 0x80, 0x32, 0x41, 0]);
        code[71..78].copy_from_slice(&[0xff, 0x14, 0xb5, 0x80, 0x32, 0x41, 0]);
        assert_eq!(x86_dispatch_address(&code), Some(0x413280));
        code[74] ^= 4;
        assert_eq!(x86_dispatch_address(&code), None);
        assert_eq!(x86_dispatch_address(&code[..40]), None);
        code[30..36].copy_from_slice(&[0x0f, 0xb6, 0xc8, 0x8b, 0x04, 0x8d]);
        code[36..40].copy_from_slice(&0x4fcf68_u32.to_le_bytes());
        code[40..47].copy_from_slice(&[0x85, 0xc0, 0x74, 0x15, 0x56, 0xff, 0xd0]);
        assert_eq!(x86_dispatch_address(&code), Some(0x4fcf68));
        code[46] = 0xd1;
        assert_eq!(x86_dispatch_address(&code), None);
        let ee = [
            0xe8, 1, 2, 3, 4, 0x8b, 0x4c, 0x24, 4, 0x50, 0xe8, 5, 6, 7, 8, 0x33, 0xc0, 0xc3,
        ];
        let inspect = |bytes: &[u8]| x86_variants(&[], &[], bytes, &[], &[]);
        assert_eq!(inspect(&ee), InstructionVariants {
            system_ee_result: true,
            ..Default::default()
        });
        assert_eq!(inspect(&ee[..17]), InstructionVariants::default());
    }

    #[test]
    fn legacy_table_evidence_refines_only_the_matching_resource_contract() {
        use crate::NativeAbiProfile::*;
        let caps = Capabilities {
            archive_enumeration_success_status: None,
            raster_wait: RasterWaitVariant::Unknown,
            variants: InstructionVariants::default(),
            version: NativeVersion::default(),
            regions: None,
            sound: None,
            display_modes: None,
            modern_tags: false,
            wave_master: false,
            fused_bp: false,
            legacy_dispatch_with_bp76: false,
            legacy_graph_extensions: true,
            legacy_utf8_strings: true,
        };
        let resource = NativeAbi::from(Amachoco);
        let resolved = caps.resolve_abi(resource);
        assert_eq!(resolved, NativeAbi { graph91: Anipani, ..resource });
        assert_eq!(resolved.arg_count(0x91, 0x0a), Some(2));
        assert_eq!(caps.resolve_abi(HoukagoFd.into()), HoukagoFd.into());

        let mixed = NativeAbi { sound: WaveMaster, ..NativeAbi::default() };
        assert_eq!(caps.resolve_abi(mixed), NativeAbi {
            graph91: Anipani,
            system: Amachoco,
            ..mixed
        });
    }

    #[test]
    fn rejects_non_pe_and_truncated_executables() {
        assert!(inspect(b"MZ").unwrap().is_none());
        assert!(inspect(&[0; 1024]).unwrap().is_none());
    }

    #[test]
    fn wrapped_legacy_dispatch_needs_version_and_table_evidence() {
        let version = NativeVersion::read(
            None,
            Some("Version : 1.663.3 - Compatibility : 1.72"),
        ).unwrap();
        let mut table = [0; 256];
        table[0x76] = 1;
        assert!(!version.identifies_wrapped_legacy_dispatch(&table));
        table[0x77] = 1;
        assert!(version.identifies_wrapped_legacy_dispatch(&table));
        assert!(!NativeVersion::default().identifies_wrapped_legacy_dispatch(&table));
        table[0xe2] = 1;
        assert!(!version.identifies_wrapped_legacy_dispatch(&table));
    }

    #[test]
    fn packed_or_launcher_companion_defers_to_unpacked_runtime_only_when_present() {
        let v169 = NativeVersion {
            engine: Some([1, 69, 0, 0]),
            compatibility: None,
        };
        let v1687 = NativeVersion {
            engine: Some([1, 687, 0, 0]),
            compatibility: Some([1, 72]),
        };
        let caps_169 = Capabilities {
            archive_enumeration_success_status: None,
            raster_wait: RasterWaitVariant::Unknown,
            variants: InstructionVariants::default(),
            version: v169,
            regions: None,
            sound: None,
            display_modes: None,
            modern_tags: false,
            wave_master: false,
            fused_bp: false,
            legacy_dispatch_with_bp76: false,
            legacy_graph_extensions: false,
            legacy_utf8_strings: false,
        };
        let caps_modern = Capabilities {
            version: v1687,
            modern_tags: true,
            fused_bp: true,
            ..caps_169
        };

        // Unpacked runtime before packed companion with matching version
        let resolved = resolve_capabilities(
            ["BGI.exe".to_string(), "KIRA.exe".to_string()],
            |name| match name {
                "BGI.exe" => Ok(InspectOutcome::Detected(caps_169)),
                "KIRA.exe" => Ok(InspectOutcome::MissingDispatchLayout {
                    version: v169,
                    error: unsupported("unrecognized BP pointer layout"),
                    display_modes: None,
                }),
                _ => Ok(InspectOutcome::Ignored),
            },
        )
        .unwrap();
        assert!(matches!(resolved, ExecutableCapabilities::Confirmed(caps) if caps == caps_169));

        // Packed companion (or versionless launcher) before unpacked runtime
        let resolved = resolve_capabilities(
            [
                "A_Packed.exe".to_string(),
                "Launcher.exe".to_string(),
                "BGI.exe".to_string(),
            ],
            |name| match name {
                "A_Packed.exe" => Ok(InspectOutcome::MissingDispatchLayout {
                    version: v169,
                    error: unsupported("unrecognized BP pointer layout"),
                    display_modes: None,
                }),
                "Launcher.exe" => Ok(InspectOutcome::MissingDispatchLayout {
                    version: NativeVersion::default(),
                    error: unsupported("unrecognized BP pointer layout"),
                    display_modes: None,
                }),
                "BGI.exe" => Ok(InspectOutcome::Detected(caps_169)),
                _ => Ok(InspectOutcome::Ignored),
            },
        )
        .unwrap();
        assert!(matches!(resolved, ExecutableCapabilities::Confirmed(caps) if caps == caps_169));

        // Independently identified display modes remain available to BP fallback.
        let display_modes = [(960, 540); 16];
        assert!(matches!(
            resolve_capabilities(["KIRA.exe".to_string()], |_| {
                Ok(InspectOutcome::MissingDispatchLayout {
                    version: v169,
                    error: unsupported("unrecognized BP pointer layout"),
                    display_modes: Some(display_modes),
                })
            })
            .unwrap(),
            ExecutableCapabilities::Unavailable { version, error: Some(error), display_modes: Some(sizes) }
                if version == v169 && sizes == display_modes && error.to_string().contains("unrecognized BP pointer layout")
        ));

        // A companion without a dispatch table that declares a conflicting version must error
        assert!(
            resolve_capabilities(
                ["BGI.exe".to_string(), "Other.exe".to_string()],
                |name| match name {
                    "BGI.exe" => Ok(InspectOutcome::Detected(caps_169)),
                    _ => Ok(InspectOutcome::MissingDispatchLayout {
                        version: v1687,
                        error: unsupported("unrecognized BP pointer layout"),
                        display_modes: None,
                    }),
                },
            )
            .is_err()
        );

        // Hard errors (e.g. malformed declaration) must not be masked by a sibling runtime
        assert!(
            resolve_capabilities(
                ["BGI.exe".to_string(), "Bad.exe".to_string()],
                |name| match name {
                    "BGI.exe" => Ok(InspectOutcome::Detected(caps_169)),
                    _ => Err(unsupported("unrecognized Compatibility 1.73")),
                },
            )
            .is_err()
        );

        // Two distinct unpacked runtimes must still conflict
        assert!(
            resolve_capabilities(
                ["BGI.exe".to_string(), "Modern.exe".to_string()],
                |name| match name {
                    "BGI.exe" => Ok(InspectOutcome::Detected(caps_169)),
                    _ => Ok(InspectOutcome::Detected(caps_modern)),
                },
            )
            .is_err()
        );
    }

    #[test]
    fn getchar_layout_changes_at_engine_1_654_under_the_same_compatibility() {
        for (engine, layout) in [
            ("1.653.3", GetcharLayout::Legacy),
            ("1.654", GetcharLayout::WithByteCount),
            ("1.654.3", GetcharLayout::WithByteCount),
            ("1.656.2", GetcharLayout::WithByteCount),
        ] {
            let declaration = format!("Version : {engine} - Compatibility : 1.72");
            let version = NativeVersion::read(None, Some(&declaration)).unwrap();
            assert_eq!(version.getchar_layout(), Some(layout), "{engine}");
        }
        let compatibility_only = NativeVersion { engine: None, compatibility: Some([1, 72]) };
        assert_eq!(compatibility_only.getchar_layout(), None);
    }

    #[test]
    fn archive_enumeration_status_distinguishes_audited_engine_builds() {
        for (engine, status) in [
            ([1, 610, 1, 0], None),
            ([1, 622, 0, 0], None),
            ([1, 663, 3, 0], Some(1)),
            ([1, 680, 0, 0], Some(0)),
            ([1, 680, 1, 0], None),
        ] {
            let version = NativeVersion {
                engine: Some(engine),
                compatibility: Some([1, 72]),
            };
            assert_eq!(version.archive_enumeration_success_status(), status);
        }
        assert_eq!(
            NativeVersion::default().archive_enumeration_success_status(),
            None
        );
    }

    #[test]
    fn extended_icon_draw_disable_is_scoped_to_audited_engine_build() {
        for (engine, expected) in [
            ([1, 622, 0, 0], None),
            ([1, 680, 0, 0], Some(true)),
            ([1, 680, 1, 0], None),
            ([1, 685, 3, 0], None),
            ([1, 687, 0, 0], None),
        ] {
            let version = NativeVersion {
                engine: Some(engine),
                compatibility: Some([1, 72]),
            };
            assert_eq!(version.extended_icon_item_draw_disable(), expected);
        }
        assert_eq!(
            NativeVersion::default().extended_icon_item_draw_disable(),
            None
        );
    }

    #[test]
    fn compatibility_baseline_does_not_collapse_distinct_builds() {
        let himanatsu = NativeVersion::read(Some([1,571,1,0]), Some("Version : 1.571.1\r\nCompatibility : 1.71")).unwrap();
        assert_eq!(himanatsu.compatibility, Some([1,71]));
        assert!(!himanatsu.fused(4, false, false).unwrap());
        let pure = NativeVersion::read(Some([1,610,1,0]), Some("Version : 1.610.1\r\nCompatibility : 1.72")).unwrap();
        assert_eq!(pure.compatibility, Some([1,72]));
        let older = NativeVersion::read(Some([1,653,3,0]), Some("Version : 1.653.3 - Compatibility : 1.72")).unwrap();
        let b1685 = NativeVersion::read(Some([1,685,3,0]), Some("Version : 1.685.3 - Compatibility : 1.72")).unwrap();
        let nsm = NativeVersion::read(Some([1,686,4,0]), Some("Version : 1.686.4 - Compatibility : 1.72")).unwrap();
        let triple = NativeVersion::read(Some([1,687,0,0]), Some("Version : 1.687 - Compatibility : 1.72")).unwrap();
        assert_eq!(older.compatibility, nsm.compatibility);
        assert_eq!(b1685.compatibility, nsm.compatibility);
        assert!(!older.fused(4, false, false).unwrap());
        assert!(b1685.fused(8, false, true).unwrap());
        assert!(b1685.fused(4, false, true).is_err());
        assert!(b1685.fused(8, false, false).is_err());
        assert!(nsm.fused(8, false, true).unwrap());
        assert!(triple.fused(8, true, true).unwrap());
        assert!(nsm.fused(4, false, true).is_err());
        assert!(nsm.fused(8, false, false).is_err());
        assert!(NativeVersion::read(Some([1,687,0,0]), Some("Version : 1.686.4 - Compatibility : 1.72")).is_err());
        assert!(NativeVersion::read(None, Some("Version : 1.687 - Compatibility : 1.73")).is_err());
        assert!(NativeVersion::read(None, Some("Version : 1.687 - Compatibility : 1.72.0")).is_err());
        assert_eq!(NativeVersion::read(Some([1,69,444,2]), Some("ver 1.69 ( build : 444.2 )")).unwrap().engine, Some([1,69,444,2]));
        let missing_compat = NativeVersion::read(Some([1,686,4,0]), Some("Version : 1.686.4")).unwrap();
        assert_eq!(missing_compat.compatibility, None);
        assert!(missing_compat.fused(8, false, true).unwrap());
        let missing_metadata = NativeVersion::read(None, None).unwrap();
        assert_eq!(missing_metadata, NativeVersion::default());
        assert!(!NativeVersion::default().fused(4, false, false).unwrap());
    }

    #[test]
    #[ignore = "requires ETHORNELL_NATIVE_TEST_SOURCE; reads owner executable as data only"]
    fn inspects_authorized_native_version() {
        let bytes = std::fs::read(std::env::var_os("ETHORNELL_NATIVE_TEST_SOURCE").unwrap()).unwrap();
        let caps = inspect(&bytes).unwrap().expect("native runtime configuration");
        eprintln!("{caps:?}");
        match caps.version.engine {
            Some([1, 494 | 550, 0, 0] | [1, 553, 3, 0] | [1, 573, 2, 0]) => {
                assert_eq!(caps.raster_wait, RasterWaitVariant::FlagOnly);
            }
            Some([1, 656, 2 | 3, 0] | [1, 680 | 687, 0, 0] | [1, 689, 1, 0]) => {
                assert_eq!(caps.raster_wait, RasterWaitVariant::Reconfigure);
            }
            _ => {}
        }
        match caps.version.engine {
            Some([1,685,3,0] | [1,686,4,0] | [1,687,0,0]) => assert!(caps.fused_bp),
            Some([1, 63, 396, 2] | [1, 64, 398, 3]) => {
                let abi = caps.resolve_abi(NativeAbi::default());
                assert_eq!(abi.system, crate::NativeAbiProfile::Legacy163);
                assert_eq!(abi.arg_count(0x80, 0xec), Some(0));
                assert_eq!(abi.arg_count(0x90, 0x87), Some(7));
                assert_eq!(abi.arg_count(0x90, 0x59), Some(10));
                assert_eq!(abi.arg_count(0x91, 0x8c), Some(2));
                assert_eq!(abi.lookup(0x80, 0x80).unwrap().stack_outputs, 1);
            }
            Some([1, 494, 0, 0] | [1, 573, 2, 0]) => {
                assert!(caps.variants.append_string);
                assert!(caps.variants.bp_7f_no_operands);
                assert_eq!(caps.variants.font_exists, caps.version.engine == Some([1, 573, 2, 0]));
            }
            Some([1, 667, 0 | 3, 0]) => {
                assert!(caps.variants.bp_7f_sort && !caps.variants.bp_7f_buffers && !caps.fused_bp);
            }
            Some([1, 29, 337, 2]) => {
                assert_eq!(caps.version.compatibility, None);
                assert!(!caps.modern_tags && !caps.fused_bp);
                assert!(caps.variants.control_enables_draw);
                let abi = NativeAbi { variants: caps.variants, ..caps.resolve_abi(NativeAbi::default()) };
                for (group, selector, args, outputs) in [
                    (0x80, 0x1b, 1, 1), (0x80, 0x1c, 6, 0),
                    (0x90, 0x1c, 5, 0), (0x90, 0x56, 9, 0), (0x91, 0x98, 4, 0),
                    (0xc0, 0x10, 4, 0), (0xc0, 0x14, 2, 0), (0xc0, 0x15, 11, 0),
                    (0x80, 0x62, 1, 0), (0x80, 0x80, 0, 1), (0x80, 0xfc, 0, 1),
                    (0x90, 0x1a, 10, 1), (0x90, 0x1e, 1, 1),
                    (0x90, 0x43, 8, 0), (0x90, 0x48, 2, 0), (0x90, 0x55, 7, 0),
                    (0x90, 0x87, 7, 0), (0x90, 0x8a, 2, 0), (0x90, 0x8b, 3, 0),
                    (0x90, 0x8c, 1, 0), (0x90, 0x8d, 6, 0), (0x80, 0xff, 1, 0),
                    (0xa0, 0x12, 2, 0), (0xa0, 0x14, 3, 0),
                ] {
                    let call = abi.lookup(group, selector).unwrap();
                    assert_eq!((call.argc, call.stack_outputs), (args, outputs), "{group:02x}:{selector:02x}");
                }
            }
            Some([1, 66, 428, 6]) => assert!(caps.variants.bp_7f_no_operands),
            Some([1,653,3,0] | [1,69,0,0]) => assert!(!caps.fused_bp),
            Some([1,663,3,0]) => assert!(caps.legacy_dispatch_with_bp76 && !caps.fused_bp),
            _ => (),
        }
    }

    #[test]
    #[ignore = "requires ETHORNELL_NATIVE_TEST_SOURCE pointing to an authorized ESchoolLife executable"]
    fn legacy_utf8_profile_does_not_require_original_bootstrap_bytes() {
        let bytes = std::fs::read(std::env::var_os("ETHORNELL_NATIVE_TEST_SOURCE").unwrap()).unwrap();
        let caps = inspect(&bytes).unwrap().expect("native runtime configuration");
        assert!(caps.legacy_utf8_strings);
        assert!(!caps.modern_tags);
    }
}
