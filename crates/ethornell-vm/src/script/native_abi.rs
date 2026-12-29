// Generated from the native BGI dispatch tables in reverse/BGI.sqlite.
// A zero slot is unregistered; bit 15 marks a handler. Bit 8 means that the
// handler writes a result or installs a cooperative procedure, which are
// distinct BP stack contracts.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NativeCallAbi {
    /// Number of values popped from the BP operand ring by the handler.
    pub argc: usize,
    /// Number of values written immediately to the BP operand ring.
    /// This is independent from cooperative CProcedure installation.
    pub stack_outputs: usize,
    /// Whether the handler installs a cooperative native procedure.
    pub installs_procedure: bool,
    /// Raw descriptor bit 8 from the target table. It means either an
    /// immediate result or a procedure and must never be used alone as a
    /// Boolean return contract.
    pub raw_descriptor_bit8: bool,
}

/// Named API preset or source table for one dispatch group.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NativeAbiProfile {
    #[default]
    Tayutama,
    /// BGI 1.00 build 265.5 with the WaveMaster sound engine.
    WaveMaster,
    /// BGI 1.08 build 297.25, with WaveMaster II and the later BP math opcodes.
    WaveMaster2,
    /// Version 1.63, build 396.2, before window operations moved to Graph91/92.
    Legacy163,
    Amachoco,
    Anipani,
    HoukagoFd,
    HaremKingdom,
    Modern,
    /// Audited 1.685.3/1.686.4/1.687 fused BP / native ABI generation. The
    /// version resource's Compatibility 1.72 alone does not select this
    /// profile.
    ModernFused,
}

/// Independent handler signatures that can coexist with multiple BP layouts.
/// An unset flag leaves the dispatch group's normal implementation in charge.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InstructionVariants {
    pub byte_string_equality: bool,
    pub getchar_three_results: bool,
    pub caret_without_status: bool,
    pub caret_with_status: bool,
    pub system_ee_result: bool,
    pub extension_modules: bool,
    pub system_ef_result: bool,
    pub bp_7f_no_operands: bool,
    pub bp_7f_sort: bool,
    pub bp_7f_buffers: bool,
    pub early_window: bool,
    pub early_sprite_scale: bool,
    pub early_text_layout: bool,
    pub cursor_index_62: bool,
    pub window_title_64: bool,
    pub launcher_mode_fc: bool,
    pub background_mask_without_shift: bool,
    pub background_control_48: bool,
    pub sprite_bitmap_55: bool,
    pub window_font_87: bool,
    pub window_spacing_8a: bool,
    pub window_mask_8b: bool,
    pub window_clear_8c: bool,
    pub window_bitmap_8d: bool,
    pub bgm_playback_12: bool,
    pub bgm_ramp_14: bool,
    pub message_box_ff: bool,
    pub input_query_1b: bool,
    pub bitmap_text_1a: bool,
    pub invert_gray_bitmap_1e: bool,
    pub cursor_motion_1c: bool,
    pub scale_bitmap_1c: bool,
    pub dual_sprite_56: bool,
    pub four_arg_text_layout: bool,
    pub snow_count_10: bool,
    pub snow_bitmap_14: bool,
    pub snow_style_15: bool,
    pub control_enables_draw: bool,
    pub status_only_global_load: bool,
    pub append_string: bool,
    pub close_handle_only: bool,
    pub font_exists: bool,
    pub synchronous_movie: bool,
    pub unconditional_window_move: bool,
    pub secondary_offset_92: bool,
    pub program_path: bool,
    pub muldiv_store: bool,
    pub raw_range_read: bool,
    pub error_on_unknown_thread: bool,
    pub stop_audio_on_minimize: bool,
}

// Shared by 1.680 x86 and the later fused interpreters. Selectors
// 8A/8B consume additional format arguments in the handler.
fn buffer_contract(id: u16) -> Option<NativeCallAbi> {
    let argc = match id {
        0 => 5,
        0x80 | 0x82 | 0x88 | 0x8b => 2,
        0x81 | 0x83 | 0x89 => 1,
        0x84..=0x86 => 4,
        0x8a => 3,
        _ => return None,
    };
    Some(NativeCallAbi::direct(argc, 1))
}

impl InstructionVariants {
    pub fn merge(&mut self, other: Self) {
        self.byte_string_equality |= other.byte_string_equality;
        self.getchar_three_results |= other.getchar_three_results;
        self.caret_without_status |= other.caret_without_status;
        self.caret_with_status |= other.caret_with_status;
        self.system_ee_result |= other.system_ee_result;
        self.extension_modules |= other.extension_modules;
        self.system_ef_result |= other.system_ef_result;
        self.bp_7f_no_operands |= other.bp_7f_no_operands;
        self.bp_7f_sort |= other.bp_7f_sort;
        self.bp_7f_buffers |= other.bp_7f_buffers;
        self.early_window |= other.early_window;
        self.early_sprite_scale |= other.early_sprite_scale;
        self.early_text_layout |= other.early_text_layout;
        self.cursor_index_62 |= other.cursor_index_62;
        self.window_title_64 |= other.window_title_64;
        self.launcher_mode_fc |= other.launcher_mode_fc;
        self.background_mask_without_shift |= other.background_mask_without_shift;
        self.background_control_48 |= other.background_control_48;
        self.sprite_bitmap_55 |= other.sprite_bitmap_55;
        self.window_font_87 |= other.window_font_87;
        self.window_spacing_8a |= other.window_spacing_8a;
        self.window_mask_8b |= other.window_mask_8b;
        self.window_clear_8c |= other.window_clear_8c;
        self.window_bitmap_8d |= other.window_bitmap_8d;
        self.bgm_playback_12 |= other.bgm_playback_12;
        self.bgm_ramp_14 |= other.bgm_ramp_14;
        self.message_box_ff |= other.message_box_ff;
        self.input_query_1b |= other.input_query_1b;
        self.bitmap_text_1a |= other.bitmap_text_1a;
        self.invert_gray_bitmap_1e |= other.invert_gray_bitmap_1e;
        self.cursor_motion_1c |= other.cursor_motion_1c;
        self.scale_bitmap_1c |= other.scale_bitmap_1c;
        self.dual_sprite_56 |= other.dual_sprite_56;
        self.four_arg_text_layout |= other.four_arg_text_layout;
        self.snow_count_10 |= other.snow_count_10;
        self.snow_bitmap_14 |= other.snow_bitmap_14;
        self.snow_style_15 |= other.snow_style_15;
        self.control_enables_draw |= other.control_enables_draw;
        self.status_only_global_load |= other.status_only_global_load;
        self.append_string |= other.append_string;
        self.close_handle_only |= other.close_handle_only;
        self.font_exists |= other.font_exists;
        self.synchronous_movie |= other.synchronous_movie;
        self.unconditional_window_move |= other.unconditional_window_move;
        self.secondary_offset_92 |= other.secondary_offset_92;
        self.program_path |= other.program_path;
        self.muldiv_store |= other.muldiv_store;
        self.raw_range_read |= other.raw_range_read;
        self.error_on_unknown_thread |= other.error_on_unknown_thread;
        self.stop_audio_on_minimize |= other.stop_audio_on_minimize;
    }

