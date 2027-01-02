//! BGI 1.653 / 1.687 system-table extensions. Native buffers remain guest
//! memory; strings are converted without exposing host pointers.
use crate::*;
use encoding_rs::{BIG5, Encoding, GBK, SHIFT_JIS, UTF_8};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct GuestStringBytes {
    pub bytes: Vec<u8>,
    pub encoding: Option<&'static Encoding>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum CharacterEncoding {
    Ascii,
    Utf8,
    Legacy(&'static Encoding),
}

impl GuestStringBytes {
    /// BGI enumerates CP932 names. A localized family can contain letters
    /// outside CP932, or encode to bytes that decode to a different name.
    pub(super) fn font_name(name: &str) -> Self {
        let (encoded, _, errors) = SHIFT_JIS.encode(name);
        if errors || SHIFT_JIS.decode_without_bom_handling(&encoded).0 != name {
            Self {
                bytes: name.as_bytes().to_vec(),
                encoding: Some(UTF_8),
            }
        } else {
            Self {
                bytes: encoded.into_owned(),
                encoding: Some(SHIFT_JIS),
            }
        }
    }

    pub(super) fn character_encoding(
        &self,
        limit: Option<usize>,
        system: &'static Encoding,
    ) -> CharacterEncoding {
        let preferred = match self.encoding {
            Some(encoding) => encoding,
            None => match limit.map_or(0, |limit| encoding_kind(&self.bytes, limit)) {
                1 => UTF_8,
                i32::MIN => return CharacterEncoding::Ascii,
                _ => system,
            },
        };
        // Native character operations also understand CESU-8 and historical
        // five- and six-byte sequences. Keep these on the native reader.
        if preferred == UTF_8 && encoding_kind(&self.bytes, usize::MAX) != 0 {
            return CharacterEncoding::Utf8;
        }
        let encoding = if self.bytes.is_ascii() {
            preferred
        } else {
            crate::text_codec::decode_game_text(&self.bytes, preferred).1
        };
        if encoding == UTF_8 {
            CharacterEncoding::Utf8
        } else {
            CharacterEncoding::Legacy(encoding)
        }
    }

    pub(super) fn decode(&self, limit: usize, system: &'static Encoding) -> String {
        self.character_encoding(Some(limit), system)
            .encoding()
            .decode_without_bom_handling(&self.bytes)
            .0
            .into_owned()
    }

    pub(super) fn matching_bytes(
        &self,
        target: CharacterEncoding,
        limit: usize,
        system: &'static Encoding,
    ) -> Option<Cow<'_, [u8]>> {
        let source = self.character_encoding(Some(limit), system);
        if source == target || source == CharacterEncoding::Ascii {
            return Some(Cow::Borrowed(&self.bytes));
        }
        let text = source.encoding().decode_without_bom_handling(&self.bytes).0;
        let (encoded, _, errors) = target.encoding().encode(&text);
        (!errors).then(|| Cow::Owned(encoded.into_owned()))
    }
}

impl CharacterEncoding {
    pub(super) fn encoding(self) -> &'static Encoding {
        match self {
            Self::Ascii | Self::Utf8 => UTF_8,
            Self::Legacy(encoding) => encoding,
        }
    }

    fn kind(self, bytes: &[u8]) -> i32 {
        if bytes.is_ascii() {
            i32::MIN
        } else if self == Self::Utf8 {
            1
        } else {
            0
        }
    }
}


/// 49E690 / 1400F94B0: a bounded, deliberately non-strict UTF-8 probe.
/// ASCII is ambiguous (80000000); a non-UTF-8 prefix selects CP932 (0).
/// The original stops after three/six multi-byte sequences, even if a later
/// suffix would be invalid. This is not Rust's whole-buffer UTF-8 validation.
pub(super) fn encoding_kind(bytes: &[u8], limit: usize) -> i32 {
    let (mut at, mut count) = (0, 0);
    while let Some(&byte) = bytes.get(at).filter(|&&b| b != 0) {
        if byte < 0x80 {
            at += 1;
            continue;
        }
        if byte < 0xc2 {
            return 0;
        }
        let width = byte.leading_ones() as usize;
        if width < 2
            || bytes
                .get(at + 1..at + width)
                .is_none_or(|tail| tail.iter().any(|b| b & 0xc0 != 0x80))
        {
            return 0;
        }
        count += 1;
        if count >= limit {
            return 1;
        }
        at += width;
    }
    if count == 0 { i32::MIN } else { 1 }
}

/// WideCharToMultiByte uses the default '?' byte for unmappable characters.
pub(super) fn encode_text<'a>(text: &'a str, encoding: &'static Encoding) -> Cow<'a, [u8]> {
    let (encoded, _, errors) = encoding.encode(text);
    if !errors {
        return encoded;
    }
    let mut output = Vec::new();
    for ch in text.chars() {
        let mut buffer = [0; 4];
        let (bytes, _, error) = encoding.encode(ch.encode_utf8(&mut buffer));
        if error {
            output.push(b'?');
        } else {
            output.extend_from_slice(&bytes);
        }
    }
    Cow::Owned(output)
}

/// 4F4640 encodes the original unsigned delimiter, including the older
/// five/six-byte UTF-8 forms. Rust char rejects those native input values.
pub(super) fn encode_utf8_codepoint(value: u32) -> Vec<u8> {
    let width = match value {
        0..=0x7f => return vec![value as u8],
        0x80..=0x7ff => 2,
        0x800..=0xffff => 3,
        0x10000..=0x1fffff => 4,
        0x200000..=0x3ffffff => 5,
        0x4000000..=0x7fffffff => 6,
        _ => return Vec::new(),
    };
    let mut bytes = vec![(0xffu8 << (8 - width)) | (value >> (6 * (width - 1))) as u8];
    for shift in (0..width - 1).rev() {
        bytes.push(0x80 | ((value >> (6 * shift)) & 0x3f) as u8);
    }
    bytes
}

