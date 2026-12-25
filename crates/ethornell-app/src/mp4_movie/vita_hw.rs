//! Hardware-accelerated H.264/AVC decoding for PlayStation Vita via SceVideodec.
//!
//! SceVideodec exposes a single process-wide hardware AVC decoder instance
//! (`SCE_VIDEODEC_TYPE_HW_AVCDEC`). This module owns an exclusive process lease,
//! allocates the kernel-contiguous memory blocks required by the hardware block,
//! and decodes Annex-B access units directly into RGBA8888 frames. Any setup or
//! initial-frame decode failure returns an error so `mp4_movie` can fall back to
//! software `rust_h264` decoding.

use std::ffi::{CStr, c_int};
use std::mem::{size_of, zeroed};
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};

use ethornell_vm::image::DecodedImage;
use vitasdk_sys::{
    SCE_AVCDEC_PIXELFORMAT_RGBA8888, SCE_KERNEL_MEMBLOCK_TYPE_USER_CDRAM_RW,
    SCE_KERNEL_MEMBLOCK_TYPE_USER_MAIN_PHYCONT_NC_RW, SCE_SYSMODULE_AVCDEC,
    SCE_VIDEODEC_TYPE_HW_AVCDEC, SceAvcdecArrayPicture, SceAvcdecAu, SceAvcdecBuf, SceAvcdecCtrl,
    SceAvcdecDecoderInfo, SceAvcdecPicture, SceAvcdecQueryDecoderInfo,
    SceVideodecQueryInitInfoHwAvcdec, SceVideodecTimeStamp, sceAvcdecCreateDecoder,
    sceAvcdecDecode, sceAvcdecDeleteDecoder, sceAvcdecQueryDecoderMemSize,
    sceKernelAllocMemBlock, sceKernelFreeMemBlock, sceKernelGetMemBlockBase,
    sceSysmoduleIsLoaded, sceSysmoduleLoadModule, sceVideodecInitLibrary, sceVideodecTermLibrary,
};

// Exported by `libSceVideodec_stub.a` in VitaSDK, though omitted from
// `psp2/videodec.h` (and therefore from `vitasdk-sys`).
unsafe extern "C" {
    fn sceAvcdecDecodeFlush(decoder: *const SceAvcdecCtrl) -> c_int;
    fn sceAvcdecDecodeStop(
        decoder: *const SceAvcdecCtrl,
        array_picture: *mut SceAvcdecArrayPicture,
    ) -> c_int;
}

const PHYCONT_ALIGN: usize = 1024 * 1024;
const CDRAM_ALIGN: usize = 256 * 1024;
const INITIAL_ES_BYTES: usize = 1024 * 1024;
const MAX_ES_BYTES: usize = 4 * 1024 * 1024;
const MAX_DRAIN_FRAMES: usize = 32;

static HW_DECODER_LEASED: AtomicBool = AtomicBool::new(false);

struct HwLease;

impl HwLease {
    fn acquire() -> Option<Self> {
        HW_DECODER_LEASED
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| Self)
    }
}

impl Drop for HwLease {
    fn drop(&mut self) {
        HW_DECODER_LEASED.store(false, Ordering::Release);
    }
}

struct VitaMemBlock {
    uid: i32,
    ptr: *mut u8,
    size: usize,
}

impl VitaMemBlock {
    fn alloc_with_type(name: &CStr, mem_type: u32, min_bytes: usize, align: usize) -> Option<Self> {
        let aligned = align_up(min_bytes.max(align), align)?;
        let size_u32 = u32::try_from(aligned).ok()?;
        let uid = unsafe { sceKernelAllocMemBlock(name.as_ptr(), mem_type, size_u32, ptr::null_mut()) };
        if uid < 0 {
            return None;
        }
        let mut base = ptr::null_mut();
        if unsafe { sceKernelGetMemBlockBase(uid, &mut base) } < 0 || base.is_null() {
            unsafe {
                sceKernelFreeMemBlock(uid);
            }
            return None;
        }
        Some(Self {
            uid,
            ptr: base.cast(),
            size: aligned,
        })
    }