    pub fn contract(self, group: u8, id: u16) -> Option<NativeCallAbi> {
        match (group, id) {
            (0x7f, _) if self.bp_7f_buffers => buffer_contract(id),
            (0x7f, 0) if self.bp_7f_sort => Some(NativeCallAbi::direct(5, 1)),
            (0x80, 0x1c) if self.cursor_motion_1c => Some(NativeCallAbi::direct(6, 0)),
            (0x90, 0x1c) if self.scale_bitmap_1c => Some(NativeCallAbi::direct(5, 0)),
            (0x90, 0x56) if self.dual_sprite_56 => Some(NativeCallAbi::direct(9, 0)),
            (0x91, 0x98) if self.four_arg_text_layout => Some(NativeCallAbi::direct(4, 0)),
            (0xc0, 0x10) if self.snow_count_10 => Some(NativeCallAbi::direct(4, 0)),
            (0xc0, 0x14) if self.snow_bitmap_14 => Some(NativeCallAbi::direct(2, 0)),
            (0xc0, 0x15) if self.snow_style_15 => Some(NativeCallAbi::direct(11, 0)),
            (0x80, 0x1b) if self.input_query_1b => Some(NativeCallAbi::direct(1, 1)),
            (0x80, 0x62) if self.cursor_index_62 => Some(NativeCallAbi::direct(1, 0)),
            (0x80, 0x63) if self.early_window => Some(NativeCallAbi::direct(0, 0)),
            (0x80, 0x80) if self.status_only_global_load => Some(NativeCallAbi::direct(0, 1)),
            (0x80, 0xdc) if self.append_string => Some(NativeCallAbi::direct(2, 0)),
            (0x80, 0xfc) if self.launcher_mode_fc => Some(NativeCallAbi::direct(0, 1)),
            (0x80, 0xff) if self.message_box_ff => Some(NativeCallAbi::direct(1, 0)),
            (0x81, 0x29) if self.close_handle_only => Some(NativeCallAbi::direct(1, 1)),
            (0x81, 0x3f) if self.program_path => Some(NativeCallAbi::direct(1, 0)),
            (0x90, 0x1a) if self.bitmap_text_1a => Some(NativeCallAbi::direct(10, 1)),
            (0x90, 0x1e) if self.invert_gray_bitmap_1e => Some(NativeCallAbi::direct(1, 1)),
            (0x90, 0x43) if self.background_mask_without_shift => Some(NativeCallAbi::direct(8, 0)),
            (0x90, 0x48) if self.background_control_48 => Some(NativeCallAbi::direct(2, 0)),
            (0x90, 0x55) if self.sprite_bitmap_55 => Some(NativeCallAbi::direct(7, 0)),
            (0x90, 0x5a) if self.early_sprite_scale => Some(NativeCallAbi::direct(10, 0)),
            (0x90, 0x5b) if self.early_sprite_scale => Some(NativeCallAbi::direct(5, 0)),
            (0x90, 0x87) if self.window_font_87 => Some(NativeCallAbi::direct(7, 0)),
            (0x90, 0x8a) if self.window_spacing_8a => Some(NativeCallAbi::direct(2, 0)),
            (0x90, 0x8b) if self.window_mask_8b => Some(NativeCallAbi::direct(3, 0)),
            (0x90, 0x8c) if self.window_clear_8c => Some(NativeCallAbi::direct(1, 0)),
            (0x90, 0x8d) if self.window_bitmap_8d => Some(NativeCallAbi::direct(6, 0)),
            (0x90, 0xf4) if self.synchronous_movie => Some(NativeCallAbi::direct(4, 1)),
            (0x91, 0x98) if self.early_text_layout => Some(NativeCallAbi::direct(5, 0)),
            (0x92, 0x37) if self.secondary_offset_92 => Some(NativeCallAbi::direct(4, 0)),
            (0xa0, 0x12) if self.bgm_playback_12 => Some(NativeCallAbi::direct(2, 0)),
            (0xa0, 0x14) if self.bgm_ramp_14 => Some(NativeCallAbi::direct(3, 0)),
            (0xb0, 0x03) if self.unconditional_window_move => Some(NativeCallAbi::direct(2, 0)),
            (0x80, 0xee) if self.system_ee_result => Some(NativeCallAbi::direct(0, 1)),
            (0x80, 0xec..=0xee) if self.extension_modules => module_contract(id),
            (0x80, 0xef) if self.system_ef_result => Some(NativeCallAbi::direct(1, 1)),
            (0x90, 0x9a) if self.caret_without_status => Some(NativeCallAbi::direct(3, 0)),
            (0x90, 0x9a) if self.caret_with_status => Some(NativeCallAbi::direct(3, 1)),
            _ => None,
        }
    }
}

/// Session dispatch tables. A named API set initializes all groups, then
/// independently verified tables can be replaced without changing BP decoding.
/// The 0x92 window/text table is distinct from the 0x90/0x91 drawing tables.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NativeAbi {
    pub variants: InstructionVariants,
    pub bp: NativeAbiProfile,
    pub system: NativeAbiProfile,
    pub graph90: NativeAbiProfile,
    pub graph91: NativeAbiProfile,
    pub text: NativeAbiProfile,
    pub sound: NativeAbiProfile,
    pub user: NativeAbiProfile,
    pub logic: NativeAbiProfile,
    pub debug: NativeAbiProfile,
}

impl From<NativeAbiProfile> for NativeAbi {
    fn from(profile: NativeAbiProfile) -> Self {
        Self {
            variants: InstructionVariants::default(),
            bp: profile,
            system: profile,
            graph90: profile,
            graph91: profile,
            text: profile,
            sound: profile,
            user: profile,
            logic: profile,
            debug: profile,
        }
    }
}

impl NativeAbi {
    pub fn uses_extension_modules(self) -> bool {
        self.variants.extension_modules
            || matches!(self.system, NativeAbiProfile::Anipani | NativeAbiProfile::ModernFused)
    }

    pub fn has_7f_selector(self) -> bool {
        self.has_7f_buffers() || self.variants.bp_7f_sort
    }

    pub fn has_7f_buffers(self) -> bool {
        self.bp == NativeAbiProfile::ModernFused || self.variants.bp_7f_buffers
    }

    pub const fn for_group(self, group: u8) -> NativeAbiProfile {
        match group {
            0x80 | 0x81 => self.system,
            0x90 => self.graph90,
            0x91 => self.graph91,
            0x92 => self.text,
            0xa0 => self.sound,
            0xb0 | 0xc0 => self.user,
            0xd0 => self.logic,
            0xe0 => self.debug,
            _ => self.bp,
        }
    }

    pub fn call_name_override(self, group: u8, id: u16) -> Option<&'static str> {
        let v = self.variants;
        Some(match (group, id) {
            (0x80, 0xec) if self.uses_extension_modules() => "OpenNativeExtension",
            (0x80, 0xed) if self.uses_extension_modules() => "ReleaseNativeExtension",
            (0x80, 0xee) if self.uses_extension_modules() && !v.system_ee_result => "CallNativeExtension",
            (0x7f, 0) if self.has_7f_selector() => "SortRecords",
            (0x80, 0x1c) if v.cursor_motion_1c => "ConfigureCursorMotion",
            (0x90, 0x1c) if v.scale_bitmap_1c => "GraphScaleBitmap",
            (0x90, 0x56) if v.dual_sprite_56 => "GraphConfigureSpriteDualBitmap",
            (0x91, 0x98) if v.four_arg_text_layout => "GraphSetTextLayout",
            (0xc0, 0x10) if v.snow_count_10 => "SetSnowParticleCount",
            (0xc0, 0x14) if v.snow_bitmap_14 => "SetSnowParticleBitmap",
            (0xc0, 0x15) if v.snow_style_15 => "ConfigureSnowParticles",
            (0x80, 0x1b) if v.input_query_1b => "QueryInputScopeEvents",
            (0x80, 0x31) if v.raw_range_read => "ReadRawFileRange",
            (0x80, 0x62) if v.cursor_index_62 => "SetCursorIndex",
            (0x80, 0x63) if v.early_window => "MinimizeWindow",
            (0x80, 0x64) if v.early_window || v.window_title_64 => "SetWindowTitle",
            (0x80, 0x66) if v.early_window => "SetCursorIndex",
            (0x80, 0x80) if v.status_only_global_load => "LoadGlobalUserData",
            (0x80, 0xdc) if v.append_string => "AppendStringToTable",
            (0x80, 0xfc) if v.launcher_mode_fc => "QueryLauncherMode",
            (0x80, 0xff) if v.message_box_ff => "MessageBox",
            (0x81, 0x29) if v.close_handle_only => "CloseStreamHandle",
            (0x81, 0x3f) if v.program_path => "GetProgramPath",
            (0x90, 0x1a) if v.bitmap_text_1a => "GraphDrawBitmapTextMeasure",
            (0x90, 0x1e) if v.invert_gray_bitmap_1e => "GraphInvertBitmapAlpha",
            (0x90, 0x48) if v.background_control_48 => "GraphSetBackgroundDrawAndActive",
            (0x90, 0x55) if v.sprite_bitmap_55 => "GraphConfigureSpriteSingleBitmap",
            (0x90, 0x5a) if v.early_sprite_scale => "GraphSetSpriteScale",
            (0x90, 0x5b) if v.early_sprite_scale => "GraphRescaleSprite",
            (0x90, 0x87) if v.window_font_87 => "GraphSetWindowFont",
            (0x90, 0x8a) if v.window_spacing_8a => "GraphSetWindowLineSpacing",
            (0x90, 0x8b) if v.window_mask_8b => "GraphSetWindowCompositionMask",
            (0x90, 0x8c) if v.window_clear_8c => "GraphClearWindowText",
            (0x90, 0x8d) if v.window_bitmap_8d => "GraphDrawWindowBackground",
            (0x90, 0xf4) if v.synchronous_movie => "GraphLoadMovieSync",
            (0x91, 0x98) if v.early_text_layout => "GraphSetEarlyTextLayout",
            (0x92, 0x37) if v.secondary_offset_92 => "GraphSetSecondaryFixedOffset",
            (0xa0, 0x12) if v.bgm_playback_12 => "SoundControlLoadedBgm",
            (0xa0, 0x14) if v.bgm_ramp_14 => "SoundRampBgmVolume",
            (0xb0, 0x03) if v.unconditional_window_move => "MoveWindow",
            (0xb0, 0xc4) if v.font_exists => "FontExists",
            _ => return self.for_group(group).call_name_override(group, id),
        })
    }

    pub fn lookup(self, group: u8, id: u16) -> Option<NativeCallAbi> {
        self.variants.contract(group, id)
            .or_else(|| lookup_profile(self.for_group(group), group, id))
    }

    pub fn arg_count(self, group: u8, id: u16) -> Option<usize> {
        match self.lookup(group, id) {
            Some(call) => Some(call.argc),
            None if self.for_group(group) == NativeAbiProfile::WaveMaster => None,
            None => crate::script::calls::known_call_arg_count(group, id),
        }
    }
}

