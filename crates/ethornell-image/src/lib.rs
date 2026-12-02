#![cfg_attr(target_os = "vita", feature(stdarch_arm_neon_intrinsics))]

use byteorder::{ByteOrder, LittleEndian, ReadBytesExt};
use ethornell_core::{EthornellError, Result};
use serde::Serialize;
use std::io::Cursor;
use std::path::Path;

mod cbg;
mod cbg2_encode;
mod cbg_encode;
pub use cbg2_encode::encode_cbg_v2;
pub use cbg_encode::encode_cbg_v1;
pub use cbg::decode_native_buffer as decode_cbg_native_buffer;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum ImageFormat {
    CompressedBg,
    CompressedBgMt,
    RawBgiImage,
    Png,
    Jpeg,
    Bmp,
    Unknown,
}

pub fn is_cbg_header(buf: &[u8]) -> bool {
    buf.starts_with(b"CompressedBG___") || buf.starts_with(b"CompressedBG_MT\0")
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CbgMetadata {
    pub width: u32,
    pub height: u32,
    pub bpp: u32,
    /// Target image-header word at CBG +0x18. sub_401C10 consults this
    /// subtype for 32-bpp images: 4/5/7 select native formats 4/5/7, while
    /// every other value selects format 2. sub_469EE0 rewrites decoded
    /// 24-bpp CBGs to 32-bpp/subtype 7 before format selection.
    pub image_subtype: u16,
    /// Target image-header word at CBG +0x1A. Values 0 and 1 are accepted by
    /// sub_401EF0; value 1 means the following embedded reference point is
    /// copied into bitmap-registry DWORDs +0x28/+0x2C.
    pub embedded_point_flag: u16,
    /// CBG +0x1C, valid when `embedded_point_flag == 1`.
    pub embedded_x: u16,
    /// CBG +0x1E, valid when `embedded_point_flag == 1`.
    pub embedded_y: u16,
    pub version: Option<u32>,
    pub intermediate_length: Option<u32>,
    pub encoded_length: Option<u32>,
    pub key: Option<u32>,
    pub checksum: Option<u32>,
    pub xor_check: Option<u32>,
}

impl CbgMetadata {
    /// Native bitmap-registry format selected by sub_401C10 followed by the
    /// format-7 normalization in sub_407DA0. This is the storage/display
    /// format attached to the concrete bitmap slot, not merely bytes-per-pixel.
    pub fn native_bitmap_format(&self) -> Option<i32> {
        match self.bpp {
            8 => Some(3),
            16 => Some(0),
            // sub_469EE0 converts decoded 24-bpp CBGs to 32-bpp/subtype 7;
            // sub_401C10 returns 7 and sub_407DA0 normalizes 7 -> 1.
            24 => Some(1),
            32 => Some(match self.image_subtype {
                4 => 4,
                5 => 5,
                7 => 1,
                _ => 2,
            }),
            48 => Some(6),
            _ => None,
        }
    }

    pub fn embedded_point(&self) -> Option<[i32; 2]> {
        (self.embedded_point_flag == 1)
            .then_some([i32::from(self.embedded_x), i32::from(self.embedded_y)])
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ImageInfo {
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub bpp: Option<u32>,
    pub format: ImageFormat,
    pub cbg: Option<CbgMetadata>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

pub fn detect_image_format(buf: &[u8]) -> ImageFormat {
    if buf.starts_with(b"CompressedBG___") {
        ImageFormat::CompressedBg
    } else if buf.starts_with(b"CompressedBG_MT\0") {
        ImageFormat::CompressedBgMt
    } else if buf.starts_with(b"\x89PNG\r\n\x1a\n") {
        ImageFormat::Png
    } else if buf.starts_with(b"\xff\xd8\xff") {
        ImageFormat::Jpeg
    } else if buf.starts_with(b"BM") {
        ImageFormat::Bmp
    } else if looks_like_raw_bgi_image(buf) {
        ImageFormat::RawBgiImage
    } else {
        ImageFormat::Unknown
    }
}

/// SenmomoFD sub_401F70 selects the format; sub_408AA0 normalizes 7 to 1.
pub fn raw_bgi_native_bitmap_format(buf: &[u8]) -> Option<i32> {
    if detect_image_format(buf) != ImageFormat::RawBgiImage {
        return None;
    }
    match u16::from_le_bytes(buf.get(4..6)?.try_into().ok()?) {
        8 => Some(3),
        24 => Some(1),
        32 => Some(match u16::from_le_bytes(buf.get(8..10)?.try_into().ok()?) {
            4 => 4,
            5 => 5,
            7 => 1,
            _ => 2,
        }),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FastRawBgiHeader {
    pub width: u32,
    pub height: u32,
    pub native_bitmap_format: i32,
    pub embedded_point: Option<[i32; 2]>,
}

/// Validate and extract the 16-byte Raw BGI header from a decoded prefix + known
/// total uncompressed byte length without decompressing the pixel payload.
pub fn probe_raw_bgi_header(prefix: &[u8], total_len: usize) -> Option<FastRawBgiHeader> {
    if prefix.len() < 16
        || prefix.starts_with(b"CompressedBG___")
        || prefix.starts_with(b"\x89PNG\r\n\x1a\n")
        || prefix.starts_with(b"\xff\xd8\xff")
        || prefix.starts_with(b"BM")
    {
        return None;
    }
    let width = u16::from_le_bytes([prefix[0], prefix[1]]) as u32;
    let height = u16::from_le_bytes([prefix[2], prefix[3]]) as u32;
    let bpp = u16::from_le_bytes([prefix[4], prefix[5]]);
    let flags = u16::from_le_bytes([prefix[6], prefix[7]]);
    if width == 0 || height == 0 || width > 8192 || height > 8192 || flags > 1 {
        return None;
    }
    let (pixel_bytes, native_bitmap_format) = match bpp {
        8 => (1usize, 3),
        24 => (3, 1),
        32 => {
            let subtype = u16::from_le_bytes([prefix[8], prefix[9]]);
            let fmt = match subtype {
                4 => 4,
                5 => 5,
                7 => 1,
                _ => 2,
            };
            (4, fmt)
        }
        _ => return None,
    };
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|pixels| pixels.checked_mul(pixel_bytes))
        .and_then(|bytes| bytes.checked_add(16))?;
    if expected != total_len {
        return None;
    }
    let embedded_point = (u16::from_le_bytes([prefix[10], prefix[11]]) == 1).then(|| {
        [
            i32::from(u16::from_le_bytes([prefix[12], prefix[13]])),
            i32::from(u16::from_le_bytes([prefix[14], prefix[15]])),
        ]
    });
    Some(FastRawBgiHeader {
        width,
        height,
        native_bitmap_format,
        embedded_point,
    })
}

/// sub_402730 passes these unsigned WORDs to the bitmap registry when
/// header word +0x0a is 1. They are metadata, not mandatory zero padding.
pub fn raw_bgi_embedded_point(buf: &[u8]) -> Option<[i32; 2]> {
    if !looks_like_raw_bgi_image(buf)
        || u16::from_le_bytes(buf.get(10..12)?.try_into().ok()?) != 1
    {
        return None;
    }
    Some([
        i32::from(u16::from_le_bytes(buf.get(12..14)?.try_into().ok()?)),
        i32::from(u16::from_le_bytes(buf.get(14..16)?.try_into().ok()?)),
    ])
}

pub fn decode_image(data: &[u8]) -> Result<DecodedImage> {
    match detect_image_format(data) {
        ImageFormat::CompressedBg | ImageFormat::CompressedBgMt => decode_cbg(data),
        ImageFormat::RawBgiImage => decode_raw_bgi_image(data),
        ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::Bmp => decode_standard_image(data),
        format => Err(EthornellError::UnsupportedFormat(format!(
            "image decode unsupported for {format:?}"
        ))),
    }
}

pub fn decode_cbg(data: &[u8]) -> Result<DecodedImage> {
    cbg::decode_cbg(data)
}

/// Decode frame `frame` of a BGI frame movie ("BF_Movie_______", drawn by
/// Graph90:F6) over `image`, which must have the movie's size. A frame codes
/// only the blocks that change, so `image` must hold the frame before it.
pub fn decode_bf_movie_frame(data: &[u8], frame: u32, image: &mut DecodedImage) -> Result<()> {
    cbg::bf_movie::decode_frame(data, frame, image)
}

pub fn decode_cbg_to_png(data: &[u8], output: &Path) -> Result<()> {
    let image = decode_cbg(data)?;
    write_rgba_png(&image, output)
}

pub fn write_rgba_png(image: &DecodedImage, output: &Path) -> Result<()> {
    if image.rgba.len() != image.width as usize * image.height as usize * 4 {
        return Err(EthornellError::Parse(format!(
            "RGBA buffer length mismatch: {} != {}x{}x4",
            image.rgba.len(),
            image.width,
            image.height
        )));
    }
    if let Some(parent) = output.parent() {
        std::fs::create_dir_all(parent)?;
    }
    image::save_buffer_with_format(
        output,
        &image.rgba,
        image.width,
        image.height,
        image::ColorType::Rgba8,
        image::ImageFormat::Png,
    )
    .map_err(|err| EthornellError::Other(format!("write PNG {}: {err}", output.display())))
}

fn decode_standard_image(data: &[u8]) -> Result<DecodedImage> {
    if let Some(mask) = BmpMask::parse(data)? {
        return mask.decode();
    }
    if let Some(image) = decode_bmp_32bpp_rgb_with_alpha(data) {
        return Ok(image);
    }
    let image = image::load_from_memory(data)
        .map_err(|err| EthornellError::UnsupportedFormat(format!("standard image decode: {err}")))?
        .to_rgba8();
    let (width, height) = image.dimensions();
    Ok(DecodedImage {
        width,
        height,
        rgba: image.into_raw(),
    })
}

/// Returns the native bitmap format (1 for RGB, 2 for RGBA, 3 for grayscale)
pub fn bmp_native_bitmap_format(data: &[u8]) -> Result<i32> {
    use image::ImageDecoder;
    if BmpMask::parse(data)?.is_some() {
        return Ok(3);
    }
    let decoder = image::codecs::bmp::BmpDecoder::new(Cursor::new(data))
        .map_err(|err| EthornellError::UnsupportedFormat(format!("BMP header: {err}")))?;
    Ok(
        if decoder.color_type().has_alpha() || bmp_32bpp_rgb_has_alpha(data) {
            2
        } else {
            1
        },
    )
}

struct BmpMask<'a> {
    pixels: &'a [u8],
    width: usize,
    height: usize,
    stride: usize,
    bottom_up: bool,
}

impl<'a> BmpMask<'a> {
    // BGI 1.520 reads each palette index as a gray level (sub_4019A0)
    fn parse(data: &'a [u8]) -> Result<Option<Self>> {
        let Some(header) = data.get(..54) else {
            return Ok(None);
        };
        if !header.starts_with(b"BM")
            || LittleEndian::read_u32(&header[14..]) != 40
            || LittleEndian::read_u16(&header[26..]) != 1
            || LittleEndian::read_u16(&header[28..]) != 8
            || LittleEndian::read_u32(&header[30..]) != 0
        {
            return Ok(None);
        }
        let offset = LittleEndian::read_u32(&header[10..]) as usize;
        let width = LittleEndian::read_i32(&header[18..]);
        let height = LittleEndian::read_i32(&header[22..]);
        if offset < header.len() || width <= 0 || height == 0 {
            return Err(EthornellError::Parse("invalid BMP mask header".into()));
        }
        let bottom_up = height > 0;
        let width = width as usize;
        let height = height.unsigned_abs() as usize;
        let stride = width.next_multiple_of(4);
        // BGI accepts files that omit padding after the last row
        let size = (height - 1)
            .checked_mul(stride)
            .and_then(|n| n.checked_add(width));
        let pixels = size
            .and_then(|n| data.get(offset..)?.get(..n))
            .ok_or_else(|| EthornellError::Parse("truncated BMP mask".into()))?;
        Ok(Some(Self {
            pixels,
            width,
            height,
            stride,
            bottom_up,
        }))
    }

    fn decode(&self) -> Result<DecodedImage> {
        let (width, height) = (self.width as u32, self.height as u32);
        image::Limits::default()
            .reserve_buffer(width, height, image::ColorType::Rgba8)
            .map_err(|err| EthornellError::Parse(format!("BMP mask dimensions: {err}")))?;
        let mut rgba = vec![0; self.width * self.height * 4];
        for (row, source) in self.pixels.chunks(self.stride).enumerate() {
            let y = if self.bottom_up {
                self.height - 1 - row
            } else {
                row
            };
            let start = y * self.width * 4;
            let output = &mut rgba[start..start + self.width * 4];
            for (pixel, &level) in output.chunks_exact_mut(4).zip(source) {
                pixel.copy_from_slice(&[level, level, level, 255]);
            }
        }
        Ok(DecodedImage {
            width,
            height,
            rgba,
        })
    }
}

fn parse_bmp_32bpp_rgb_pixels(data: &[u8]) -> Option<(usize, usize, bool, &[u8])> {
    const BI_RGB: u32 = 0;
    let u16_at = |offset: usize| {
        Some(u16::from_le_bytes(
            data.get(offset..offset + 2)?.try_into().ok()?,
        ))
    };
    let u32_at = |offset: usize| {
        Some(u32::from_le_bytes(
            data.get(offset..offset + 4)?.try_into().ok()?,
        ))
    };
    if !data.starts_with(b"BM") || u32_at(14)? < 40 {
        return None;
    }
    if u16_at(28)? != 32 || u32_at(30)? != BI_RGB {
        return None;
    }
    let pixel_offset = u32_at(10)? as usize;
    let width = u32_at(18)? as i32;
    let height = u32_at(22)? as i32;
    if width <= 0 || height == 0 {
        return None;
    }
    let (width, rows) = (width as usize, height.unsigned_abs() as usize);
    let stride = width.checked_mul(4)?;
    let pixels = data.get(pixel_offset..pixel_offset.checked_add(stride.checked_mul(rows)?)?)?;
    Some((width, rows, height > 0, pixels))
}

fn bmp_32bpp_rgb_has_alpha(data: &[u8]) -> bool {
    let Some((_, _, _, pixels)) = parse_bmp_32bpp_rgb_pixels(data) else {
        return false;
    };
    pixels.as_chunks::<4>().0.iter().any(|pixel| pixel[3] != 0)
}

/// BGI system graphics are 32-bpp `BI_RGB` BMPs whose fourth byte is a real
/// alpha mask. Generic decoders treat that byte as padding, so read it here.
/// A bitmap whose fourth byte is zero everywhere was written by a tool that
/// leaves the byte unused, and stays opaque (`None`).
fn decode_bmp_32bpp_rgb_with_alpha(data: &[u8]) -> Option<DecodedImage> {
    let (width, rows, bottom_up, pixels) = parse_bmp_32bpp_rgb_pixels(data)?;
    if !pixels.as_chunks::<4>().0.iter().any(|pixel| pixel[3] != 0) {
        return None;
    }
    let stride = width * 4;
    let mut rgba = vec![0u8; stride * rows];
    let dst_rows = rgba.as_chunks_mut::<4>().0.chunks_exact_mut(width);
    let src_rows = pixels.as_chunks::<4>().0.chunks_exact(width);
    if bottom_up {
        for (dst_row, src_row) in dst_rows.rev().zip(src_rows) {
            for (out, bgra) in dst_row.iter_mut().zip(src_row.iter()) {
                *out = [bgra[2], bgra[1], bgra[0], bgra[3]];
            }
        }
    } else {
        for (dst_row, src_row) in dst_rows.zip(src_rows) {
            for (out, bgra) in dst_row.iter_mut().zip(src_row.iter()) {
                *out = [bgra[2], bgra[1], bgra[0], bgra[3]];
            }
        }
    }
    Some(DecodedImage {
        width: width as u32,
        height: rows as u32,
        rgba,
    })
}

fn looks_like_raw_bgi_image(buf: &[u8]) -> bool {
    if buf.len() < 16 {
        return false;
    }
    let mut cursor = Cursor::new(buf);
    let Ok(width) = cursor.read_u16::<LittleEndian>() else {
        return false;
    };
    let Ok(height) = cursor.read_u16::<LittleEndian>() else {
        return false;
    };
    let Ok(bpp) = cursor.read_u16::<LittleEndian>() else {
        return false;
    };
    let Ok(flags) = cursor.read_u16::<LittleEndian>() else {
        return false;
    };
    if width == 0 || height == 0 || width > 8192 || height > 8192 || flags > 1 {
        return false;
    }
    let pixel_bytes = match bpp {
        8 => 1usize,
        24 => 3,
        32 => 4,
        _ => return false,
    };
    (width as usize)
        .checked_mul(height as usize)
        .and_then(|pixels| pixels.checked_mul(pixel_bytes))
        .and_then(|bytes| bytes.checked_add(16))
        == Some(buf.len())
}

fn decode_raw_bgi_image(data: &[u8]) -> Result<DecodedImage> {
    let mut cursor = Cursor::new(data);
    let width = cursor.read_u16::<LittleEndian>()? as u32;
    let height = cursor.read_u16::<LittleEndian>()? as u32;
    let bpp = cursor.read_u16::<LittleEndian>()?;
    let flags = cursor.read_u16::<LittleEndian>()?;
    // sub_402730 accepts only direct pixels (0) or the channel-plane
    // differential representation (1), not arbitrary nonzero flags.
    if flags > 1 {
        return Err(EthornellError::UnsupportedFormat(format!(
            "raw BGI image encoding {flags} is not implemented"
        )));
    }
    let pixel_bytes = match bpp {
        8 => 1usize,
        24 => 3,
        32 => 4,
        _ => {
            return Err(EthornellError::UnsupportedFormat(format!(
                "raw BGI image bpp {bpp} is not implemented"
            )));
        }
    };
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|pixels| pixels.checked_mul(pixel_bytes))
        .ok_or_else(|| EthornellError::Parse("raw BGI image dimensions overflow".into()))?;
    let encoded = data
        .get(16..)
        .ok_or_else(|| EthornellError::Parse("raw BGI image header is truncated".into()))?;
    if encoded.len() != expected {
        return Err(EthornellError::Parse(format!(
            "raw BGI image size mismatch: got {}, expected {expected}",
            encoded.len()
        )));
    }
    let decoded;
    let pixels = if flags != 0 {
        decoded =
            decode_scrambled_bgi_pixels(encoded, width as usize, height as usize, pixel_bytes);
        decoded.as_slice()
    } else {
        encoded
    };

    let image_subtype = u16::from_le_bytes([data[8], data[9]]);
    let pixel_count = width as usize * height as usize;
    let mut rgba = vec![0u8; pixel_count * 4];
    let dst_pixels = rgba.as_chunks_mut::<4>().0;
    match bpp {
        8 => {
            for (out, &gray) in dst_pixels.iter_mut().zip(pixels.iter()) {
                *out = [gray, gray, gray, 0xff];
            }
        }
        24 => {
            for (out, bgr) in dst_pixels.iter_mut().zip(pixels.chunks_exact(3)) {
                *out = [bgr[2], bgr[1], bgr[0], 0xff];
            }
        }
        32 => {
            if image_subtype == 7 {
                for (out, bgra) in dst_pixels.iter_mut().zip(pixels.as_chunks::<4>().0.iter()) {
                    *out = [bgra[2], bgra[1], bgra[0], 0xff];
                }
            } else {
                for (out, bgra) in dst_pixels.iter_mut().zip(pixels.as_chunks::<4>().0.iter()) {
                    *out = [bgra[2], bgra[1], bgra[0], bgra[3]];
                }
            }
        }
        _ => unreachable!("validated above"),
    }
    Ok(DecodedImage {
        width,
        height,
        rgba,
    })
}

fn decode_scrambled_bgi_pixels(
    encoded: &[u8],
    width: usize,
    height: usize,
    pixel_bytes: usize,
) -> Vec<u8> {
    let stride = width * pixel_bytes;
    let mut decoded = vec![0; encoded.len()];
    let mut source = 0;
    for channel in 0..pixel_bytes {
        let mut destination = channel;
        let mut value = 0u8;
        let mut rows_remaining = height;
        while rows_remaining > 0 {
            for _ in 0..width {
                value = value.wrapping_add(encoded[source]);
                decoded[destination] = value;
                source += 1;
                destination += pixel_bytes;
            }
            rows_remaining -= 1;
            if rows_remaining == 0 {
                break;
            }
            destination += stride;
            let mut position = destination;
            for _ in 0..width {
                position -= pixel_bytes;
                value = value.wrapping_add(encoded[source]);
                decoded[position] = value;
                source += 1;
            }
            rows_remaining -= 1;
        }
    }
    decoded
}

pub fn probe_image(buf: &[u8]) -> Result<ImageInfo> {
    let format = detect_image_format(buf);
    if matches!(
        format,
        ImageFormat::CompressedBg | ImageFormat::CompressedBgMt
    ) {
        let cbg = parse_cbg_metadata(buf)?;
        Ok(ImageInfo {
            width: Some(cbg.width),
            height: Some(cbg.height),
            bpp: Some(cbg.bpp),
            format,
            cbg: Some(cbg),
        })
    } else if format == ImageFormat::RawBgiImage {
        let mut cursor = Cursor::new(buf);
        Ok(ImageInfo {
            width: Some(cursor.read_u16::<LittleEndian>()? as u32),
            height: Some(cursor.read_u16::<LittleEndian>()? as u32),
            bpp: Some(cursor.read_u16::<LittleEndian>()? as u32),
            format,
            cbg: None,
        })
    } else {
        Ok(ImageInfo {
            width: None,
            height: None,
            bpp: None,
            format,
            cbg: None,
        })
    }
}

pub fn parse_cbg_metadata(buf: &[u8]) -> Result<CbgMetadata> {
    if buf.starts_with(b"CompressedBG_MT\0") {
        if buf.len() < 0x30 {
            return Err(EthornellError::Parse(
                "truncated CompressedBG_MT header".into(),
            ));
        }
        let mut cursor = Cursor::new(&buf[0x10..0x20]);
        let width = cursor.read_u32::<LittleEndian>()?;
        let height = cursor.read_u32::<LittleEndian>()?;
        let _stripe_height = cursor.read_u32::<LittleEndian>()?;
        let bpp = cursor.read_u32::<LittleEndian>()?;
        return Ok(CbgMetadata {
            width,
            height,
            bpp,
            image_subtype: 0,
            embedded_point_flag: 0,
            embedded_x: 0,
            embedded_y: 0,
            version: None,
            intermediate_length: None,
            encoded_length: None,
            key: None,
            checksum: None,
            xor_check: None,
        });
    }
    if !buf.starts_with(b"CompressedBG___") {
        return Err(EthornellError::UnsupportedFormat(
            "missing CompressedBG___ header".into(),
        ));
    }
    if buf.len() < 0x30 {
        return Err(EthornellError::Parse(
            "truncated CompressedBG header".into(),
        ));
    }

    let mut cursor = Cursor::new(&buf[0x10..0x30]);
    let width = cursor.read_u16::<LittleEndian>()? as u32;
    let height = cursor.read_u16::<LittleEndian>()? as u32;
    let bpp = cursor.read_u32::<LittleEndian>()?;
    // sub_469EE0 copies CBG +0x10..+0x1F verbatim into the target's internal
    // 16-byte image header. sub_401EF0 then reads word[5] (+0x1A) as a
    // 0/1 presence flag and word[6..=7] (+0x1C/+0x1E) as the bitmap
    // descriptor reference point. sub_401C10 reads the first word at +0x18
    // as the 32-bpp image subtype used to select native bitmap format.
    let image_subtype = cursor.read_u16::<LittleEndian>()?;
    let embedded_point_flag = cursor.read_u16::<LittleEndian>()?;
    let embedded_x = cursor.read_u16::<LittleEndian>()?;
    let embedded_y = cursor.read_u16::<LittleEndian>()?;
    let intermediate_length = cursor.read_u32::<LittleEndian>()?;
    let key = cursor.read_u32::<LittleEndian>()?;
    let encoded_length = cursor.read_u32::<LittleEndian>()?;
    let checksum = cursor.read_u8()? as u32;
    let xor_check = cursor.read_u8()? as u32;
    let version = cursor.read_u16::<LittleEndian>()? as u32;

    Ok(CbgMetadata {
        width,
        height,
        bpp,
        image_subtype,
        embedded_point_flag,
        embedded_x,
        embedded_y,
        version: Some(version),
        intermediate_length: Some(intermediate_length),
        encoded_length: Some(encoded_length),
        key: Some(key),
        checksum: Some(checksum),
        xor_check: Some(xor_check),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_unknown_image() {
        assert_eq!(detect_image_format(b"hello"), ImageFormat::Unknown);
    }

    #[test]
    fn decodes_bottom_up_rgb_bmp_with_row_padding_as_an_opaque_background() {
        let mut data = vec![0u8; 70];
        data[..2].copy_from_slice(b"BM");
        data[2..6].copy_from_slice(&70u32.to_le_bytes());
        data[10..14].copy_from_slice(&54u32.to_le_bytes());
        data[14..18].copy_from_slice(&40u32.to_le_bytes());
        data[18..22].copy_from_slice(&2i32.to_le_bytes());
        data[22..26].copy_from_slice(&2i32.to_le_bytes());
        data[26..28].copy_from_slice(&1u16.to_le_bytes());
        data[28..30].copy_from_slice(&24u16.to_le_bytes());
        data[34..38].copy_from_slice(&16u32.to_le_bytes());
        // BGR rows, bottom first, each padded to a multiple of four bytes.
        data[54..].copy_from_slice(&[255, 0, 0, 255, 255, 255, 0, 0, 0, 0, 255, 0, 255, 0, 0, 0]);

        assert_eq!(detect_image_format(&data), ImageFormat::Bmp);
        assert_eq!(bmp_native_bitmap_format(&data).unwrap(), 1);
        let image = decode_image(&data).unwrap();
        assert_eq!((image.width, image.height), (2, 2));
        assert_eq!(
            image.rgba,
            vec![
                255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255
            ]
        );
        assert!(decode_image(&data[..54]).is_err());
    }

    #[test]
    fn alpha_bmp_keeps_rgba_format_and_transparency() {
        let mut data = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(
            image::RgbaImage::from_raw(1, 1, vec![10, 20, 30, 40]).unwrap(),
        )
        .write_to(&mut data, image::ImageFormat::Bmp)
        .unwrap();
        assert_eq!(bmp_native_bitmap_format(data.get_ref()).unwrap(), 2);
        assert_eq!(
            decode_image(data.get_ref()).unwrap().rgba,
            vec![10, 20, 30, 40]
        );
    }

    fn indexed_bmp(height: i32, pixels: &[u8]) -> Vec<u8> {
        let mut data = vec![0u8; 54];
        data[..2].copy_from_slice(b"BM");
        data[10..14].copy_from_slice(&1078u32.to_le_bytes());
        data[14..18].copy_from_slice(&40u32.to_le_bytes());
        data[18..22].copy_from_slice(&3i32.to_le_bytes());
        data[22..26].copy_from_slice(&height.to_le_bytes());
        data[26..28].copy_from_slice(&1u16.to_le_bytes());
        data[28..30].copy_from_slice(&8u16.to_le_bytes());
        data.extend([0, 0, 255, 0].repeat(256));
        data.extend_from_slice(pixels);
        let size = data.len() as u32;
        data[2..6].copy_from_slice(&size.to_le_bytes());
        data
    }

    #[test]
    fn bmp_mask_uses_palette_indices_as_gray_levels() {
        let expected = [0, 64, 255, 32, 128, 192].map(|v| [v, v, v, 255]);
        for data in [
            indexed_bmp(2, &[32, 128, 192, 99, 0, 64, 255, 99]),
            indexed_bmp(-2, &[0, 64, 255, 99, 32, 128, 192]),
        ] {
            assert_eq!(bmp_native_bitmap_format(&data).unwrap(), 3);
            let image = decode_image(&data).unwrap();
            assert_eq!((image.width, image.height), (3, 2));
            assert_eq!(image.rgba, expected.concat());
        }
    }

    #[test]
    fn bmp_mask_requires_every_pixel_of_the_last_row() {
        let data = indexed_bmp(2, &[32, 128, 192, 99, 0, 64]);
        assert!(decode_image(&data).is_err());
    }

    #[test]
    fn rle8_bmp_uses_its_color_palette() {
        let mut data = indexed_bmp(1, &[3, 64, 0, 1]);
        data[30..34].copy_from_slice(&1u32.to_le_bytes());
        assert_eq!(bmp_native_bitmap_format(&data).unwrap(), 1);
        assert_eq!(
            decode_image(&data).unwrap().rgba,
            [255, 0, 0, 255].repeat(3)
        );
    }

    fn bmp_32bpp_bi_rgb(height: i32, pixels: &[[u8; 4]]) -> Vec<u8> {
        let mut data = vec![0u8; 54];
        data[..2].copy_from_slice(b"BM");
        data[2..6].copy_from_slice(&((54 + pixels.len() * 4) as u32).to_le_bytes());
        data[10..14].copy_from_slice(&54u32.to_le_bytes());
        data[14..18].copy_from_slice(&40u32.to_le_bytes());
        data[18..22].copy_from_slice(&1i32.to_le_bytes());
        data[22..26].copy_from_slice(&height.to_le_bytes());
        data[26..28].copy_from_slice(&1u16.to_le_bytes());
        data[28..30].copy_from_slice(&32u16.to_le_bytes());
        for pixel in pixels {
            data.extend_from_slice(pixel);
        }
        data
    }

    #[test]
    fn bi_rgb_32bpp_bmp_uses_the_fourth_byte_as_alpha() {
        // BGRA, bottom row first: the top row is a transparent white corner.
        let data = bmp_32bpp_bi_rgb(2, &[[0, 0, 255, 128], [255, 255, 255, 0]]);
        assert_eq!(bmp_native_bitmap_format(&data).unwrap(), 2);
        assert_eq!(
            decode_image(&data).unwrap().rgba,
            vec![255, 255, 255, 0, 255, 0, 0, 128]
        );
    }

    #[test]
    fn bi_rgb_32bpp_bmp_with_an_all_zero_fourth_byte_stays_opaque() {
        let data = bmp_32bpp_bi_rgb(-2, &[[0, 0, 255, 0], [255, 0, 0, 0]]);
        assert_eq!(bmp_native_bitmap_format(&data).unwrap(), 1);
        assert_eq!(
            decode_image(&data).unwrap().rgba,
            vec![255, 0, 0, 255, 0, 0, 255, 255]
        );
    }

    fn raw_bgi_image(width: u16, height: u16, bpp: u16, flags: u16, pixels: &[u8]) -> Vec<u8> {
        let mut data = Vec::with_capacity(16 + pixels.len());
        data.extend_from_slice(&width.to_le_bytes());
        data.extend_from_slice(&height.to_le_bytes());
        data.extend_from_slice(&bpp.to_le_bytes());
        data.extend_from_slice(&flags.to_le_bytes());
        data.extend_from_slice(&0u64.to_le_bytes());
        data.extend_from_slice(pixels);
        data
    }

    #[test]
    fn decodes_raw_bgi_8bpp_as_opaque_grayscale() {
        let data = raw_bgi_image(2, 2, 8, 0, &[0, 64, 128, 255]);

        assert_eq!(detect_image_format(&data), ImageFormat::RawBgiImage);
        assert_eq!(raw_bgi_native_bitmap_format(&data), Some(3));
        assert_eq!(
            probe_image(&data).unwrap(),
            ImageInfo {
                width: Some(2),
                height: Some(2),
                bpp: Some(8),
                format: ImageFormat::RawBgiImage,
                cbg: None,
            }
        );
        let image = decode_image(&data).unwrap();
        assert_eq!((image.width, image.height), (2, 2));
        assert_eq!(
            image.rgba,
            vec![0, 0, 0, 255, 64, 64, 64, 255, 128, 128, 128, 255, 255, 255, 255, 255,]
        );
    }

    #[test]
    fn decodes_scrambled_raw_bgi_8bpp_rows_in_serpentine_order() {
        let data = raw_bgi_image(2, 2, 8, 1, &[10, 10, 20, 246]);
        let image = decode_image(&data).unwrap();

        assert_eq!(
            image.rgba,
            vec![10, 10, 10, 255, 20, 20, 20, 255, 30, 30, 30, 255, 40, 40, 40, 255]
        );
    }

    #[test]
    fn decodes_scrambled_raw_bgi_24bpp_channel_planes() {
        let data = raw_bgi_image(
            2,
            2,
            24,
            1,
            &[1, 1, 2, 255, 10, 10, 20, 246, 100, 10, 20, 246],
        );
        let image = decode_image(&data).unwrap();

        assert_eq!(
            image.rgba,
            vec![
                100, 10, 1, 255, 110, 20, 2, 255, 120, 30, 3, 255, 130, 40, 4, 255,
            ]
        );
    }

    #[test]
    fn raw_bgi_24_and_32bpp_keep_bgr_channel_order() {
        let raw_24 = raw_bgi_image(1, 1, 24, 0, &[3, 2, 1]);
        let rgb = decode_image(&raw_24).unwrap();
        assert_eq!(raw_bgi_native_bitmap_format(&raw_24), Some(1));
        assert_eq!(rgb.rgba, vec![1, 2, 3, 255]);

        let raw_32 = raw_bgi_image(1, 1, 32, 0, &[3, 2, 1, 4]);
        let rgba = decode_image(&raw_32).unwrap();
        assert_eq!(raw_bgi_native_bitmap_format(&raw_32), Some(2));
        assert_eq!(rgba.rgba, vec![1, 2, 3, 4]);
    }

    #[test]
    fn raw_bgi_header_metadata_is_not_zero_padding() {
        for (subtype, format) in [(0u16, 2), (4, 4), (5, 5), (7, 1)] {
            let mut data = raw_bgi_image(1, 1, 32, 0, &[3, 2, 1, 4]);
            data[8..10].copy_from_slice(&subtype.to_le_bytes());
            data[10..12].copy_from_slice(&1u16.to_le_bytes());
            data[12..14].copy_from_slice(&123u16.to_le_bytes());
            data[14..16].copy_from_slice(&456u16.to_le_bytes());
            assert_eq!(detect_image_format(&data), ImageFormat::RawBgiImage);
            assert_eq!(raw_bgi_native_bitmap_format(&data), Some(format));
            assert_eq!(raw_bgi_embedded_point(&data), Some([123, 456]));
        }
        let data = raw_bgi_image(1, 1, 8, 2, &[1]);
        assert_eq!(detect_image_format(&data), ImageFormat::Unknown);
        assert!(decode_raw_bgi_image(&data).is_err());
    }

    #[test]
    fn parses_cbg_metadata() {
        let mut data = vec![0u8; 0x30];
        data[..16].copy_from_slice(b"CompressedBG___\0");
        data[0x10..0x12].copy_from_slice(&640u16.to_le_bytes());
        data[0x12..0x14].copy_from_slice(&480u16.to_le_bytes());
        data[0x14..0x18].copy_from_slice(&32u32.to_le_bytes());
        data[0x18..0x1a].copy_from_slice(&7u16.to_le_bytes());
        data[0x1a..0x1c].copy_from_slice(&1u16.to_le_bytes());
        data[0x1c..0x1e].copy_from_slice(&740u16.to_le_bytes());
        data[0x1e..0x20].copy_from_slice(&205u16.to_le_bytes());
        data[0x20..0x24].copy_from_slice(&123u32.to_le_bytes());
        data[0x24..0x28].copy_from_slice(&0x4567u32.to_le_bytes());
        data[0x28..0x2c].copy_from_slice(&456u32.to_le_bytes());
        data[0x2c] = 7;
        data[0x2d] = 9;
        data[0x2e..0x30].copy_from_slice(&2u16.to_le_bytes());

        let meta = parse_cbg_metadata(&data).unwrap();
        assert_eq!(meta.width, 640);
        assert_eq!(meta.height, 480);
        assert_eq!(meta.bpp, 32);
        assert_eq!(meta.image_subtype, 7);
        assert_eq!(meta.native_bitmap_format(), Some(1));
        assert_eq!(meta.embedded_point_flag, 1);
        assert_eq!(meta.embedded_point(), Some([740, 205]));
        assert_eq!(meta.version, Some(2));
        assert_eq!(meta.encoded_length, Some(456));
    }

    #[test]
    fn cbg_native_bitmap_format_matches_target_subtype_rules() {
        let base = CbgMetadata {
            width: 1,
            height: 1,
            bpp: 32,
            image_subtype: 0,
            embedded_point_flag: 0,
            embedded_x: 0,
            embedded_y: 0,
            version: Some(2),
            intermediate_length: None,
            encoded_length: None,
            key: None,
            checksum: None,
            xor_check: None,
        };

        assert_eq!(base.native_bitmap_format(), Some(2));
        assert_eq!(
            CbgMetadata {
                image_subtype: 4,
                ..base.clone()
            }
            .native_bitmap_format(),
            Some(4)
        );
        assert_eq!(
            CbgMetadata {
                image_subtype: 5,
                ..base.clone()
            }
            .native_bitmap_format(),
            Some(5)
        );
        assert_eq!(
            CbgMetadata {
                image_subtype: 7,
                ..base.clone()
            }
            .native_bitmap_format(),
            Some(1)
        );
        assert_eq!(
            CbgMetadata {
                bpp: 24,
                image_subtype: 0,
                ..base.clone()
            }
            .native_bitmap_format(),
            Some(1)
        );
        assert_eq!(
            CbgMetadata {
                bpp: 8,
                image_subtype: 0,
                ..base.clone()
            }
            .native_bitmap_format(),
            Some(3)
        );
        assert_eq!(
            CbgMetadata {
                bpp: 16,
                image_subtype: 0,
                ..base.clone()
            }
            .native_bitmap_format(),
            Some(0)
        );
        assert_eq!(
            CbgMetadata {
                bpp: 48,
                image_subtype: 0,
                ..base.clone()
            }
            .native_bitmap_format(),
            Some(6)
        );
    }
}