    fn alloc_phycont_or_cdram(name: &CStr, min_bytes: usize) -> Option<Self> {
        Self::alloc_with_type(
            name,
            SCE_KERNEL_MEMBLOCK_TYPE_USER_MAIN_PHYCONT_NC_RW,
            min_bytes,
            PHYCONT_ALIGN,
        )
        .or_else(|| {
            Self::alloc_with_type(
                name,
                SCE_KERNEL_MEMBLOCK_TYPE_USER_CDRAM_RW,
                min_bytes,
                CDRAM_ALIGN,
            )
        })
    }
}

impl Drop for VitaMemBlock {
    fn drop(&mut self) {
        unsafe {
            sceKernelFreeMemBlock(self.uid);
        }
    }
}

fn align_up(value: usize, align: usize) -> Option<usize> {
    let mask = align.checked_sub(1)?;
    value.checked_add(mask).map(|v| v & !mask)
}

pub(super) struct HwOutput {
    pub(super) tag: Option<u32>,
    pub(super) image: DecodedImage,
}

pub(super) struct VitaH264Decoder {
    ctrl: SceAvcdecCtrl,
    width: u32,
    height: u32,
    aligned_w: u32,
    aligned_h: u32,
    decoder_created: bool,
    library_inited: bool,
    // Declared after the flags and dropped only after `Drop::drop` tears down
    // the hardware decoder and library.
    _frame_buf: VitaMemBlock,
    pic_buf: VitaMemBlock,
    es_buf: VitaMemBlock,
    _lease: HwLease,
}

// SAFETY: `VitaH264Decoder` has exclusive ownership of its `SceAvcdecCtrl`,
// kernel memory blocks, and global hardware lease. All calls happen sequentially
// on whichever thread currently owns `&mut VitaH264Decoder`.
unsafe impl Send for VitaH264Decoder {}

impl VitaH264Decoder {
    pub(super) fn new(width: u32, height: u32, ref_frames: u32) -> Result<Self, String> {
        let lease = HwLease::acquire()
            .ok_or_else(|| "PS Vita SceVideodec hardware decoder is already in use".to_string())?;

        let aligned_w = (width.checked_add(15).ok_or("width overflow")?) & !15;
        let aligned_h = (height.checked_add(15).ok_or("height overflow")?) & !15;

        unsafe {
            if sceSysmoduleIsLoaded(SCE_SYSMODULE_AVCDEC) != 0 {
                let _ = sceSysmoduleLoadModule(SCE_SYSMODULE_AVCDEC);
            }
        }

        let init_info = SceVideodecQueryInitInfoHwAvcdec {
            size: size_of::<SceVideodecQueryInitInfoHwAvcdec>() as u32,
            horizontal: aligned_w,
            vertical: aligned_h,
            numOfRefFrames: ref_frames,
            numOfStreams: 1,
        };
        let rc = unsafe { sceVideodecInitLibrary(SCE_VIDEODEC_TYPE_HW_AVCDEC, &init_info) };
        if rc < 0 {
            return Err(format!(
                "sceVideodecInitLibrary({aligned_w}x{aligned_h}, refs={ref_frames}) failed: {rc:#x}"
            ));
        }

        // Guard to guarantee `sceVideodecTermLibrary` runs on any early error.
        struct LibGuard(bool);
        impl Drop for LibGuard {
            fn drop(&mut self) {
                if self.0 {
                    unsafe {
                        sceVideodecTermLibrary(SCE_VIDEODEC_TYPE_HW_AVCDEC);
                    }
                }
            }
        }
        let mut lib_guard = LibGuard(true);

        let query = SceAvcdecQueryDecoderInfo {
            horizontal: aligned_w,
            vertical: aligned_h,
            numOfRefFrames: ref_frames,
        };
        let mut dec_info = SceAvcdecDecoderInfo { frameMemSize: 0 };
        let rc = unsafe {
            sceAvcdecQueryDecoderMemSize(SCE_VIDEODEC_TYPE_HW_AVCDEC, &query, &mut dec_info)
        };
        if rc < 0 || dec_info.frameMemSize == 0 {
            return Err(format!(
                "sceAvcdecQueryDecoderMemSize failed: rc={rc:#x} size={}",
                dec_info.frameMemSize
            ));
        }

        let frame_buf =
            VitaMemBlock::alloc_phycont_or_cdram(c"ethornell-avcdec", dec_info.frameMemSize as usize)
                .ok_or_else(|| {
                    format!(
                        "failed to allocate {} bytes for SceVideodec frame buffer",
                        dec_info.frameMemSize
                    )
                })?;

        let pic_bytes = (aligned_w as usize)
            .checked_mul(aligned_h as usize)
            .and_then(|px| px.checked_mul(4))
            .ok_or_else(|| "output picture size overflow".to_string())?;
        let pic_buf = VitaMemBlock::alloc_phycont_or_cdram(c"ethornell-avcpic", pic_bytes)
            .ok_or_else(|| {
                format!("failed to allocate {pic_bytes} bytes for SceVideodec RGBA output")
            })?;

        let es_buf = VitaMemBlock::alloc_phycont_or_cdram(c"ethornell-avces", INITIAL_ES_BYTES)
            .ok_or_else(|| {
                format!("failed to allocate {INITIAL_ES_BYTES} bytes for SceVideodec ES buffer")
            })?;

        let mut ctrl = SceAvcdecCtrl {
            handle: 0,
            frameBuf: SceAvcdecBuf {
                pBuf: frame_buf.ptr.cast(),
                size: frame_buf.size as u32,
            },
        };
        let rc = unsafe {
            sceAvcdecCreateDecoder(SCE_VIDEODEC_TYPE_HW_AVCDEC, &mut ctrl, &query)
        };
        if rc < 0 {
            return Err(format!(
                "sceAvcdecCreateDecoder({aligned_w}x{aligned_h}, refs={ref_frames}) failed: {rc:#x}"
            ));
        }

        lib_guard.0 = false;
        Ok(Self {
            ctrl,
            width,
            height,
            aligned_w,
            aligned_h,
            decoder_created: true,
            library_inited: true,
            _frame_buf: frame_buf,
            pic_buf,
            es_buf,
            _lease: lease,
        })
    }