/// BP 6C pushes the byte count first in engines with the four-result handler.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GetcharLayout {
    #[default]
    Legacy,
    WithByteCount,
}

impl GetcharLayout {
    pub fn outputs(self) -> usize {
        match self {
            Self::Legacy => 3,
            Self::WithByteCount => 4,
        }
    }
}

impl NativeAbiProfile {
    pub fn uses_wave_master(self) -> bool {
        matches!(self, Self::WaveMaster | Self::WaveMaster2)
    }

    /// Names for selectors whose reference-table labels would be misleading.
    pub fn call_name_override(self, group: u8, id: u16) -> Option<&'static str> {
        if self == Self::ModernFused && group == 0xe0 {
            return match id {
                0x90 => Some("DebugClearCallCounts"),
                0x92 => Some("DebugWriteCallCounts"),
                _ => None,
            };
        }
        if self == Self::WaveMaster {
            return wave_master_call_name(group, id);
        }
        if self == Self::WaveMaster2 {
            return Some(match (group, id) {
                (0x80, 0x1b) => "QueryInputScopeEvents",
                (0x80, 0x62) => "SetCursorIndex",
                (0x80, 0x64) => "SetWindowTitle",
                (0x80, 0x7c) => "ConfigureEditControl",
                (0x80, 0x7d) => "SetEditControlVisible",
                (0x80, 0x7e) => "SetEditText",
                (0x80, 0x7f) => "GetEditText",
                (0x80, 0x80) => "LoadGlobalUserData",
                (0x80, 0xf2) => "ShowInstallerDialog",
                (0x80, 0xf7) => "CheckDirectX",
                (0x80, 0xf8) => "CheckFolderFile",
                (0x80, 0xf9) => "GetSpecialFolder",
                (0x80, 0xfc) => "QueryLauncherMode",
                (0x80, 0xff) => "ShowMessage",
                (0x90, 0x17) => "GraphGetBitmapInfo",
                (0x90, 0x1a) => "GraphDrawBitmapText",
                (0x90, 0x1b) => "GraphDrawBitmapTextEx",
                (0x90, 0x1d) => "GraphInvertBitmapAlpha",
                (0x90, 0x1f) => "GraphSetUnblendColor",
                (0x90, 0x43) => "GraphConfigureCurrentObjectSpriteMask",
                (0x90, 0x44) => "GraphSetRendererOptions",
                (0x90, 0x55) => "GraphConfigureSpriteSingleBitmap",
                (0x90, 0x56) => "GraphConfigureSpriteDualBitmap",
                (0x90, 0x87) => "GraphSetWindowFont",
                (0x90, 0x8a) => "GraphSetWindowLineSpacing",
                (0x90, 0x8c) => "GraphClearWindowText",
                (0x90, 0x8f) => "GraphSetWindowBackgroundEnabled",
                (0x90, 0xa6) => "GraphSetColumnAnchors",
                (0xa0, 0x11) => "SoundControlLoadedBgm",
                (0xa0, 0x14) => "SoundRampBgmVolume",
                (0xa0, 0x21) => "SoundReleaseSe",
                (0xb0, 0x00) => "CreateChildWindow",
                (0xb0, 0x01) => "CloseChildWindow",
                (0xb0, 0x04) => "SetChildWindowVisible",
                (0xb0, 0x08) => "GetChildWindowPosition",
                (0xb0, 0x11) => "DrawChildWindowBitmap",
                _ => return None,
            });
        }
        if self != Self::Legacy163 {
            return None;
        }
        Some(match (group, id) {
            (0x80, 0x80) => "LoadGlobalUserData",
            (0x80, 0x31) => "ReadRawFileRange",
            (0x80, 0xdc) => "AppendStringToTable",
            (0x80, 0xec) => "VerifyNativeRegistration",
            (0x90, 0x59) => "GraphConfigureSpriteRipple",
            (0x91, 0x8c) => "GraphSetWindowTextVisible",
            (0x90, 0x5a) => "GraphConfigureScaledSprite",
            (0x90, 0x5b) => "GraphConfigureRotatedSprite",
            (0x90, 0x87) => "GraphSetWindowFont",
            (0x90, 0x8a) => "GraphSetWindowLineSpacing",
            (0x90, 0x8b) => "GraphSetWindowIsolatedComposition",
            (0x90, 0x8c) => "GraphSetWindowBackgroundEnabled",
            (0x90, 0x8d) => "GraphDrawWindowBackground",
            (0x91, 0x8d) => "GraphDrawWindowBitmap",
            (0x91, 0x8e) => "GraphClearWindowText",
            (0x91, 0x8f) => "GraphGetWindowTextCursor",
            _ => return None,
        })
    }

    pub fn getchar_layout(self) -> GetcharLayout {
        match self {
            Self::Modern | Self::ModernFused => GetcharLayout::WithByteCount,
            _ => GetcharLayout::Legacy,
        }
    }

    pub fn supports_window_text_extent(self) -> bool {
        matches!(self, Self::HaremKingdom | Self::HoukagoFd | Self::Modern | Self::ModernFused)
    }

    pub fn supports_text_line_height_record(self) -> bool {
        matches!(self, Self::HaremKingdom | Self::Modern | Self::ModernFused)
    }

    pub fn supports_graph91_resource_mode(self) -> bool {
        !matches!(self, Self::Tayutama | Self::WaveMaster | Self::WaveMaster2 | Self::Legacy163)
    }

    pub fn supports_charset_font_enumeration(self) -> bool {
        matches!(self, Self::Anipani | Self::Modern | Self::ModernFused)
    }

    pub fn supports_window_presentation_calls(self) -> bool {
        matches!(self, Self::Modern | Self::ModernFused)
    }

    pub fn supports_incremental_sentence_tables(self) -> bool {
        matches!(self, Self::Anipani | Self::Modern | Self::ModernFused)
    }
}

impl NativeCallAbi {
    const fn direct(argc: usize, stack_outputs: usize) -> Self {
        Self {
            argc,
            stack_outputs,
            installs_procedure: false,
            raw_descriptor_bit8: stack_outputs != 0,
        }
    }

    const fn procedure(argc: usize, stack_outputs: usize) -> Self {
        Self {
            argc,
            stack_outputs,
            installs_procedure: true,
            raw_descriptor_bit8: true,
        }
    }
}

fn module_contract(id: u16) -> Option<NativeCallAbi> {
    let argc = match id {
        0xec => 2,
        0xed => 1,
        0xee => 6,
        _ => return None,
    };
    Some(NativeCallAbi::direct(argc, 1))
}