fn utf8_character(bytes: &[u8]) -> VmResult<(u32, usize)> {
    let first = bytes.first().copied().unwrap_or(0);
    if first < 0x80 { return Ok((u32::from(first), 1)); }
    let width = first.leading_ones() as usize;
    if !(2..=6).contains(&width) || bytes.get(1..width)
        .is_none_or(|tail| tail.iter().any(|b| b & 0xc0 != 0x80)) {
        return Err(VmError::Runtime("invalid native UTF-8 character".into()));
    }
    let mut value = u32::from(first & ((1 << (7 - width)) - 1));
    for &byte in &bytes[1..width] { value = (value << 6) | u32::from(byte & 0x3f); }
    Ok((value, width))
}

/// 49EE40 / 1400F61C0: consumed byte count, native character value and
/// full-cell flag. UTF-8 also accepts the target's CESU-8 surrogate pairs.
pub(super) fn character_info(bytes: &[u8], kind: CharacterEncoding) -> VmResult<(usize, u32, bool)> {
    let first = bytes.first().copied().unwrap_or(0);
    match kind {
        CharacterEncoding::Utf8 => {
            let (mut value, mut width) = utf8_character(bytes)?;
            if (0xd800..=0xdbff).contains(&value) && width < bytes.len() {
                let (low, tail) = utf8_character(&bytes[width..])?;
                if (0xdc00..=0xdfff).contains(&low) {
                    value = 0x10000 + ((value - 0xd800) << 10) + low - 0xdc00;
                    width += tail;
                }
            }
            Ok((width, value, value.wrapping_sub(128) <= 0xfee0 || value >= 0xffa0))
        }
        CharacterEncoding::Ascii => Ok((1, u32::from(first), false)),
        CharacterEncoding::Legacy(encoding) => {
            let double = is_legacy_lead(first, encoding)
                && if encoding == GBK {
                    matches!(bytes.get(1), Some(0x40..=0x7e | 0x80..=0xfe))
                } else if encoding == BIG5 {
                    matches!(bytes.get(1), Some(0x40..=0x7e | 0xa1..=0xfe))
                } else {
                    true
                };
            let value = if double { (u32::from(first) << 8) | u32::from(bytes.get(1).copied().unwrap_or(0)) }
                else { u32::from(first) };
            Ok((if double { 2 } else { 1 }, value, double))
        }
    }
}

pub(super) fn is_legacy_lead(byte: u8, encoding: &'static Encoding) -> bool {
    if encoding == GBK || encoding == BIG5 {
        (0x81..=0xfe).contains(&byte)
    } else {
        // The native CP932 lead test includes FF, but excludes FD/FE.
        byte.wrapping_add(96) > 0x3f && byte > 0x80 && !matches!(byte, 0xfd | 0xfe)
    }
}

pub(super) fn character_delimiter(bytes: &[u8], value: u32, kind: CharacterEncoding) -> bool {
    match kind {
        CharacterEncoding::Legacy(encoding) if encoding == SHIFT_JIS => is_sjis_delimiter(value as u16),
        CharacterEncoding::Legacy(encoding) => encoding
            .decode_without_bom_handling(bytes)
            .0
            .chars()
            .next()
            .is_some_and(|ch| unicode_delimiter(ch as u32)),
        _ => unicode_delimiter(value),
    }
}

pub(super) fn unicode_delimiter(value: u32) -> bool {
    // The UTF-16 delimiter table referenced by 140068D70.
    ",.､｡:;?!ﾞﾟ･、。，．：；？！゛゜‐]})）〕］｝〉》」』】‘“".chars().any(|ch| ch as u32 == value)
}

/// 49EF90 / 1400F5E20 compares native characters and returns a BYTE
/// offset. It resets after a mismatch without retrying an overlapping start.
pub(super) fn find_native_string(haystack: &[u8], needle: &[u8], kind: CharacterEncoding) -> VmResult<Option<usize>> {
    // The original multibyte helper reads an uninitialized item for an empty
    // needle. Define the portable result consistently with its ASCII strstr.
    if needle.is_empty() { return Ok(Some(0)); }
    if kind == CharacterEncoding::Ascii {
        return Ok(haystack.windows(needle.len()).position(|part| part == needle));
    }
    let mut characters = Vec::new();
    let mut at = 0;
    while at < needle.len() {
        let (width, value, _) = character_info(&needle[at..], kind)?;
        characters.push(value);
        at += width;
    }
    let (mut at, mut matched, mut start) = (0, 0, 0);
    while at < haystack.len() {
        let (width, value, _) = character_info(&haystack[at..], kind)?;
        if value == characters[matched] {
            if matched == 0 { start = at; }
            matched += 1;
            if matched == characters.len() { return Ok(Some(start)); }
        } else { matched = 0; }
        at += width;
    }
    Ok(None)
}

pub(super) fn replace_native_string(
    haystack: &[u8],
    needle: &[u8],
    replacement: &[u8],
    kind: CharacterEncoding,
) -> VmResult<(Vec<u8>, i32)> {
    // The native empty-needle replacement loop never advances.
    if needle.is_empty() {
        return Ok((haystack.to_vec(), 0));
    }
    let (mut output, mut rest, mut count) = (Vec::new(), haystack, 0);
    while let Some(at) = find_native_string(rest, needle, kind)? {
        output.extend_from_slice(&rest[..at]);
        output.extend_from_slice(replacement);
        rest = rest.get(at + needle.len()..).ok_or_else(|| VmError::Runtime("native replacement span exceeds source".into()))?;
        count += 1;
    }
    output.extend_from_slice(rest);
    Ok((output, count))
}