    pub(super) fn decode_au(
        &mut self,
        annex_b: &[u8],
        tag: u32,
        csc_coefficient: u8,
    ) -> Result<Option<HwOutput>, String> {
        if annex_b.is_empty() {
            return Ok(None);
        }
        if annex_b.len() > MAX_ES_BYTES {
            return Err(format!(
                "H.264 access unit ({} bytes) exceeds Vita ES buffer limit ({MAX_ES_BYTES})",
                annex_b.len()
            ));
        }
        if annex_b.len() > self.es_buf.size {
            self.es_buf =
                VitaMemBlock::alloc_phycont_or_cdram(c"ethornell-avces", annex_b.len())
                    .ok_or_else(|| {
                        format!(
                            "failed to grow Vita ES buffer to {} bytes",
                            annex_b.len()
                        )
                    })?;
        }
        unsafe {
            ptr::copy_nonoverlapping(annex_b.as_ptr(), self.es_buf.ptr, annex_b.len());
        }

        let au = SceAvcdecAu {
            pts: SceVideodecTimeStamp {
                upper: if tag == u32::MAX { u32::MAX } else { 0 },
                lower: tag,
            },
            dts: SceVideodecTimeStamp {
                upper: u32::MAX,
                lower: u32::MAX,
            },
            es: SceAvcdecBuf {
                pBuf: self.es_buf.ptr.cast(),
                size: annex_b.len() as u32,
            },
        };

        let mut pic = self.prepare_picture(csc_coefficient);
        let mut pic_ptr: *mut SceAvcdecPicture = &mut pic;
        let mut arr = SceAvcdecArrayPicture {
            numOfOutput: 0,
            numOfElm: 1,
            pPicture: &mut pic_ptr,
        };
        let rc = unsafe { sceAvcdecDecode(&self.ctrl, &au, &mut arr) };
        if rc < 0 {
            return Err(format!("sceAvcdecDecode failed: {rc:#x}"));
        }
        if arr.numOfOutput == 0 {
            return Ok(None);
        }
        self.extract_output(&pic).map(Some)
    }