/// Runtime extensions and overrides, separate from the original 695-slot table.
/// A missing registration on an older build does not by itself change a call's
/// semantics. Resolve genuine selector collisions before shared extensions.
pub fn extension_contract(profile: NativeAbiProfile, group: u8, id: u16) -> Option<NativeCallAbi> {
    use NativeAbiProfile::{Anipani, ModernFused, WaveMaster};
    if profile == NativeAbiProfile::Legacy163 {
        let early = match (group, id) {
            // Builds 396.2 and 398.3 return only the global load status.
            (0x80, 0x80) => Some((0, 1)),
            (0x80, 0xec) => Some((0, 1)),
            (0x80, 0xdc) => Some((2, 0)),
            (0x90, 0x59) => Some((10, 0)),
            (0x91, 0x8c) => Some((2, 0)),
            (0x90, 0x5a | 0x5b) => Some((13, 0)),
            (0x90, 0x87) => Some((7, 0)),
            (0x90, 0x8a..=0x8c) => Some((2, 0)),
            (0x90 | 0x91, 0x8d) => Some((6, 0)),
            (0x91, 0x8e) => Some((1, 0)),
            (0x91, 0x8f) => Some((1, 3)),
            _ => None,
        };
        if let Some((args, results)) = early {
            return Some(NativeCallAbi::direct(args, results));
        }
    }
    if profile == NativeAbiProfile::WaveMaster2 {
        // Build 297.25 uses the later file and thread APIs, while several
        // display, input and sound selectors retain their early meanings.
        let contract = match (group, id) {
            (0x80, 0x1b | 0x7f) => (1, 1),
            (0x80, 0x62 | 0x64 | 0x7d | 0x7e | 0xf9 | 0xff) => (1, 0),
            (0x80, 0x7c) => (8, 0),
            (0x80, 0x80) => (0, 1),
            (0x80, 0xf7 | 0xfc) => (0, 1),
            (0x80, 0xf8) => (2, 1),
            (0x80, 0xf2) => (13, 1),
            (0x90, 0x1a) => (10, 1),
            (0x90, 0x1b) => (11, 1),
            (0x90, 0x1d) => (1, 1),
            (0x90, 0x1f | 0x8c) => (1, 0),
            (0x90, 0x43) => (8, 0),
            (0x90, 0x44 | 0x8a | 0x8f | 0xa6) => (2, 0),
            (0x90, 0x55 | 0x87) => (7, 0),
            (0x90, 0x56) => (9, 0),
            (0xa0, 0x11) => (2, 0),
            (0xa0, 0x14) => (3, 0),
            (0xa0, 0x21) => (1, 0),
            (0xb0, 0x00) => (5, 1),
            (0xb0, 0x01) => (1, 0),
            (0xb0, 0x04) => (2, 0),
            (0xb0, 0x08) => (1, 2),
            (0xb0, 0x11) => (6, 0),
            _ => return extension_contract(NativeAbiProfile::Tayutama, group, id),
        };
        return Some(NativeCallAbi::direct(contract.0, contract.1));
    }
    if profile == WaveMaster && let Some(call) = lookup_wave_master_265_5(group, id) {
        return Some(call);
    }
    let (argc, outputs) = match (group, id) {
        (0x7f, _) if profile == ModernFused => return buffer_contract(id),
        (0x80, 0x03 | 0x9f) => (2, 1),
        // ED/EE also name the legacy extension-state query and reset.
        (0x80, 0xec..=0xee) if matches!(profile, Anipani | ModernFused) => return module_contract(id),
        (0x80, 0xed) => (1, 1),
        (0x80, 0xee) => (0, 0),
        (0x80, 0xef) => (1, 0),
        (0x81, 0x00 | 0x02 | 0x06 | 0x27) => (1, 1),
        (0x81, 0x01 | 0x03) => (0, 1),
        (0x81, 0x20 | 0xda) => (3, 1),
        (0x81, 0x21) => (2, 0),
        (0x81, 0x34) => return Some(NativeCallAbi::procedure(2, 1)),
        (0x81, 0x48) => (4, 0),
        (0x81, 0x66 | 0x67) => (1, 0),
        (0x81, 0x6c | 0x8c..=0x8f | 0xd8) => (2, 1),
        (0x81, 0x80) => (5, 1),
        (0x81, 0xb8) => (6, 1),
        (0x81, 0xb9) => (7, 1),
        // 1.689.1 adds both queries. Neither collides with an earlier ABI.
        (0x90, 0x3e) | (0xb0, 0xc9) => (2, 1),
        // 1.687 pushes a status at 1400D8F90. 1.653.3 at 488420 does not.
        (0x90, 0x9a) if profile == ModernFused => (3, 1),
        (0x90, 0xc1) => (3, 1),
        (0x90, 0xcf) => (4, 0),
        (0x91, 0x00) => (1, 0),
        (0x91, 0x04) => return Some(NativeCallAbi::procedure(6, 0)),
        (0x91, 0x05) => (4, 1),
        (0x91, 0x09 | 0xbc | 0xfb) => (1, 1),
        (0x91, 0x0a) => (2, 1),
        (0x91, 0xbd) => (11, 1),
        (0x91, 0xf8) => return Some(NativeCallAbi::procedure(3, 0)),
        (0x91, 0xf9 | 0xfa) => (0, 1),
        (0x92, 0x0e) => (3, 0),
        (0x92, 0x0f) => (2, 0),
        (0x92, 0x1b) => (3, 0),
        (0x92, 0x31 | 0x3d | 0x95) => (1, 1),
        (0x92, 0x94) => (2, 1),
        (0x92, 0x99) => (7, 1),
        (0xb0, 0x12 | 0x6c) => (6, 1),
        (0xb0, 0x1b) => (8, 0),
        (0xb0, 0x1e | 0x1f | 0x62 | 0x68 | 0x6a) => (3, 1),
        (0xb0, 0x2a | 0x61 | 0x66) => (1, 1),
        (0xb0, 0x60 | 0x6d) => (7, 1),
        (0xb0, 0x63 | 0x67 | 0xc5) => (2, 1),
        (0xb0, 0x6f) => (5, 1),
        (0xb0, 0xc8) => (2, 0),
        (0xb0, 0xcf) => (0, 0),
        (0xd0, id) => return logic_contract(id),
        (0xe0, 0x00 | 0x40 | 0x80) => (0, 0),
        (0xe0, 0x20) => (4, 1),
        (0xe0, 0x3f | 0x93 | 0x94 | 0xc2) => (2, 1),
        (0xe0, 0x90) if profile == ModernFused => (0, 0),
        (0xe0, 0x90 | 0x91) => (1, 1),
        (0xe0, 0x92) => (2, 1),
        (0xe0, 0x96) => (0, 0),
        (0xe0, 0xc0) => (1, 0),
        _ => return None,
    };
    Some(NativeCallAbi::direct(argc, outputs))
}

pub fn lookup_profile(profile: NativeAbiProfile, group: u8, id: u16) -> Option<NativeCallAbi> {
    // Explicitly shared extensions remain available in mixed scripts. Never
    // infer a missing 265.5 entry from the 1.622 reference table.
    extension_contract(profile, group, id).or_else(|| {
        if profile == NativeAbiProfile::WaveMaster { None } else { lookup(group, id) }
    })
}

fn logic_contract(id: u16) -> Option<NativeCallAbi> {
    let (argc, result) = match id {
        0x00 => (3, true),
        0x01 => (1, true),
        0x04 => (4, true),
        0x05 => (3, true),
        0x10 | 0x11 | 0x12 => (2, true),
        0x14 | 0x15 => (4, true),
        0x16 | 0x17 | 0x18 => (3, true),
        0x20 | 0x21 => (6, true),
        0x22 => (3, true),
        0x23 => (4, true),
        0x28 => (11, true),
        0x2c => (5, true),
        0x2d => (6, true),
        0x40 | 0x41 => (1, true),
        0x60 => (13, true),
        0x61 => (2, true),
        0x62 | 0x63 => (4, true),
        0x64 => (5, true),
        0x65 => (3, true),
        0x66 => (5, true),
        0x67 => (3, true),
        0x68 | 0x69 => (4, true),
        0x6a => (5, true),
        0x70 => (7, true),
        0x71 => (9, true),
        0x72 => (11, true),
        0x74 => (5, true),
        0x75 => (9, true),
        0x78 => (5, true),
        0x79 => (4, true),
        // sub_4787C0 pops five integers and one pointer.
        0x7a => (6, true),
        0x7b => (13, true),
        0x80 => (1, false),
        0x81 => (1, true),
        0x84 | 0x87 | 0x8c => (2, true),
        0x88 | 0x8a | 0x8d => (5, true),
        0x8e => (3, true),
        0xc0 | 0xc4 | 0xc7 => (3, true),
        0xc1 | 0xc2 => (1, true),
        0xc5 => (2, true),
        0xc6 | 0xc8 => (6, true),
        _ => return None,
    };
    Some(NativeCallAbi::direct(argc, usize::from(result)))
}