impl Vm {
    // 420850..4209C0 use the system table for the later B0 edit operations.
    pub(super) fn wave_master_edit<A: SoundApi>(&mut self, api: &mut A, id: u16) -> VmResult<Value> {
        let target = match id {
            0x7c => 0x20,
            0x7d => 0x24,
            0x7e => 0x26,
            0x7f => {
                let destination = self.pop_ptr()?;
                let written = self.write_c_string_bounded(destination, &api.current_user_text(), 255)?;
                return Ok(Value::Int(written as i32));
            }
            _ => return Err(VmError::UnknownDispatch { group: 0x80, id }),
        };
        let args = if id == 0x7e {
            vec![Value::Str(self.pop_string_lossy()?)]
        } else {
            self.take_dispatch_call_frame(0x80, id)?
        };
        let mut call = NativeCallFrame::new(NativeOpcode { group: 0xb0, id: target }, args);
        api.call_user(&mut call)?.ok_or(VmError::UnknownDispatch { group: 0x80, id })
    }

    fn wave_master_ii_install<A: SysApi>(&mut self, api: &mut A) -> VmResult<Value> {
        // 4216A0 adds a mode and a per-disc data filename to 41C8C0.
        let mode = self.pop_int()?;
        let prompt = self.pop_string_lossy()?;
        let info_file = self.pop_string_lossy()?;
        let uninstall_source = self.pop_string_lossy()?;
        let product = self.pop_string_lossy()?;
        let metadata = vec![info_file, self.pop_string_lossy()?];
        let flags = self.pop_int()?;
        let messages = self.pop_ptr()?;
        let markers = self.pop_ptr()?;
        let disc_numbers = self.pop_ptr()?;
        let count = self.pop_int()? as u32;
        let list = self.pop_ptr()?;
        let root = self.pop_string_lossy()?;
        let bytes = count.checked_mul(4)
            .ok_or_else(|| VmError::Runtime("invalid WaveMaster disc table".into()))?;
        for ptr in [messages, markers, disc_numbers] {
            self.resolve_range(ptr, bytes as usize)?;
        }
        let mut files = Vec::new();
        let mut cursor = list;
        loop {
            let pointer = self.read_int(cursor, 2)?;
            if pointer == 0 {
                break;
            }
            files.push(self.read_c_string(pointer)?);
            cursor = cursor.checked_add(4)
                .ok_or_else(|| VmError::Runtime("unterminated WaveMaster file list".into()))?;
        }
        // Portable installs have a single resource root. The source and
        // destination names are identical regardless of disc membership.
        let installed = api.run_installer_workflow(&InstallerWorkflowRequest {
            root,
            optional_directories: Vec::new(),
            required_directories: Vec::new(),
            source_files: files.clone(),
            destination_files: files,
            vendor: String::new(),
            product,
            uninstall_source,
            prompt,
            mode,
            flags,
            metadata,
        });
        Ok(Value::Int(i32::from(installed)))
    }

    fn wave_master_install<A: SysApi>(&mut self, api: &mut A) -> VmResult<Value> {
        // 41C8C0 -> 416380: one ordered file list and three parallel arrays
        // describing how many files, which marker and which prompt belong to
        // each volume. The final strings include Windows shell information.
        let _initial_prompt = self.pop_nullable_string()?;
        let path_file = self.pop_string_lossy()?;
        let _windows_uninstaller = self.pop_nullable_string()?;
        let product = self.pop_string_lossy()?;
        let save_slots = self.pop_int()?.max(0) as u32;
        let prompts = self.pop_ptr()?;
        let markers = self.pop_ptr()?;
        let counts = self.pop_ptr()?;
        let volume_count = self.pop_int()?;
        let files = self.pop_ptr()?;
        let destination = self.pop_string_lossy()?;

        if volume_count <= 0 || [files, counts, markers, prompts].contains(&0) {
            return Ok(Value::Int(0));
        }
        let volume_count = volume_count as usize;
        let Some(array_size) = volume_count.checked_mul(4) else {
            return Ok(Value::Int(0));
        };
        for pointer in [counts, markers, prompts] {
            self.resolve_range(pointer, array_size)?;
        }
        let allowed = (0..volume_count)
            .map(|index| self.read_int(counts + index as u32 * 4, 2))
            .collect::<VmResult<Vec<_>>>()?;
        let Some(file_slots) = allowed.iter().try_fold(1usize, |sum, &count| {
            sum.checked_add(usize::try_from(count as i32).ok()?)
        }) else {
            return Ok(Value::Int(0));
        };
        let files = self.read_zero_terminated_string_pointer_list(files, file_slots)?;
        let markers = self.read_counted_string_pointer_list(markers, volume_count)?;
        let prompts = self.read_counted_string_pointer_list(prompts, volume_count)?;
        let mut files = files.into_iter();
        let volumes = markers.into_iter().zip(prompts).zip(allowed)
            .map(|((marker, prompt), count)| WaveMasterInstallVolume {
                marker,
                prompt,
                files: files.by_ref().take(count as usize).collect(),
            })
            .collect();
        let request = WaveMasterInstallRequest { destination, volumes, save_slots, product, path_file };
        Ok(Value::Int(i32::from(api.run_wave_master_installer(&request))))
    }