    pub(super) fn drain(&mut self, csc_coefficient: u8) -> Vec<HwOutput> {
        let mut outputs = Vec::new();
        for _ in 0..MAX_DRAIN_FRAMES {
            let mut pic = self.prepare_picture(csc_coefficient);
            let mut pic_ptr: *mut SceAvcdecPicture = &mut pic;
            let mut arr = SceAvcdecArrayPicture {
                numOfOutput: 0,
                numOfElm: 1,
                pPicture: &mut pic_ptr,
            };
            let rc = unsafe { sceAvcdecDecodeStop(&self.ctrl, &mut arr) };
            if rc < 0 || arr.numOfOutput == 0 {
                break;
            }
            match self.extract_output(&pic) {
                Ok(out) => outputs.push(out),
                Err(_) => break,
            }
        }
        outputs
    }

    pub(super) fn reset(&mut self) -> bool {
        let rc = unsafe { sceAvcdecDecodeFlush(&self.ctrl) };
        rc >= 0
    }

    fn prepare_picture(&mut self, csc_coefficient: u8) -> SceAvcdecPicture {
        let mut pic: SceAvcdecPicture = unsafe { zeroed() };
        pic.size = size_of::<SceAvcdecPicture>() as u32;
        pic.frame.pixelType = SCE_AVCDEC_PIXELFORMAT_RGBA8888;
        pic.frame.framePitch = self.aligned_w;
        pic.frame.frameWidth = self.aligned_w;
        pic.frame.frameHeight = self.aligned_h;
        pic.frame.opt.rgba.alpha = 0xff;
        pic.frame.opt.rgba.cscCoefficient = csc_coefficient;
        pic.frame.pPicture[0] = self.pic_buf.ptr.cast();
        pic
    }

    fn extract_output(&self, pic: &SceAvcdecPicture) -> Result<HwOutput, String> {
        let out_w = self.width as usize;
        let out_h = self.height as usize;
        let pitch = (pic.frame.framePitch as usize).max(self.aligned_w as usize);
        let buf_pixels = self.pic_buf.size / 4;
        if out_w == 0 || out_h == 0 || pitch < out_w {
            return Err("invalid SceVideodec output dimensions".to_string());
        }
        let mut x0 = pic.frame.frameCropLeftOffset as usize;
        let mut y0 = pic.frame.frameCropTopOffset as usize;
        if x0.saturating_add(out_w) > pitch
            || y0.saturating_add(out_h).saturating_mul(pitch) > buf_pixels
        {
            x0 = 0;
            y0 = 0;
        }
        if out_h.saturating_mul(pitch) > buf_pixels {
            return Err("SceVideodec output exceeds allocated picture buffer".to_string());
        }

        let mut rgba = vec![0u8; out_w * out_h * 4];
        let src_bytes = unsafe { std::slice::from_raw_parts(self.pic_buf.ptr, self.pic_buf.size) };
        let row_bytes = out_w * 4;
        if x0 == 0 && pitch == out_w {
            let start = y0 * row_bytes;
            rgba.copy_from_slice(&src_bytes[start..start + out_h * row_bytes]);
        } else {
            let pitch_bytes = pitch * 4;
            let x_bytes = x0 * 4;
            for y in 0..out_h {
                let src_off = (y0 + y) * pitch_bytes + x_bytes;
                let dst_off = y * row_bytes;
                rgba[dst_off..dst_off + row_bytes]
                    .copy_from_slice(&src_bytes[src_off..src_off + row_bytes]);
            }
        }

        let tag = (pic.info.pts.upper == 0 && pic.info.pts.lower != u32::MAX)
            .then_some(pic.info.pts.lower);

        Ok(HwOutput {
            tag,
            image: DecodedImage {
                width: self.width,
                height: self.height,
                rgba,
            },
        })
    }
}

impl Drop for VitaH264Decoder {
    fn drop(&mut self) {
        if self.decoder_created {
            unsafe {
                sceAvcdecDeleteDecoder(&mut self.ctrl);
            }
            self.decoder_created = false;
        }
        if self.library_inited {
            unsafe {
                sceVideodecTermLibrary(SCE_VIDEODEC_TYPE_HW_AVCDEC);
            }
            self.library_inited = false;
        }
    }
}