// The dispatch tables at 436968, 434F94 and 43634C in BGI 1.00 build 265.5.
// These are the normal immediate stack effects. A native procedure can
// write additional results after its handler returns.
fn lookup_wave_master_265_5(group: u8, id: u16) -> Option<NativeCallAbi> {
    let (argc, stack_outputs, installs_procedure) = match group {
        0x80 => match id {
            0x00 | 0x0c | 0x10 | 0x11 | 0x12 | 0x18 | 0x19 | 0x50 | 0x58 | 0x59
            | 0x62 | 0x64 | 0x68 | 0x6c | 0x74 | 0x90 | 0xf9 | 0xff => (1, 0, false),
            0x01 | 0x04 | 0x17 | 0x38 | 0x39 | 0x41 | 0x4c | 0x61 | 0x80 | 0x81
            | 0x91 | 0xf7 | 0xfc => (0, 1, false),
            0x02 | 0x14 | 0x1b | 0x1c | 0x20 | 0x21 | 0x3e | 0x49 | 0x79 | 0x7b
            | 0x84 | 0x85 | 0x99 | 0xa0 | 0xb1 | 0xb5 => (1, 1, false),
            0x08 => (0, 2, false),
            0x13 | 0x16 | 0x45 | 0x5f | 0x69 | 0x6a | 0x70 | 0x98 => (0, 0, false),
            0x1a | 0x32 | 0x34 | 0x35 | 0x40 | 0x7a | 0x88 | 0x95 | 0xb0 | 0xb6
            | 0xf4 | 0xf8 => (2, 1, false),
            0x30 | 0x31 | 0x3c | 0x3f | 0x89 | 0x8b | 0x9d => (3, 1, false),
            0x44 | 0xf1 => (5, 1, false),
            0x48 | 0x6b | 0x78 | 0x9c | 0xa1 => (2, 0, false),
            0x4d | 0x8a | 0xe0 => (4, 1, false),
            0x54 => (1, 0, true),
            0x5a => (0, 1, true),
            0x5c => (3, 0, true),
            0x60 | 0x82 | 0x83 | 0xe1 => (3, 0, false),
            0x94 => (12, 0, false),
            0xb4 => (2, 0, true),
            0xf0 => (7, 1, false),
            0xf2 => (11, 1, false),
            0xf3 => (8, 1, false),
            _ => return None,
        },
        0x90 => match id {
            0x00 | 0x01 | 0x02 | 0x04 | 0x08 | 0x09 | 0x0d | 0x1f | 0x40 | 0x51
            | 0x61 | 0x71 | 0x81 | 0x8c | 0x94 | 0x99 | 0x9a | 0x9c | 0xa5 | 0xd1
            | 0xde | 0xdf | 0xe1 | 0xfa | 0xfb => (1, 0, false),
            0x0a | 0x0c | 0x13 | 0x1c | 0x30 | 0x31 | 0x32 | 0x44 | 0x54 | 0x56
            | 0x64 | 0x74 | 0x76 | 0x84 | 0x8a | 0x95 | 0x96 | 0x98 | 0xa4 | 0xd4
            | 0xdc | 0xe4 | 0xe9 => (2, 0, false),
            0x10 | 0x41 | 0x9d | 0xb1 | 0xd5 | 0xd6 | 0xd8 | 0xd9 => (3, 0, false),
            0x11 | 0x65 | 0x86 | 0xe5 | 0xe8 => (4, 0, false),
            0x12 | 0xd0 | 0xfd => (1, 1, false),
            0x17 | 0x80 => (2, 1, false),
            0x18 | 0x42 | 0x8d | 0xa1 => (6, 0, false),
            0x19 => (10, 1, false),
            0x20 | 0x90 => (6, 0, true),
            0x21 => (9, 0, true),
            0x43 => (8, 0, false),
            0x50 | 0x60 | 0xdb | 0xe0 | 0xf2 | 0xfc => (0, 1, false),
            0x55 | 0x75 | 0x85 | 0x87 => (7, 0, false),
            0x70 => (3, 1, false),
            0x77 | 0x88 => (5, 0, false),
            0x8e => (1, 3, false),
            0xa0 => (8, 0, true),
            0xa2 | 0xa3 => (14, 0, true),
            0xb0 => (7, 0, true),
            0xd7 => (1, 2, false),
            0xf0 => (5, 1, false),
            0xf1 | 0xf8 => (0, 0, false),
            _ => return None,
        },
        0xa0 => match id {
            0x00 => (0, 1, false),
            0x08 | 0x09 | 0x11 | 0x18 | 0x19 => (2, 0, false),
            0x10 | 0x14 | 0x20 => (3, 0, false),
            0x24 => (3, 1, false),
            0x25 => (1, 0, false),
            _ => return None,
        },
        _ => return None,
    };
    Some(NativeCallAbi {
        argc,
        stack_outputs,
        installs_procedure,
        raw_descriptor_bit8: stack_outputs != 0 || installs_procedure,
    })
}

pub(crate) fn wave_master_call_name(group: u8, id: u16) -> Option<&'static str> {
    match (group, id) {
        (0x80, 0x11) => Some("SetInputLatchedState"),
        (0x80, 0x12) => Some("SetLeftButtonPolling"),
        (0x80, 0x13) => Some("ClearInputRecords"),
        (0x80, 0x14) => Some("SumInputDescriptorCounts"),
        (0x80, 0x1a) => Some("QueryScopedInputEvent"),
        (0x80, 0x1b) => Some("QueryInputScopeEvents"),
        (0x80, 0x1c) => Some("QueryKeyHeld"),
        (0x80, 0x31) => Some("WriteFileBytes"),
        (0x80, 0x32) => Some("DeleteFile"),
        (0x80, 0x38) => Some("ReadSettingsBlock"),
        (0x80, 0x39) => Some("WriteSettingsBlock"),
        (0x80, 0x3f) => Some("FindGameMedia"),
        (0x80, 0x45) => Some("EndCurrentThread"),
        (0x80, 0x4c) => Some("CurrentThreadId"),
        (0x80, 0x4d) => Some("ProgramInvokeCallback"),
        (0x80, 0x59) => Some("SetThreadTimer"),
        (0x80, 0x62) => Some("SetCursorIndex"),
        (0x80, 0x64) => Some("SetWindowTitle"),
        (0x80, 0x98) => Some("ClearKeyedStringLists"),
        (0x80, 0x99) => Some("CountKeyedStrings"),
        (0x80, 0x9c) => Some("AppendKeyedString"),
        (0x80, 0x9d) => Some("ReadKeyedString"),
        (0x80, 0xf1) => Some("ChooseInstallType"),
        (0x80, 0xf2) => Some("InstallLocalVolumes"),
        (0x80, 0xf7) => Some("CanCreateShortcut"),
        (0x80, 0xf8) => Some("ReadInstallPathFile"),
        (0x80, 0xf9) => Some("GetInstallMarkerDirectory"),
        (0x80, 0xfc) => Some("QueryLauncherMode"),
        (0x80, 0xff) => Some("ShowNotice"),
        (0x90, 0x19) => Some("GraphDrawBitmapText"),
        (0x90, 0x1c) => Some("GraphCreateGrayscaleBitmap"),
        (0x90, 0x1f) => Some("GraphSetUnblendColor"),
        (0x90, 0x44) => Some("GraphSetRendererOptions"),
        (0x90, 0x55) => Some("GraphConfigureSpriteSingleBitmap"),
        (0x90, 0x56) => Some("GraphReplaceSpriteBitmap"),
        (0x90, 0x70) => Some("GraphCreateMap"),
        (0x90, 0x76) => Some("GraphLoadMapData"),
        (0x90, 0x77) => Some("GraphSetMapViewport"),
        (0x90, 0x87) => Some("GraphSetWindowFont"),
        (0x90, 0x8a) => Some("GraphSetWindowLineSpacing"),
        (0x90, 0x8c) => Some("GraphClearWindowText"),
        (0x90, 0x8d) => Some("GraphBlitWindowToBitmap"),
        (0x90, 0x8e) => Some("GraphQueryWindowTextCursor"),
        (0x90, 0x9a) => Some("GraphSetCaretAtTextEnd"),
        (0xa0, 0x11) => Some("SoundControlLoadedBgm"),
        (0xa0, 0x14) => Some("SoundRampBgmVolume"),
        _ => None,
    }
}

impl NativeCallAbi {
    pub const fn returns_value(self) -> bool {
        self.stack_outputs != 0
    }
}

// 80:41's stale descriptor said one input. The original 1.622 module-chain
// dispatcher and the audited H2O/ESchool/NSM/Triple handlers all pop nothing.
const GROUP_80: [u16; 256] = [
    0x8001, 0x8100, 0x8101, 0x0000, 0x8100, 0x8101, 0x8001, 0x8002, 0x8100, 0x8100, 0x8001, 0x8100,
    0x8001, 0x8100, 0x8100, 0x8100, 0x8001, 0x8101, 0x8101, 0x8100, 0x8001, 0x8001, 0x8000, 0x8100,
    0x8001, 0x8001, 0x8101, 0x8002, 0x8101, 0x8102, 0x8101, 0x8006, 0x8101, 0x8101, 0x0000, 0x0000,
    0x8102, 0x8105, 0x8104, 0x8102, 0x8101, 0x8101, 0x8101, 0x8105, 0x8101, 0x8102, 0x0000, 0x8102,
    0x8103, 0x8105, 0x8103, 0x8102, 0x8102, 0x8102, 0x8001, 0x8001, 0x8102, 0x8101, 0x8102, 0x8106,
    0x8103, 0x8102, 0x8101, 0x8104, 0x8102, 0x8100, 0x0000, 0x0000, 0x8105, 0x8000, 0x8100, 0x8101,
    0x8002, 0x8101, 0x8003, 0x8102, 0x8104, 0x0000, 0x0000, 0x0000, 0x8001, 0x0000, 0x8001, 0x8000,
    0x8101, 0x0000, 0x0000, 0x0000, 0x8001, 0x8101, 0x8100, 0x0000, 0x8103, 0x8001, 0x8001, 0x8000,
    0x8003, 0x8100, 0x8002, 0x8001, 0x8001, 0x8000, 0x8001, 0x8001, 0x8001, 0x8000, 0x8000, 0x8002,
    0x8001, 0x8101, 0x8001, 0x8100, 0x8101, 0x8000, 0x0000, 0x0000, 0x8001, 0x0000, 0x0000, 0x0000,
    0x8002, 0x8101, 0x8102, 0x8101, 0x0000, 0x0000, 0x0000, 0x0000, 0x8100, 0x8100, 0x8003, 0x8003,
    0x8101, 0x8101, 0x0000, 0x0000, 0x8102, 0x8103, 0x8104, 0x8103, 0x0000, 0x0000, 0x0000, 0x0000,
    0x8001, 0x8100, 0x0000, 0x0000, 0x800D, 0x8102, 0x8001, 0x8102, 0x8103, 0x8101, 0x8102, 0x0000,
    0x8102, 0x8103, 0x8103, 0x0000, 0x8101, 0x8002, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x8102, 0x8102, 0x0000, 0x0000, 0x8103, 0x0000, 0x0000, 0x8101, 0x8102, 0x8101, 0x0000, 0x0000,
    0x8102, 0x8101, 0x8102, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x8103, 0x8102, 0x0000, 0x0000, 0x8104, 0x8102, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x8103, 0x8102, 0x8101, 0x8103, 0x8102, 0x8104, 0x0000, 0x0000, 0x0000,
    0x8000, 0x8101, 0x8103, 0x8102, 0x8102, 0x8103, 0x8103, 0x0000, 0x8104, 0x8003, 0x8103, 0x8101,
    0x0000, 0x0000, 0x0000, 0x0000, 0x8001, 0x8102, 0x8001, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x8108, 0x8106, 0x810E, 0x8108, 0x8102, 0x8102, 0x8004, 0x8103, 0x8103, 0x8102, 0x8102, 0x8001,
    0x8105, 0x8100, 0x8100, 0x0000,
];