    pub(super) fn try_version_system<A: SysApi>(
        &mut self,
        api: &mut A,
        group: u8,
        id: u16,
    ) -> VmResult<Option<Value>> {
        let variants = self.native_abi.variants;
        if (group, id) == (0x80, 0xfc) && variants.launcher_mode_fc {
            return Ok(Some(Value::Int(api.launcher_mode())));
        }
        if (group, id) == (0x81, 0x3f) && self.native_abi.variants.program_path {
            let output = self.pop_ptr()?;
            let path = format!("{}BGI.exe", self.resource_primary_root(api));
            self.write_c_string(output, &path)?;
            return Ok(Some(Value::None));
        }
        if group == 0x80 && ((variants.early_window && matches!(id, 0x63 | 0x64 | 0x66))
            || (variants.window_title_64 && id == 0x64))
        {
            let (target, args) = match id {
                0x63 => (0x65, vec![]),
                0x64 => (0x66, vec![Value::Str(self.pop_string_lossy()?)]),
                0x66 => (0x67, vec![Value::Int(self.pop_int()?)]),
                _ => return Ok(None),
            };
            let mut call = NativeCallFrame::new(NativeOpcode { group, id: target }, args);
            return Ok(Some(api.call_sys(&mut call)?));
        }
        if group == 0x80 && (self.native_abi.system == NativeAbiProfile::WaveMaster
            || (self.native_abi.system == NativeAbiProfile::WaveMaster2
                && matches!(id, 0x62 | 0x64 | 0xf2 | 0xf7..=0xf9 | 0xfc))
            || (variants.cursor_index_62 && id == 0x62))
        {
            let result = match id {
                // 41AFC0 uses one CRT draw and a 15-bit divisor.
                0x02 => {
                    let divisor = self.pop_int()? & 0x7fff;
                    let random = self.rand_msvc_with_api(api);
                    if divisor == 0 {
                        return Err(VmError::Runtime("WaveMaster random divisor is zero".into()));
                    }
                    Some(Value::Int(random % divisor))
                }
                // 41B480 and 41B4D0 use the first 256 bytes of the
                // engine's global script-data region.
                0x38 | 0x39 => {
                    let path = format!("{}Bgi.dat", self.resource_primary_root(api));
                    let status = if id == 0x38 {
                        if let Some(bytes) = api.read_user_file_bytes(&path)
                            && let Some(settings) = bytes.get(..0x100)
                        {
                            let range = self.resolve_write_range(0, settings.len())?;
                            self.memory[range].copy_from_slice(settings);
                            self.clear_shadow_values(0, settings.len());
                            true
                        } else {
                            false
                        }
                    } else {
                        let range = self.resolve_range(0, 0x100)?;
                        api.write_file_bytes(&path, &self.memory[range])
                    };
                    Some(Value::Int(i32::from(status)))
                }
                // 41E980..41EB26 store an ordered string list for each key.
                0x98 => {
                    self.system80_shared.lock().expect("system80 state poisoned").wave_strings.clear();
                    Some(Value::None)
                }
                0x99 => {
                    let key = self.pop_int()?;
                    let state = self.system80_shared.lock().expect("system80 state poisoned");
                    Some(Value::Int(state.wave_strings.get(&key).map_or(0, |v| v.len() as i32)))
                }
                0x9c => {
                    let string = self.pop_guest_string()?;
                    let key = self.pop_int()?;
                    self.system80_shared.lock().expect("system80 state poisoned")
                        .wave_strings.entry(key).or_default().push(string);
                    Some(Value::None)
                }
                0x9d => {
                    let index = self.pop_int()? as usize;
                    let key = self.pop_int()?;
                    let output = self.pop_ptr()?;
                    let record = {
                        let state = self.system80_shared.lock().expect("system80 state poisoned");
                        state.wave_strings.get(&key)
                            .ok_or(i32::MIN + 1)
                            .and_then(|v| v.get(index).cloned().ok_or(i32::MIN + 2))
                    };
                    let status = match record {
                        Ok(text) => {
                            self.write_guest_string(output, &text)?;
                            0
                        }
                        Err(status) => status,
                    };
                    Some(Value::Int(status))
                }
                0xf2 if self.native_abi.system == NativeAbiProfile::WaveMaster => {
                    Some(self.wave_master_install(api)?)
                }
                0xf7 if self.native_abi.system == NativeAbiProfile::WaveMaster => {
                    Some(Value::Int(i32::from(api.shortcut_creation_available())))
                }
                0xf2 => Some(self.wave_master_ii_install(api)?),
                // 416700 tests for the DirectX component replaced by our host.
                0xf7 => Some(Value::Int(1)),
                // 415F90 and 4149F0 use the folder-file and special-folder
                // contracts later moved to FA and FB.
                0xf8 | 0xf9 if self.native_abi.system == NativeAbiProfile::WaveMaster2 => {
                    return self.try_builtin_sys_with_api(api, group, id + 2)
                }
                // 41BA70 accepts the five cursors supplied by the engine.
                0x62 => {
                    let cursor = self.pop_int()?;
                    if !(0..=4).contains(&cursor) {
                        return Err(VmError::Runtime(format!("Invalid WaveMaster cursor {cursor}")));
                    }
                    let mut call = NativeCallFrame::new(
                        NativeOpcode { group, id: 0x67 },
                        vec![Value::Int(cursor)],
                    );
                    Some(api.call_sys(&mut call)?)
                }
                // 41BAC0 calls SetWindowTextA.
                0x64 => {
                    let title = self.pop_string_lossy()?;
                    let mut call = NativeCallFrame::new(
                        NativeOpcode { group, id: 0x66 },
                        vec![Value::Str(title)],
                    );
                    Some(api.call_sys(&mut call)?)
                }
                // 41BB80 clears the engine's fixed 64 KiB global-data region.
                0x70 => {
                    self.allocate_global_config(4);
                    Some(Value::None)
                }
                // 41CBA0 pushes the constant zero returned by 421E80.
                0xfc => Some(Value::Int(0)),
                _ => None,
            };
            if result.is_some() {
                return Ok(result);
            }
        }
        let modern = self.native_abi.system == NativeAbiProfile::ModernFused;
        let extended = matches!(
            self.native_abi.system,
            NativeAbiProfile::Anipani | NativeAbiProfile::ModernFused
        );
        // Amachoco replaces the whole table. Later handlers merge named groups.
        let incremental = self.native_abi.system != NativeAbiProfile::Amachoco;
        let probe_limit = if modern { 6 } else { 3 };
        Ok(Some(match (group, id) {
            // 43B840 calls the registration provider and pushes its boolean
            // result. BP owns the retry and cancel dialog.
            (0x80, 0xec) if self.native_abi.system == NativeAbiProfile::Legacy163 => {
                let registered = api.verify_native_registration()?.unwrap_or_else(|| {
                    tracing::warn!("BGI 1.63 registration verification is unavailable on this host");
                    false
                });
                Value::Int(i32::from(registered))
            }
            (0x80, 0xee) if self.native_abi.variants.system_ee_result => return Ok(None),
            (0x80, 0xec..=0xee) if self.native_abi.uses_extension_modules() => {
                self.execute_native_extension(api, id)?
            }
            (0x81, 0xb8|0xb9) => Value::Int(self.search_native_records(id == 0xb9)?),
            (0x81, 0x34) => {
                // EC050 -> DCProcExamineHealthOfFile. The null archive is 9;
                // an absent file is 1, before installing the native procedure.
                let file=self.pop_string_lossy()?;
                let archive=self.pop_value()?;
                if matches!(archive,Value::None|Value::Int(0)|Value::Ptr(0)) {Value::Int(9)} else {
                    let archive=self.value_as_string_lossy(archive)?;
                    if !api.file_exists(&archive,&file) {Value::Int(1)} else {
                        let bytes=api.read_archive_entry_raw(&archive,&file)
                            .or_else(||api.read_disk_file(&crate::join_native_path(&archive,&file)))
                            .or_else(||api.load_file_bytes(&archive,&file));
                        let expected=self.system81_shared.lock().expect("system81 state poisoned").resource_checksums
                            .get(&(native_checksum_key(&archive),native_checksum_key(&file))).copied();
                        let status=match (bytes,expected) {
                            (None,_)=>3,(_,None)=>10,
                            (Some(bytes),Some(expected))=>if crate::native_file_hash(&bytes)==expected {0} else {11},
                        };
                        self.install_host_completed_procedure(crate::NativeOpcode {group,id},crate::native_call::NativeProcedureCompletion {
                            class:crate::native_call::NativeProcedureClass::ExamineHealthOfFile,status,outputs:[status,0],output_count:1,
                        },false);
                        Value::None
                    }
                }
            }
            (0x81, 0x66) => {
                // 4BA950 / B6880: WS_SIZEBOX is the only differing style bit.
                let enabled = self.pop_int()? != 0;
                api.configure_window_resizable(enabled);
                Value::None
            }
            (0x81, 0x67) => {
                let output = self.pop_ptr()?;
                let (first, second) = if modern {
                    let token = api.portable_window_identity();
                    (token as u32, (token >> 32) as u32)
                } else {
                    // BGI 1.678's 4B77D0 reads the dimensions set by Sys81:64.
                    let (width, height) = api.windowed_client_dimensions();
                    (width as u32, height as u32)
                };
                self.resolve_write_range(output, 8)?;
                self.write_int(output, 2, first)?;
                self.write_int(output.wrapping_add(4), 2, second)?;
                Value::None
            }
            (0x81, 0x6c) => {
                let height = self.pop_int()?;
                let width = self.pop_int()?;
                let (native_width, native_height) = api.runtime_screen_dimensions();
                let (width, height) = if width <= 0 || height <= 0 {
                    (native_width, native_height)
                } else {
                    (width, height)
                };
                // BGI 1.678's 4F74D0 compares width divided by height.
                let aspect_ratio = |width: i32, height: i32| {
                    if modern {
                        height as f32 / width as f32
                    } else {
                        width as f32 / height as f32
                    }
                };
                let valid = width > 0 && height > 0 && native_width > 0 && native_height > 0
                    && (aspect_ratio(native_width, native_height) - aspect_ratio(width, height))
                        .abs() <= 0.001;
                // The Win32 maximum belongs to the resize message handler.
                // The portable path returns its validation status here.
                let accepted = valid && (!modern || api.configure_presentation_size(width, height));
                Value::Int(i32::from(accepted))
            }
            (0x81, 0x80) => {
                let path = self.pop_string_lossy()?;
                let user_size = self.pop_ptr()?;
                let user = self.pop_ptr()?;
                let config_size = self.pop_ptr()?;
                let config = self.pop_ptr()?;
                Value::Int(i32::from(self.restore_gdb_buffers(api, config, config_size, user, user_size, &path)?))
            }
            (0x81, 0x8c..=0x8f) => {
                // 1400F7080..F70B0 are original unconditional 80000004
                // failure routines. EB480..EB600 map that status to 1.
                if matches!(id,0x8c|0x8e) { self.pop_int()?; } else { self.pop_ptr()?; }
                self.pop_ptr()?;
                Value::Int(1)
            }
            (0x80, 0x9f) => {
                let mode = self.pop_int()? as u32;
                let handle = self.pop_int()? as u32;
                Value::Int(self.sys_indexed_record_mode(handle, mode))
            }
            (0x80, 0x03) => {
                // 496B40 / 1400ED920, latest frame first, up to 600 DWORDs.
                let count = self.pop_int()? as u32;
                let output = self.pop_ptr()?;
                if !(1..=600).contains(&count) {
                    Value::Int(0)
                } else {
                    let values = api.native_frame_history(count as usize).ok_or_else(|| {
                        VmError::Runtime("host frame history is unavailable".into())
                    })?;
                    if values.len() != count as usize {
                        return Err(VmError::Runtime("invalid host frame history length".into()));
                    }
                    self.resolve_write_range(output, values.len() * 4)?;
                    for (i, value) in values.into_iter().enumerate() {
                        self.write_int(output.wrapping_add(i as u32 * 4), 2, value as u32)?;
                    }
                    Value::Int(1)
                }
            }
            (0x81, 0x06) => {
                // 1400ECD10: rand_s, independent of the CRT rand stream.
                let bound = self.pop_int()?;
                if bound == 0 {
                    Value::Int(0)
                } else {
                    let random = api.secure_random_u32()?;
                    let result = (random % bound.unsigned_abs()) as i32;
                    Value::Int(if bound < 0 {
                        result.wrapping_neg()
                    } else {
                        result
                    })
                }
            }
            (0x81, 0x20) => {
                // 494DD0 returns success; 1400EC6F0 returns the payload
                // length and additionally accepts UTF-16 (mode 2).
                let mode = self.pop_int()?;
                let source = self.pop_guest_string()?;
                let output = self.pop_ptr()?;
                if !matches!(mode, -1..=1) && !(modern && mode == 2) {
                    Value::Int(0)
                } else {
                    let text = source.decode(probe_limit, self.system_encoding());
                    let target = match mode {
                        2 => None,
                        1 => Some(UTF_8),
                        -1 if self.native_utf8_enabled() => Some(UTF_8),
                        _ => Some(source.encoding.filter(|&encoding| encoding != UTF_8)
                            .unwrap_or(self.system_encoding())),
                    };
                    let (bytes, length) = if let Some(target) = target {
                        let kind = source.character_encoding(Some(probe_limit), self.system_encoding());
                        let mut encoded = if kind == CharacterEncoding::Ascii || kind.encoding() == target {
                            source.bytes
                        } else {
                            encode_text(&text, target).into_owned()
                        };
                        let length = encoded.len();
                        encoded.push(0);
                        (encoded, length)
                    } else {
                        let words: Vec<u16> = text.encode_utf16().collect();
                        let length = words.len();
                        let bytes = words
                            .into_iter()
                            .chain([0])
                            .flat_map(u16::to_le_bytes)
                            .collect();
                        (bytes, length)
                    };
                    if output != 0 {
                        let range = self.resolve_write_range(output, bytes.len())?;
                        self.memory[range].copy_from_slice(&bytes);
                        self.clear_shadow_values(output, bytes.len());
                        if let Some(encoding) = target
                            && (source.encoding.is_some() || encoding == UTF_8)
                        {
                            self.remember_guest_string(output, bytes.len(), encoding);
                        }
                    }
                    Value::Int(if modern { length as i32 } else { 1 })
                }
            }
            (0x81, 0x21) => {
                let source = self.pop_value()?;
                let output = self.pop_ptr()?;
                let text = if !extended {
                    // BGI 1.667.3 49A3F0 -> 4A49F0 passes code page 932 to
                    // MultiByteToWideChar, including for BCS sentence keys.
                    match source {
                        Value::Str(text) => text,
                        value => {
                            let ptr = value.as_i32() as u32;
                            let bytes = self.read_c_string_bytes(ptr)?;
                            if bytes.is_empty() {
                                self.shadow_string_at(ptr).unwrap_or_default()
                            } else {
                                SHIFT_JIS.decode_without_bom_handling(&bytes).0.into_owned()
                            }
                        }
                    }
                } else {
                    let source = self.guest_string_value(source)?;
                    crate::text_codec::decode_game_text(
                        &source.bytes,
                        source.encoding.unwrap_or(self.system_encoding()),
                    ).0.into_owned()
                };
                self.write_version_utf8(output, &text)?;
                Value::None
            }
            (0x81, 0x27) => {
                let source = self.pop_guest_string()?;
                Value::Int(if source.encoding.is_some() {
                    source.character_encoding(Some(probe_limit), self.system_encoding()).kind(&source.bytes)
                } else {
                    encoding_kind(&source.bytes, probe_limit)
                })
            }
            (0x81, 0xd8) if incremental => {
                // 4A2EF0 / 4F51E0 / 1400FDAD0: registration replaces named
                // groups. Null clears, regardless of length.
                let length = self.pop_int()?;
                let input = self.pop_ptr()?;
                if input == 0 {
                    self.system81_shared
                        .lock()
                        .expect("system81 state poisoned")
                        .sentence_table = Default::default();
                    Value::Int(1)
                } else if length < 0 || !sentence_table::SentenceTable::valid_size(length as usize)
                {
                    Value::Int(0)
                } else {
                    let range = self.resolve_range(input, length as usize)?;
                    // Unlike the original unchecked strlen walks, a malformed
                    // buffer cannot publish partially parsed guest memory.
                    if let Some(table) =
                        sentence_table::SentenceTable::parse_native(&self.memory[range])
                    {
                        self.system81_shared
                            .lock()
                            .expect("system81 state poisoned")
                            .sentence_table
                            .merge(table);
                        Value::Int(1)
                    } else {
                        Value::Int(0)
                    }
                }
            }
            (0x81, 0xda) if incremental => {
                // 4A3100 / 1400FDA40 normalize both lookup keys to UTF-8.
                let key = self.pop_guest_string()?.decode(probe_limit, self.system_encoding());
                let group = self.pop_guest_string()?.decode(probe_limit, self.system_encoding());
                let output = self.pop_ptr()?;
                let text = self
                    .system81_shared
                    .lock()
                    .expect("system81 state poisoned")
                    .sentence_table
                    .get(&group, &key)
                    .map(str::to_owned);
                if let Some(text) = text {
                    if output != 0 {
                        self.write_version_utf8(output, &text)?;
                    }
                    Value::Int(text.len() as i32)
                } else {
                    Value::Int(0)
                }
            }
            _ => return Ok(None),
        }))
    }