// 0x81:0x21 and 0x81:0xDA have descriptor words in the executable but a
// null handler pointer in the dispatch table (0x503F00), so they are not
// registered calls.
const GROUP_81: [u16; 256] = [
    0x0000, 0x0000, 0x0000, 0x0000, 0x8101, 0x0000, 0x0000, 0x8102, 0x8001, 0x8001, 0x8101, 0x8003,
    0x8002, 0x8002, 0x8001, 0x8100, 0x8102, 0x8001, 0x0000, 0x0000, 0x8001, 0x0000, 0x8102, 0x8104,
    0x8101, 0x8101, 0x0000, 0x8102, 0x0000, 0x8102, 0x8101, 0x8001, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x8103, 0x8102, 0x8104, 0x8103, 0x8104, 0x8104, 0x0000, 0x8101,
    0x8105, 0x8104, 0x8104, 0x0000, 0x0000, 0x8102, 0x8101, 0x8102, 0x8107, 0x8103, 0x8103, 0x8104,
    0x8101, 0x8102, 0x8102, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x8104, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x8103, 0x8100, 0x8101, 0x8101, 0x8002, 0x8001, 0x0000, 0x0000, 0x8101, 0x8001, 0x8001, 0x8101,
    0x0000, 0x8100, 0x8100, 0x8101, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x8102, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x8102, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x8102, 0x8101, 0x8105, 0x8102, 0x8104, 0x8103, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x8107, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x8003, 0x8003, 0x0000, 0x8101, 0x8101, 0x0000, 0x0000,
    0x0000, 0x0000, 0x810D, 0x0000, 0x0000, 0x0000, 0x0000, 0x8104, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000,
];

const GROUP_90: [u16; 256] = [
    0x8001, 0x8001, 0x8001, 0x8001, 0x8001, 0x8002, 0x8002, 0x8001, 0x8001, 0x8001, 0x8002, 0x8001,
    0x8002, 0x8001, 0x8005, 0x8001, 0x8103, 0x8004, 0x8101, 0x8002, 0x8005, 0x8004, 0x8102, 0x8102,
    0x8006, 0x8007, 0x8006, 0x8004, 0x800A, 0x8004, 0x8008, 0x8006, 0x8006, 0x8009, 0x8007, 0x800A,
    0x800C, 0x0000, 0x0000, 0x0000, 0x800C, 0x800C, 0x0000, 0x0000, 0x8009, 0x0000, 0x0000, 0x0000,
    0x8002, 0x8002, 0x8002, 0x8003, 0x8002, 0x8002, 0x8003, 0x8003, 0x8004, 0x8002, 0x8002, 0x0000,
    0x8002, 0x8101, 0x0000, 0x8001, 0x8001, 0x8003, 0x8006, 0x8009, 0x8003, 0x8005, 0x8003, 0x8005,
    0x8005, 0x8003, 0x8005, 0x0000, 0x8002, 0x8100, 0x0000, 0x0000, 0x8100, 0x8001, 0x0000, 0x8005,
    0x8002, 0x8002, 0x8007, 0x8002, 0x8009, 0x800D, 0x800A, 0x800A, 0x8011, 0x8014, 0x0000, 0x0000,
    0x8100, 0x8001, 0x0000, 0x0000, 0x8002, 0x8004, 0x8007, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x8100, 0x8001, 0x0000, 0x0000, 0x8002, 0x8007, 0x8005, 0x0000,
    0x8004, 0x8006, 0x8002, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x8102, 0x8001, 0x8002, 0x8002,
    0x8002, 0x8007, 0x8004, 0x8002, 0x8005, 0x8102, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x8006, 0x8002, 0x8001, 0x0000, 0x8001, 0x8002, 0x8002, 0x8002, 0x8002, 0x8001, 0x8003, 0x8002,
    0x8001, 0x8003, 0x8002, 0x8001, 0x8008, 0x8006, 0x800E, 0x800E, 0x8002, 0x8001, 0x8004, 0x8002,
    0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x8001, 0x8007, 0x8007, 0x0000, 0x0000,
    0x8003, 0x8003, 0x8102, 0x8102, 0x8101, 0x8101, 0x8102, 0x0000, 0x8102, 0x8102, 0x8102, 0x8102,
    0x8003, 0x0000, 0x8003, 0x8002, 0x8103, 0x8104, 0x8104, 0x8104, 0x8012, 0x0000, 0x8002, 0x0000,
    0x8002, 0x8008, 0x8005, 0x0000, 0x8101, 0x8001, 0x0000, 0x0000, 0x8002, 0x8003, 0x8003, 0x8101,
    0x8003, 0x8003, 0x8101, 0x8100, 0x8002, 0x8101, 0x8001, 0x8001, 0x8100, 0x8001, 0x0000, 0x0000,
    0x8002, 0x8004, 0x0000, 0x0000, 0x8004, 0x8002, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x8105, 0x8000, 0x8100, 0x8001, 0x8104, 0x8101, 0x8103, 0x8102, 0x8000, 0x0000, 0x8001, 0x8001,
    0x8100, 0x8101, 0x0000, 0x0000,
];

const GROUP_91: [u16; 256] = [
    0x0000, 0x0000, 0x0000, 0x8104, 0x0000, 0x0000, 0x8002, 0x0000, 0x0000, 0x0000, 0x0000, 0x8001,
    0x8101, 0x8001, 0x8005, 0x8006, 0x8005, 0x8002, 0x8006, 0x8005, 0x8005, 0x8005, 0x8007, 0x8006,
    0x800B, 0x800B, 0x8003, 0x8005, 0x8005, 0x8005, 0x8004, 0x8002, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x8002, 0x0000, 0x8004, 0x0000, 0x0000, 0x8004, 0x8004, 0x8003, 0x0000, 0x0000, 0x0000,
    0x0000, 0x8002, 0x8004, 0x8002, 0x8009, 0x8001, 0x8002, 0x8003, 0x8002, 0x8002, 0x8004, 0x8005,
    0x8003, 0x8003, 0x8004, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x8102, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x8100, 0x8001, 0x0000, 0x0000, 0x8002, 0x8006, 0x8004, 0x8006, 0x8009, 0x8003, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x8106, 0x8001, 0x0000, 0x8103, 0x8002, 0x8006, 0x8006, 0x0000,
    0x8007, 0x8004, 0x8004, 0x8006, 0x8003, 0x8004, 0x8104, 0x8104, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x8007, 0x8002, 0x8002, 0x8002, 0x8003, 0x8101, 0x8101, 0x0000,
    0x800A, 0x8005, 0x800B, 0x8006, 0x8002, 0x8102, 0x8101, 0x8005, 0x8006, 0x8101, 0x8002, 0x8107,
    0x810E, 0x810F, 0x8102, 0x8002, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x8101, 0x0000, 0x8102, 0x8104, 0x0000, 0x0000, 0x0000, 0x8002,
    0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x8100, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x8104, 0x8102, 0x8101, 0x8102, 0x8105, 0x8101, 0x8101, 0x8102, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000,
];

const GROUP_92: [u16; 256] = [
    0x8005, 0x8007, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x8005, 0x8002, 0x8103, 0x8103, 0x8102, 0x8000, 0x8102, 0x8104,
    0x8002, 0x8101, 0x8006, 0x0000, 0x810A, 0x810B, 0x8109, 0x8102, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x8002, 0x8006, 0x8002, 0x0000, 0x8002, 0x8006, 0x8001, 0x0000,
    0x800F, 0x800B, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x8007, 0x8006, 0x0000, 0x0000, 0x8002,
    0x8115, 0x8105, 0x8101, 0x8001, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x8106, 0x8105, 0x8105, 0x0000, 0x8102, 0x8102, 0x8102, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000,
];

const GROUP_A0: [u16; 256] = [
    0x8100, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x8002, 0x8002, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x8003, 0x8005, 0x8007, 0x0000, 0x8002, 0x8102, 0x8003, 0x8002,
    0x8002, 0x8002, 0x0000, 0x0000, 0x8002, 0x0000, 0x0000, 0x0000, 0x8103, 0x8105, 0x8001, 0x8105,
    0x8103, 0x8001, 0x8002, 0x8106, 0x8105, 0x0000, 0x0000, 0x0000, 0x8002, 0x0000, 0x0000, 0x8101,
    0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x8000, 0x8000, 0x0000, 0x0000,
    0x8102, 0x8000, 0x8101, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x8101, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000,
];

const GROUP_B0: [u16; 256] = [
    0x8003, 0x0000, 0x8100, 0x8102, 0x8003, 0x8001, 0x8100, 0x0000, 0x8107, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x8105, 0x8001, 0x0000, 0x0000, 0x8002, 0x8002, 0x8003, 0x8101,
    0x8002, 0x8006, 0x810A, 0x0000, 0x8002, 0x0000, 0x0000, 0x0000, 0x8008, 0x8100, 0x8101, 0x8100,
    0x8001, 0x8001, 0x8001, 0x8101, 0x8001, 0x8001, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x8001, 0x8102, 0x8103, 0x8001,
    0x8104, 0x8109, 0x8105, 0x810C, 0x0000, 0x0000, 0x0000, 0x0000, 0x8104, 0x0000, 0x0000, 0x8106,
    0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x8103, 0x8101, 0x8102, 0x8102, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x8101, 0x8102, 0x8101, 0x8102, 0x8101, 0x0000, 0x8102, 0x8002, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x8003, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000,
];

const GROUP_C0: [u16; 256] = [
    0x8102, 0x8001, 0x0000, 0x0000, 0x8002, 0x8006, 0x8004, 0x0000, 0x8001, 0x8002, 0x8002, 0x800A,
    0x8002, 0x8002, 0x0000, 0x8001, 0x800C, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x8007, 0x0000, 0x8008, 0x8003, 0x0000, 0x0000, 0x0000, 0x8001, 0x8004, 0x0000, 0x0000, 0x0000,
    0x8002, 0x800B, 0x0000, 0x0000, 0x8004, 0x8010, 0x0000, 0x0000, 0x8002, 0x8012, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x8102, 0x8001, 0x8002, 0x8002, 0x8002, 0x8006, 0x8007, 0x8002,
    0x8002, 0x8002, 0x8002, 0x8002, 0x8004, 0x8004, 0x8002, 0x8002, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x8100, 0x8101, 0x8104, 0x8103, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x8105, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000,
];

pub fn lookup(group: u8, id: u16) -> Option<NativeCallAbi> {
    let table = match group {
        0x80 => &GROUP_80,
        0x81 => &GROUP_81,
        0x90 => &GROUP_90,
        0x91 => &GROUP_91,
        0x92 => &GROUP_92,
        0xA0 => &GROUP_A0,
        0xB0 => &GROUP_B0,
        0xC0 => &GROUP_C0,
        _ => return None,
    };
    let packed = *table.get(id as usize)?;
    if packed & 0x8000 == 0 {
        return None;
    }
    let raw_descriptor_bit8 = packed & 0x0100 != 0;
    let procedure = installs_procedure(group, id);
    let stack_outputs = if (group, id) == (0x80, 0x5A) {
        // sub_489160 pushes `(remaining_time != 0)` immediately even though a
        // positive value also installs CProcWaitTiming.
        1
    } else if procedure {
        0
    } else {
        match (group, id) {
            // Native handlers that call the BP operand push helper more than
            // once on their successful path.
            (0x80, 0x08) | (0x80, 0x0D) | (0x90, 0xD7) | (0xB0, 0x17) => 2,
            (0x80, 0x80) | (0x91, 0x8D) => 3,
            _ => usize::from(raw_descriptor_bit8),
        }
    };
    Some(NativeCallAbi {
        argc: (packed & 0x00FF) as usize,
        stack_outputs,
        installs_procedure: procedure,
        raw_descriptor_bit8,
    })
}

pub fn generic_name(group: u8, id: u16) -> Option<&'static str> {
    lookup(group, id)?;
    Some(match group {
        0x80 | 0x81 => "NativeSystemCall",
        0x90..=0x92 => "NativeGraphCall",
        0xA0 => "NativeSoundCall",
        0xB0 | 0xC0 => "NativeUserCall",
        _ => return None,
    })
}