    fn write_version_utf8(&mut self, output: u32, text: &str) -> VmResult<()> {
        self.write_guest_string(output, &GuestStringBytes {
            bytes: text.as_bytes().to_vec(),
            encoding: Some(UTF_8),
        })?;
        self.mem_values.insert(self.value_key(output), Value::Str(text.to_owned()));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Host;
    impl SysApi for Host {
        fn call_sys(&mut self, _: &mut NativeCallFrame) -> VmResult<Value> {
            unreachable!()
        }
        fn native_frame_history(&self, n: usize) -> Option<Vec<i32>> {
            Some(
                [17, 16, 15]
                    .into_iter()
                    .chain(std::iter::repeat(0))
                    .take(n)
                    .collect(),
            )
        }
        fn secure_random_u32(&mut self) -> VmResult<u32> {
            Ok(0x8000_0001)
        }
    }
    fn call(vm: &mut Vm, id: u16, args: Vec<Value>) -> Value {
        vm.stack = args;
        vm.try_builtin_sys_with_api(&mut Host, 0x81, id)
            .unwrap()
            .unwrap()
    }
    #[test]
    fn big5_trail_byte_is_not_a_separate_character() {
        let kind = CharacterEncoding::Legacy(BIG5);
        let bytes = b"\xa1\x40@";
        assert_eq!(find_native_string(bytes, b"@", kind).unwrap(), Some(2));
    }

    #[test]
    fn pre_fused_conversion_has_a_two_argument_zero_result_contract() {
        for profile in [
            NativeAbiProfile::Amachoco,
            NativeAbiProfile::HoukagoFd,
            NativeAbiProfile::Modern,
        ] {
            let mut vm = Vm::new();
            vm.set_native_abi_profile(profile);
            let opcode = NativeOpcode { group: 0x81, id: 0x21 };
            assert!(vm.effective_strict_support(opcode));
            assert_eq!(vm.effective_arg_count(0x81, 0x21), Some(2));
            assert_eq!(vm.effective_output_count(0x81, 0x21), 0);
            let bytes = encoding_rs::SHIFT_JIS.encode("ＭＳ ゴシック").0.into_owned();
            let len = bytes.len();
            for (offset, byte) in bytes.into_iter().chain([0]).enumerate() {
                vm.write_int(256 + offset as u32, 0, u32::from(byte)).unwrap();
            }
            vm.set_game_encodings(SHIFT_JIS, GBK);
            vm.remember_guest_string(256, len + 1, GBK);
            vm.stack = vec![Value::Int(77), Value::Ptr(512), Value::Ptr(256)];
            assert_eq!(vm.try_builtin_sys_with_api(&mut Host, 0x81, 0x21).unwrap(), Some(Value::None));
            assert_eq!(vm.stack, [Value::Int(77)]);
            assert_eq!(vm.read_c_string_bytes(512).unwrap(), "ＭＳ ゴシック".as_bytes());
        }
    }
    #[test]
    fn version_system_encoding_probe_conversion_and_versioned_results() {
        assert_eq!(encoding_kind(b"ASCII", 3), i32::MIN);
        assert_eq!(encoding_kind(&[0x82, 0xa0], 3), 0);
        let mut prefix = "日本語".as_bytes().to_vec();
        prefix.push(0xff);
        assert_eq!(encoding_kind(&prefix, 3), 1);
        assert_eq!(encoding_kind(&prefix, 6), 0);
        assert_eq!(encode_text("😀", SHIFT_JIS).as_ref(), b"?");
        let mut vm = Vm::new();
        vm.set_native_abi_profile(NativeAbiProfile::ModernFused);
        let bytes = encoding_rs::SHIFT_JIS.encode("日本").0.into_owned();
        for (i, b) in bytes.iter().chain([0].iter()).enumerate() {
            vm.write_int(256 + i as u32, 0, *b as u32).unwrap();
        }
        assert_eq!(
            call(
                &mut vm,
                0x20,
                vec![Value::Ptr(300), Value::Ptr(256), Value::Int(1)]
            ),
            Value::Int(6)
        );
        assert_eq!(
            vm.memory[vm.resolve_range(300, 7).unwrap()],
            *"日本\0".as_bytes()
        );
        assert_eq!(
            call(
                &mut vm,
                0x20,
                vec![Value::Int(0), Value::Ptr(256), Value::Int(2)]
            ),
            Value::Int(2)
        );
        assert_eq!(
            call(
                &mut vm,
                0x20,
                vec![Value::Ptr(320), Value::Ptr(256), Value::Int(2)]
            ),
            Value::Int(2)
        );
        assert_eq!(vm.read_int(320, 1).unwrap(), 0x65e5);
        assert_eq!(vm.read_int(322, 1).unwrap(), 0x672c);
        assert_eq!(vm.read_int(324, 1).unwrap(), 0);
        vm.set_native_abi_profile(NativeAbiProfile::Anipani);
        assert_eq!(
            call(
                &mut vm,
                0x20,
                vec![Value::Int(0), Value::Ptr(256), Value::Int(1)]
            ),
            Value::Int(1)
        );
        assert_eq!(
            call(&mut vm, 0x21, vec![Value::Ptr(340), Value::Ptr(256)]),
            Value::None
        );
        assert_eq!(vm.read_shadowed_c_string(340).unwrap(), "日本");
        assert_eq!(call(&mut vm, 0x00, vec![Value::Int(1)]), Value::Int(1));
    }
    #[test]
    fn sentence_lookup_decodes_bcs_keys_and_publishes_utf8() {
        let (input, key, output) = (0x2000, 0x3000, 0x4000);
        let mut table = 1u32.to_le_bytes().to_vec();
        table.extend(b"chapter\0");
        table.extend(1u32.to_le_bytes());
        table.extend("母\0简体\0".as_bytes());

        for profile in [NativeAbiProfile::Modern, NativeAbiProfile::ModernFused] {
            let mut vm = Vm::new();
            vm.set_native_abi_profile(profile);
            vm.set_game_encodings(SHIFT_JIS, GBK);
            for (id, argc) in [(0xd8, 2), (0xda, 3)] {
                assert_eq!(vm.effective_arg_count(0x81, id), Some(argc));
                assert_eq!(vm.effective_output_count(0x81, id), 1);
                assert!(vm.effective_strict_support(NativeOpcode { group: 0x81, id }));
            }
            let range = vm.resolve_write_range(input, table.len()).unwrap();
            vm.memory[range].copy_from_slice(&table);
            assert_eq!(
                call(&mut vm, 0xd8, vec![Value::Ptr(input), Value::Int(table.len() as i32)]),
                Value::Int(1),
            );
            vm.write_raw_c_string_bytes(key, &[0xc4, 0xb8]).unwrap();
            vm.remember_guest_string(key, 3, GBK);
            assert_eq!(
                call(&mut vm, 0xda, vec![
                    Value::Ptr(output), Value::Str("chapter".into()), Value::Ptr(key),
                ]),
                Value::Int("简体".len() as i32),
            );
            assert_eq!(vm.read_c_string(output).unwrap(), "简体");
            assert_eq!(vm.guest_string_encoding(output), Some(UTF_8));
        }
    }

    #[test]
    fn version_system_history_entropy_and_incremental_sentence_groups() {
        let mut vm = Vm::new();
        vm.set_native_abi_profile(NativeAbiProfile::ModernFused);
        vm.stack = vec![Value::Ptr(256), Value::Int(4)];
        assert_eq!(
            vm.try_version_system(&mut Host, 0x80, 3).unwrap(),
            Some(Value::Int(1))
        );
        assert_eq!(
            (0..4)
                .map(|i| vm.read_int(256 + i * 4, 2).unwrap())
                .collect::<Vec<_>>(),
            [17, 16, 15, 0]
        );
        assert_eq!(call(&mut vm, 6, vec![Value::Int(-10)]), Value::Int(-9));
        assert_eq!(call(&mut vm, 6, vec![Value::Int(i32::MIN)]), Value::Int(-1));
        for (group, text) in [("one", "first"), ("two", "second"), ("one", "replacement")] {
            let mut bytes = 1u32.to_le_bytes().to_vec();
            bytes.extend(group.as_bytes());
            bytes.push(0);
            bytes.extend(1u32.to_le_bytes());
            bytes.extend(b"key\0");
            bytes.extend(text.as_bytes());
            bytes.push(0);
            let range = vm.resolve_write_range(512, bytes.len()).unwrap();
            vm.memory[range].copy_from_slice(&bytes);
            assert_eq!(
                call(
                    &mut vm,
                    0xd8,
                    vec![Value::Ptr(512), Value::Int(bytes.len() as i32)]
                ),
                Value::Int(1)
            );
        }
        assert_eq!(
            call(
                &mut vm,
                0xda,
                vec![
                    Value::Ptr(1024),
                    Value::Str("one".into()),
                    Value::Str("key".into())
                ]
            ),
            Value::Int(11)
        );
        assert_eq!(vm.read_shadowed_c_string(1024).unwrap(), "replacement");
        assert_eq!(
            call(
                &mut vm,
                0xda,
                vec![
                    Value::Int(0),
                    Value::Str("two".into()),
                    Value::Str("key".into())
                ]
            ),
            Value::Int(6)
        );
        assert_eq!(
            call(&mut vm, 0xd8, vec![Value::Int(0), Value::Int(42)]),
            Value::Int(1)
        );
        assert_eq!(
            call(
                &mut vm,
                0xda,
                vec![
                    Value::Int(0),
                    Value::Str("two".into()),
                    Value::Str("key".into())
                ]
            ),
            Value::Int(0)
        );
    }
}

fn native_checksum_key(path:&str)->String {path.replace('\\',"/").to_lowercase()}
impl Vm {
    /// Installs the owned counterpart of CArchive entry+104. Native archives
    /// may have no integrity record (81:34 returns 10), which is distinct from
    /// a matching checksum. No on-disk value is treated as a process pointer.
    pub fn register_native_resource_checksum(&mut self,archive:&str,file:&str,checksum:Option<[u32;2]>) {
        let key=(native_checksum_key(archive),native_checksum_key(file));
        let mut state=self.system81_shared.lock().expect("system81 state poisoned");
        if let Some(checksum)=checksum {state.resource_checksums.insert(key,checksum);} else {state.resource_checksums.remove(&key);}
    }
}