pub fn installs_procedure(group: u8, id: u16) -> bool {
    matches!(
        (group, id),
        (0x81, 0x30)
            | (0x81, 0xF2)
            | (0x80, 0x54)
            | (0x80, 0x5A)
            | (0x80, 0x5C)
            | (0x80, 0xB4)
            | (0x80, 0xC0)
            | (0x80, 0xC4)
            | (0x80, 0xCF)
            | (0xA0, 0x20)
            | (0xA0, 0x21)
            | (0xA0, 0x23)
            | (0xA0, 0x27)
            | (0xA0, 0x28)
            | (0x92, 0x14)
            | (0x92, 0xF1)
            | (0x90, 0x10)
            | (0x90, 0xF4)
            | (0x91, 0x90)
            | (0x91, 0x92)
            | (0xB0, 0x08)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wave_master_265_5_matches_the_audited_tables() {
        use std::collections::BTreeSet;
        let ledger = include_str!("../../../../src/adr/wave-master-265-5-abi-audit.csv");
        let mut registered = BTreeSet::new();
        for row in ledger.lines().skip(1) {
            // The free-form notes after the descriptor fields may contain commas.
            let fields: Vec<_> = row.splitn(10, ',').collect();
            let (g, id) = fields[0].split_once(':').unwrap();
            let group = u8::from_str_radix(g, 16).unwrap();
            let id = u16::from_str_radix(id, 16).unwrap();
            assert!(registered.insert((group, id)));
            let call = lookup_wave_master_265_5(group, id).unwrap();
            let expected = (fields[3].parse().unwrap(), fields[4].parse().unwrap(), !fields[8].is_empty());
            assert_eq!((call.argc, call.stack_outputs, call.installs_procedure), expected, "{}", fields[0]);
            assert_eq!(lookup_profile(NativeAbiProfile::WaveMaster, group, id), Some(call));
        }
        assert_eq!(registered.len(), 205);
        for group in [0x80, 0x90, 0xa0] {
            for id in 0..=255 {
                assert_eq!(lookup_wave_master_265_5(group, id).is_some(), registered.contains(&(group, id)));
            }
        }
    }

    #[test]
    fn wave_master_keeps_individual_overrides_and_shared_extensions() {
        let mut abi = NativeAbi::from(NativeAbiProfile::WaveMaster);
        assert_eq!(abi.call_name_override(0x80, 0x14), Some("SumInputDescriptorCounts"));
        assert_eq!(abi.lookup(0x90, 0x1c), Some(NativeCallAbi::direct(2, 0)));
        assert_eq!(abi.lookup(0x91, 0xfa), Some(NativeCallAbi::direct(0, 1)));
        assert!(lookup(0x80, 0x05).is_some());
        assert!(abi.lookup(0x80, 0x05).is_none());
        assert_eq!(abi.arg_count(0x80, 0x05), None);
        abi.variants.scale_bitmap_1c = true;
        assert_eq!(abi.lookup(0x90, 0x1c), Some(NativeCallAbi::direct(5, 0)));
        assert_eq!(abi.call_name_override(0x90, 0x1c), Some("GraphScaleBitmap"));
    }

    #[test]
    fn wave_master_ii_preserves_the_297_25_operand_stack() {
        use NativeAbiProfile::*;
        for (group, id, args, outputs) in [
            (0x80, 0x80, 0, 1), (0x80, 0xfc, 0, 1), (0x80, 0x7c, 8, 0),
            (0x90, 0x17, 2, 1), (0x90, 0x44, 2, 0), (0x90, 0xa6, 2, 0),
            (0xa0, 0x11, 2, 0), (0xa0, 0x21, 1, 0), (0xb0, 0x08, 1, 2),
        ] {
            let call = lookup_profile(WaveMaster2, group, id).unwrap();
            assert_eq!((call.argc, call.stack_outputs), (args, outputs), "{group:X}:{id:X}");
            assert!(WaveMaster2.call_name_override(group, id).is_some());
        }
        assert_eq!(lookup_profile(Tayutama, 0x80, 0x80).unwrap().stack_outputs, 3);
        assert_eq!(lookup_profile(Tayutama, 0x90, 0x44).unwrap().argc, 3);
    }

    #[test]
    fn shared_extensions_preserve_stack_and_procedure_contracts() {
        use NativeAbiProfile::*;
        for p in [Tayutama, WaveMaster, Legacy163, Amachoco, Anipani, HaremKingdom, HoukagoFd, Modern, ModernFused] {
            for (group, id, argc, outputs, procedure) in [
                (0x81, 0x34, 2, 1, true),
                (0x91, 0x04, 6, 0, true),
                (0x91, 0xf8, 3, 0, true),
                (0x91, 0xf9, 0, 1, false),
                (0x91, 0xfa, 0, 1, false),
                (0x92, 0x94, 2, 1, false),
                (0xb0, 0x60, 7, 1, false),
                (0xd0, 0x7b, 13, 1, false),
                (0xd0, 0xc8, 6, 1, false),
                (0xe0, 0x20, 4, 1, false),
            ] {
                let call = lookup_profile(p, group, id).unwrap();
                assert_eq!((call.argc, call.stack_outputs, call.installs_procedure),
                           (argc, outputs, procedure), "{p:?} {group:02x}:{id:02x}");
            }
            assert_eq!(lookup_profile(p, 0x80, 0x4c).unwrap().argc, if p == WaveMaster { 0 } else { 4 });
            assert_eq!(lookup_profile(p, 0x80, 0xee).unwrap().argc, if matches!(p, Anipani | ModernFused) { 6 } else { 0 });
            assert_eq!(lookup_profile(p, 0xe0, 0x90).unwrap().argc, usize::from(p != ModernFused));
            assert_eq!(lookup_profile(p, 0x7f, 0x88).is_some(), p == ModernFused);
            assert!(lookup_profile(p, 0xd0, 0xc3).is_none());
        }
    }

    #[test]
    fn profile_free_stack_analysis_uses_shared_call_contracts() {
        use crate::script::calls::{known_call_arg_count, known_call_returns_value, known_call_stack_output_count};
        for (group, id, args, outputs) in [
            (0x90, 0x3e, 2, 1),
            (0xb0, 0xc9, 2, 1),
            (0x91, 0xf8, 3, 0),
            (0x91, 0xfa, 0, 1),
            (0x92, 0x94, 2, 1),
            (0xb0, 0xc5, 2, 1),
        ] {
            assert_eq!(known_call_arg_count(group, id), Some(args));
            assert_eq!(known_call_stack_output_count(group, id), outputs);
            assert_eq!(known_call_returns_value(group, id), outputs != 0);
        }
    }

    #[test]
    fn instruction_evidence_only_changes_the_observed_selectors() {
        let mut abi = NativeAbi::from(NativeAbiProfile::ModernFused);
        abi.variants.system_ee_result = true;
        abi.variants.caret_without_status = true;
        assert_eq!(abi.lookup(0x80, 0xee), Some(NativeCallAbi::direct(0, 1)));
        assert_eq!(abi.lookup(0x80, 0xef), Some(NativeCallAbi::direct(1, 0)));
        assert_eq!(abi.lookup(0x90, 0x9a), Some(NativeCallAbi::direct(3, 0)));
        assert_eq!(abi.lookup(0x7f, 0x80), Some(NativeCallAbi::direct(2, 1)));
        assert_eq!(abi.lookup(0x80, 0xec), Some(NativeCallAbi::direct(2, 1)));
    }

    #[test]
    fn mixed_handler_evidence_stays_local_to_the_game_and_selector() {
        let original = NativeAbi::from(NativeAbiProfile::Modern);
        let mut mixed = original;
        let mut observed = InstructionVariants::default();
        observed.scale_bitmap_1c = true;
        observed.snow_bitmap_14 = true;
        mixed.variants.merge(observed);
        assert_eq!(mixed.arg_count(0x90, 0x1c), Some(5));
        assert_eq!(original.arg_count(0x90, 0x1c), Some(10));
        assert_eq!(mixed.arg_count(0xc0, 0x14), Some(2));
        for (group, id) in [(0x80, 0x1c), (0x90, 0x56), (0x91, 0x98), (0xc0, 0x10), (0xc0, 0x15)] {
            assert_eq!(mixed.lookup(group, id), original.lookup(group, id));
            assert_eq!(mixed.call_name_override(group, id), original.call_name_override(group, id));
        }
    }

    #[test]
    fn presets_preserve_every_dispatch_slot() {
        use NativeAbiProfile::*;
        for preset in [Tayutama, WaveMaster, Legacy163, Amachoco, Anipani, HoukagoFd, HaremKingdom, Modern, ModernFused] {
            let abi = NativeAbi::from(preset);
            for group in [0x7f, 0x80, 0x81, 0x90, 0x91, 0x92, 0xa0, 0xb0, 0xc0, 0xd0, 0xe0] {
                for id in 0..=255 {
                    assert_eq!(abi.lookup(group, id), lookup_profile(preset, group, id));
                }
            }
        }
    }

    #[test]
    fn mixed_tables_do_not_enable_fused_bp_or_change_adjacent_groups() {
        use NativeAbiProfile::*;
        let abi = NativeAbi {
            bp: Tayutama,
            system: ModernFused,
            graph90: WaveMaster,
            graph91: Anipani,
            text: HoukagoFd,
            sound: Modern,
            user: HaremKingdom,
            logic: Anipani,
            debug: ModernFused,
            ..Default::default()
        };
        for (group, table) in [
            (0x7f, Tayutama), (0x80, ModernFused), (0x81, ModernFused),
            (0x90, WaveMaster), (0x91, Anipani), (0x92, HoukagoFd),
            (0xa0, Modern), (0xb0, HaremKingdom), (0xc0, HaremKingdom),
            (0xd0, Anipani), (0xe0, ModernFused),
        ] {
            assert_eq!(abi.for_group(group), table);
            for id in 0..=255 {
                assert_eq!(abi.lookup(group, id), lookup_profile(table, group, id));
            }
        }
        assert!(abi.lookup(0x7f, 0x88).is_none());
        assert!(abi.lookup(0x81, 0x34).unwrap().installs_procedure);
        assert_eq!(abi.arg_count(0x90, 0x87), Some(7));
        assert_eq!(abi.arg_count(0x91, 0x0a), Some(2));
        assert_eq!(abi.arg_count(0x92, 0x95), Some(1));
    }

    #[test]
    fn contains_every_recovered_native_handler() {
        let count = [0x80, 0x81, 0x90, 0x91, 0x92, 0xA0, 0xB0, 0xC0]
            .into_iter()
            .flat_map(|group| (0..=255).map(move |id| (group, id)))
            .filter(|&(group, id)| lookup(group, id).is_some())
            .count();
        // 695 handler pointers in the eight dispatch tables; 0x81:0x21 and
        // 0x81:0xDA have descriptors but null handlers.
        assert_eq!(count, 695);
    }

    #[test]
    fn preserves_alias_based_argument_reads() {
        assert_eq!(lookup(0x80, 0x60).unwrap().argc, 3);
        assert_eq!(lookup(0x92, 0x97).unwrap().argc, 7);
        assert_eq!(lookup(0x80, 0x41).unwrap().argc, 0);
    }

    #[test]
    fn module_release_and_caret_results_follow_native_profiles() {
        for profile in [NativeAbiProfile::Tayutama, NativeAbiProfile::Amachoco,
            NativeAbiProfile::Anipani, NativeAbiProfile::HoukagoFd,
            NativeAbiProfile::Modern, NativeAbiProfile::ModernFused] {
            let release = lookup_profile(profile, 0x80, 0x41).unwrap();
            assert_eq!((release.argc, release.stack_outputs), (0, 1));
            let caret = lookup_profile(profile, 0x90, 0x9a).unwrap();
            assert_eq!(caret.argc, 3);
            assert_eq!(caret.stack_outputs, usize::from(profile == NativeAbiProfile::ModernFused));
        }
    }

    #[test]
    fn modern_profiles_support_text_line_height_record() {
        for profile in [
            NativeAbiProfile::Modern,
            NativeAbiProfile::ModernFused,
            NativeAbiProfile::HaremKingdom,
        ] {
            assert!(profile.supports_text_line_height_record());
            let abi = lookup_profile(profile, 0x92, 0x94).unwrap();
            assert_eq!((abi.argc, abi.stack_outputs), (2, 1));
            assert!(abi.raw_descriptor_bit8);
        }
        assert!(!NativeAbiProfile::Tayutama.supports_text_line_height_record());
    }

    #[test]
    fn distinguishes_procedure_installation_from_stack_results() {
        assert!(!lookup(0x80, 0x5c).unwrap().returns_value());
        assert_eq!(lookup(0x80, 0x5c).unwrap().stack_outputs, 0);
        assert!(lookup(0x80, 0x5c).unwrap().installs_procedure);
        assert_eq!(lookup(0x80, 0x5a).unwrap().stack_outputs, 1);
        assert!(lookup(0x80, 0x5a).unwrap().installs_procedure);
        assert!(installs_procedure(0x80, 0x5c));
        assert!(!installs_procedure(0x90, 0x12));
    }

    #[test]
    fn input_master_gate_write_has_no_immediate_output() {
        let abi = lookup(0x80, 0x14).unwrap();
        assert_eq!(abi.argc, 1);
        assert_eq!(abi.stack_outputs, 0);
        assert!(!abi.installs_procedure);
    }
}
