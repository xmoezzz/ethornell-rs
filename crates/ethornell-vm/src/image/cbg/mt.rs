use super::{CbgV2Decoder, HuffmanTree, Reader, pixels_to_rgba};
use crate::image::DecodedImage;
use crate::core::{EthornellError, Result};

pub(super) fn decode_cbg_mt(data: &[u8]) -> Result<DecodedImage> {
    let (width, height, bpp, sampled) = decode_cbg_mt_pixels(data)?;
    pixels_to_rgba(&sampled, width, height, bpp)
}

pub(super) fn decode_cbg_mt_native_buffer(data: &[u8]) -> Result<Vec<u8>> {
    let (width, height, bpp, raw) = decode_cbg_mt_pixels(data)?;
    if width > u32::from(u16::MAX) || height > u32::from(u16::MAX) {
        return Err(EthornellError::Parse(format!(
            "CompressedBG_MT dimensions {width}x{height} exceed 16-bit native header"
        )));
    }
    let mut output = Vec::with_capacity(
        16 + width as usize * height as usize * if bpp == 24 { 4 } else { (bpp / 8) as usize },
    );
    output.extend_from_slice(&(width as u16).to_le_bytes());
    output.extend_from_slice(&(height as u16).to_le_bytes());
    if bpp == 24 {
        output.extend_from_slice(&32u16.to_le_bytes());
        output.extend_from_slice(&0u16.to_le_bytes());
        output.extend_from_slice(&7u16.to_le_bytes());
        output.extend_from_slice(&[0u8; 6]);
        for p in raw.chunks_exact(3) {
            output.extend_from_slice(&[p[0], p[1], p[2], 0]);
        }
    } else {
        output.extend_from_slice(&(bpp as u16).to_le_bytes());
        output.extend_from_slice(&[0u8; 10]);
        output.extend_from_slice(&raw);
    }
    Ok(output)
}

const MT_PARALLEL_THRESHOLD_BYTES: usize = 256 * 1024;

#[derive(Clone, Copy)]
struct MtLayout {
    width: usize,
    stride: usize,
    pixel_size: usize,
    stripe_height: usize,
}

fn decode_cbg_mt_pixels(data: &[u8]) -> Result<(u32, u32, u32, Vec<u8>)> {
    if data.len() < 0x30 || !data.starts_with(b"CompressedBG_MT\0") {
        return Err(EthornellError::UnsupportedFormat(
            "missing CompressedBG_MT header".into(),
        ));
    }
    let width = u32::from_le_bytes([data[0x10], data[0x11], data[0x12], data[0x13]]);
    let height = u32::from_le_bytes([data[0x14], data[0x15], data[0x16], data[0x17]]);
    let stripe_height = u32::from_le_bytes([data[0x18], data[0x19], data[0x1a], data[0x1b]]);
    let bpp = u32::from_le_bytes([data[0x1c], data[0x1d], data[0x1e], data[0x1f]]);

    if width == 0 || height == 0 || stripe_height == 0 {
        return Err(EthornellError::Parse(format!(
            "invalid CompressedBG_MT dimensions: {width}x{height} stripe={stripe_height}"
        )));
    }
    let pixel_size = match bpp {
        8 => 1usize,
        16 => 2,
        24 => 3,
        32 => 4,
        _ => {
            return Err(EthornellError::UnsupportedFormat(format!(
                "CompressedBG_MT bpp {bpp} is not supported"
            )));
        }
    };

    let width_usize = width as usize;
    let height_usize = height as usize;
    let stripe_height_usize = stripe_height as usize;
    let stride = width_usize
        .checked_mul(pixel_size)
        .ok_or_else(|| EthornellError::Parse("CompressedBG_MT stride overflow".into()))?;
    let total_bytes = stride
        .checked_mul(height_usize)
        .ok_or_else(|| EthornellError::Parse("CompressedBG_MT buffer size overflow".into()))?;
    let stripe_bytes_full = stripe_height_usize
        .checked_mul(stride)
        .ok_or_else(|| EthornellError::Parse("CompressedBG_MT stripe size overflow".into()))?;

    let stripe_count = height_usize.div_ceil(stripe_height_usize);
    let offset_table_end = stripe_count
        .checked_mul(4)
        .and_then(|bytes| bytes.checked_add(0x30))
        .ok_or_else(|| EthornellError::Parse("CompressedBG_MT offset table overflow".into()))?;
    if offset_table_end > data.len() {
        return Err(EthornellError::Parse(
            "truncated CompressedBG_MT stripe offset table".into(),
        ));
    }

    let layout = MtLayout {
        width: width_usize,
        stride,
        pixel_size,
        stripe_height: stripe_height_usize,
    };
    let mut sampled = vec![0u8; total_bytes];
    let worker_count = if stripe_count > 1 && total_bytes >= MT_PARALLEL_THRESHOLD_BYTES {
        std::thread::available_parallelism()
            .map_or(1, std::num::NonZeroUsize::get)
            .min(stripe_count)
    } else {
        1
    };

    if worker_count <= 1 {
        let mut packed = Vec::new();
        for (stripe_index, stripe_slice) in sampled.chunks_mut(stripe_bytes_full).enumerate() {
            decode_stripe(data, layout, stripe_index, stripe_slice, &mut packed)?;
        }
    } else {
        let stripes_per_worker = stripe_count.div_ceil(worker_count);
        let worker_chunk_bytes = stripes_per_worker
            .checked_mul(stripe_bytes_full)
            .ok_or_else(|| EthornellError::Parse("CompressedBG_MT worker chunk overflow".into()))?;
        std::thread::scope(|scope| -> Result<()> {
            let mut handles = Vec::with_capacity(worker_count);
            for (worker_index, worker_buf) in sampled.chunks_mut(worker_chunk_bytes).enumerate() {
                let first_stripe = worker_index * stripes_per_worker;
                handles.push(scope.spawn(move || -> Result<()> {
                    let mut packed = Vec::new();
                    for (local_index, stripe_slice) in
                        worker_buf.chunks_mut(stripe_bytes_full).enumerate()
                    {
                        decode_stripe(
                            data,
                            layout,
                            first_stripe + local_index,
                            stripe_slice,
                            &mut packed,
                        )?;
                    }
                    Ok(())
                }));
            }
            let mut first_err = None;
            for handle in handles {
                match handle.join() {
                    Ok(Ok(())) => {}
                    Ok(Err(err)) if first_err.is_none() => first_err = Some(err),
                    Ok(Err(_)) => {}
                    Err(_) if first_err.is_none() => {
                        first_err = Some(EthornellError::Other(
                            "CompressedBG_MT worker thread panicked".into(),
                        ));
                    }
                    Err(_) => {}
                }
            }
            if let Some(err) = first_err {
                return Err(err);
            }
            Ok(())
        })?;
    }

    Ok((width, height, bpp, sampled))
}

fn decode_stripe(
    data: &[u8],
    layout: MtLayout,
    stripe_index: usize,
    stripe_slice: &mut [u8],
    packed: &mut Vec<u8>,
) -> Result<()> {
    let entry_pos = 0x30 + stripe_index * 4;
    let offset = u32::from_le_bytes([
        data[entry_pos],
        data[entry_pos + 1],
        data[entry_pos + 2],
        data[entry_pos + 3],
    ]) as usize;
    if offset > data.len() {
        return Err(EthornellError::Parse(format!(
            "CompressedBG_MT stripe {stripe_index} offset {offset} out of bounds"
        )));
    }

    let rows = (stripe_slice.len() / layout.stride).min(layout.stripe_height);
    let mut reader = Reader::at(data, offset);
    let packed_len = reader.read_u32()? as usize;
    let max_packed_len = stripe_slice.len().saturating_mul(4).saturating_add(64);
    if packed_len > max_packed_len {
        return Err(EthornellError::Parse(format!(
            "CompressedBG_MT stripe {stripe_index} packed length {packed_len} exceeds limit {max_packed_len}"
        )));
    }

    let weights = CbgV2Decoder::read_weight_table(&mut reader, 0x100)?;
    let tree = HuffmanTree::new(&weights, false);
    packed.resize(packed_len, 0);
    let mut bitstream = LsbBitStream::new(reader);
    for byte in packed.iter_mut() {
        *byte = tree.decode_token_with(|| bitstream.get_next_bit())? as u8;
    }

    CbgV2Decoder::unpack_zeros(packed, stripe_slice);
    CbgV2Decoder::reverse_average_sampling(
        stripe_slice,
        layout.width,
        rows,
        layout.stride,
        layout.pixel_size,
    );
    Ok(())
}

struct LsbBitStream<'a> {
    input: Reader<'a>,
    bits: u32,
    cached_bits: u32,
}

impl<'a> LsbBitStream<'a> {
    fn new(input: Reader<'a>) -> Self {
        Self {
            input,
            bits: 0,
            cached_bits: 0,
        }
    }

    fn get_next_bit(&mut self) -> Result<bool> {
        if self.cached_bits == 0 {
            self.bits = self.input.read_u8()? as u32;
            self.cached_bits = 8;
        }
        let bit = (self.bits & 1) != 0;
        self.bits >>= 1;
        self.cached_bits -= 1;
        Ok(bit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_varint(out: &mut Vec<u8>, mut value: usize) {
        loop {
            let mut byte = (value & 0x7f) as u8;
            value >>= 7;
            if value != 0 {
                byte |= 0x80;
            }
            out.push(byte);
            if value == 0 {
                break;
            }
        }
    }

    fn encode_cbg_mt(
        width: u32,
        height: u32,
        stripe_height: u32,
        bpp: u32,
        pixels: &[u8],
    ) -> Vec<u8> {
        let pixel_size = (bpp / 8) as usize;
        let stride = width as usize * pixel_size;
        let stripe_count = (height as usize).div_ceil(stripe_height as usize);

        let mut encoded_stripes = Vec::with_capacity(stripe_count);
        for stripe_index in 0..stripe_count {
            let start_row = stripe_index * stripe_height as usize;
            let rows = (stripe_height as usize).min(height as usize - start_row);
            let src = &pixels[start_row * stride..(start_row + rows) * stride];

            let mut diff = vec![0u8; rows * stride];
            for y in 0..rows {
                let line = y * stride;
                for x in 0..width as usize {
                    let p = line + x * pixel_size;
                    for c in 0..pixel_size {
                        let mut avg = 0u32;
                        if x > 0 {
                            avg += src[p + c - pixel_size] as u32;
                        }
                        if y > 0 {
                            avg += src[p + c - stride] as u32;
                        }
                        if x > 0 && y > 0 {
                            avg /= 2;
                        }
                        diff[p + c] = src[p + c].wrapping_sub(avg as u8);
                    }
                }
            }

            let mut packed = Vec::new();
            let mut i = 0usize;
            let mut zero_run = false;
            while i < diff.len() {
                if zero_run {
                    let start = i;
                    while i < diff.len() && diff[i] == 0 {
                        i += 1;
                    }
                    write_varint(&mut packed, i - start);
                } else {
                    let start = i;
                    while i < diff.len() && diff[i] != 0 {
                        i += 1;
                    }
                    write_varint(&mut packed, i - start);
                    packed.extend_from_slice(&diff[start..i]);
                }
                zero_run = !zero_run;
            }

            let mut weights = [0u32; 256];
            for &b in &packed {
                weights[b as usize] += 1;
            }
            let tree = HuffmanTree::new(&weights, false);
            let mut codes = vec![(0u32, 0u32); 256];
            let mut pending = vec![(tree.nodes.len() - 1, 0u32, 0u32)];
            while let Some((index, code, len)) = pending.pop() {
                let node = &tree.nodes[index];
                if node.is_parent {
                    if node.left_index != usize::MAX {
                        pending.push((node.left_index, code, len + 1));
                    }
                    if node.right_index != usize::MAX {
                        pending.push((node.right_index, code | (1u32 << len), len + 1));
                    }
                } else {
                    codes[index] = (code, len);
                }
            }

            let mut stripe = Vec::new();
            stripe.extend_from_slice(&(packed.len() as u32).to_le_bytes());
            for &w in &weights {
                write_varint(&mut stripe, w as usize);
            }
            let mut bit_buf = 0u64;
            let mut bit_len = 0u32;
            for &b in &packed {
                let (code, len) = codes[b as usize];
                bit_buf |= (code as u64) << bit_len;
                bit_len += len;
                while bit_len >= 8 {
                    stripe.push((bit_buf & 0xff) as u8);
                    bit_buf >>= 8;
                    bit_len -= 8;
                }
            }
            if bit_len > 0 {
                stripe.push((bit_buf & 0xff) as u8);
            }
            encoded_stripes.push(stripe);
        }

        let mut out = Vec::new();
        out.extend_from_slice(b"CompressedBG_MT\0");
        out.extend_from_slice(&width.to_le_bytes());
        out.extend_from_slice(&height.to_le_bytes());
        out.extend_from_slice(&stripe_height.to_le_bytes());
        out.extend_from_slice(&bpp.to_le_bytes());
        out.extend_from_slice(&[0u8; 16]);

        let mut offset = (0x30 + stripe_count * 4) as u32;
        for stripe in &encoded_stripes {
            out.extend_from_slice(&offset.to_le_bytes());
            offset += stripe.len() as u32;
        }
        for stripe in encoded_stripes {
            out.extend_from_slice(&stripe);
        }
        out
    }

    #[test]
    fn decodes_compressed_bg_mt_across_stripes_and_bit_depths() {
        let mut bgra = Vec::new();
        let mut expected_rgba = Vec::new();
        for y in 0..5u8 {
            for x in 0..3u8 {
                let r = x.wrapping_mul(40).wrapping_add(y.wrapping_mul(17));
                let g = y.wrapping_mul(50).wrapping_add(10);
                let b = 200u8.wrapping_sub(x.wrapping_mul(30));
                let a = if (x + y) % 2 == 0 { 255 } else { 128 };
                bgra.extend_from_slice(&[b, g, r, a]);
                expected_rgba.extend_from_slice(&[r, g, b, a]);
            }
        }
        let mt32 = encode_cbg_mt(3, 5, 2, 32, &bgra);
        assert_eq!(
            crate::image::detect_image_format(&mt32),
            crate::image::ImageFormat::CompressedBgMt
        );
        let info = crate::image::probe_image(&mt32).unwrap();
        assert_eq!(info.width, Some(3));
        assert_eq!(info.height, Some(5));
        assert_eq!(info.bpp, Some(32));
        assert_eq!(info.cbg.as_ref().unwrap().native_bitmap_format(), Some(2));
        let decoded32 = crate::image::decode_image(&mt32).unwrap();
        assert_eq!((decoded32.width, decoded32.height), (3, 5));
        assert_eq!(decoded32.rgba, expected_rgba);

        let bgr: Vec<u8> = (0..4 * 3 * 3).map(|i| ((i * 37) % 256) as u8).collect();
        let mt24 = encode_cbg_mt(4, 3, 2, 24, &bgr);
        let meta24 = crate::image::parse_cbg_metadata(&mt24).unwrap();
        assert_eq!(meta24.native_bitmap_format(), Some(1));
        let decoded24 = crate::image::decode_image(&mt24).unwrap();
        for (src, dst) in bgr.chunks_exact(3).zip(decoded24.rgba.chunks_exact(4)) {
            assert_eq!(dst, &[src[2], src[1], src[0], 0xff]);
        }
        let native24 = crate::image::decode_cbg_native_buffer(&mt24).unwrap();
        assert_eq!(native24.len(), 16 + 4 * 3 * 4);
        assert_eq!(u16::from_le_bytes([native24[4], native24[5]]), 32);
        assert_eq!(u16::from_le_bytes([native24[8], native24[9]]), 7);

        let gray = vec![0, 0, 12, 12, 0, 0, 0, 255, 128, 128, 0, 64];
        let mt8 = encode_cbg_mt(4, 3, 2, 8, &gray);
        assert_eq!(
            crate::image::parse_cbg_metadata(&mt8)
                .unwrap()
                .native_bitmap_format(),
            Some(3)
        );
        let decoded8 = crate::image::decode_image(&mt8).unwrap();
        for (&g, dst) in gray.iter().zip(decoded8.rgba.chunks_exact(4)) {
            assert_eq!(dst, &[g, g, g, 0xff]);
        }

        assert!(crate::image::decode_image(&mt8[..0x20]).is_err());
        let mut bad_offset = mt8.clone();
        bad_offset[0x30..0x34].copy_from_slice(&0xffff_ffffu32.to_le_bytes());
        assert!(crate::image::decode_image(&bad_offset).is_err());
    }

    #[test]
    fn decodes_large_compressed_bg_mt_in_parallel() {
        let (width, height, stripe_height) = (512u32, 260u32, 60u32);
        let mut bgra = Vec::with_capacity((width * height * 4) as usize);
        let mut expected_rgba = Vec::with_capacity((width * height * 4) as usize);
        for y in 0..height {
            for x in 0..width {
                let r = (x.wrapping_mul(3).wrapping_add(y)) as u8;
                let g = (y.wrapping_mul(5)) as u8;
                let b = (x ^ y) as u8;
                let a = if (x + y) % 3 == 0 { 255 } else { 192 };
                bgra.extend_from_slice(&[b, g, r, a]);
                expected_rgba.extend_from_slice(&[r, g, b, a]);
            }
        }
        let encoded = encode_cbg_mt(width, height, stripe_height, 32, &bgra);
        let decoded = crate::image::decode_image(&encoded).unwrap();
        assert_eq!((decoded.width, decoded.height), (width, height));
        assert_eq!(decoded.rgba, expected_rgba);
    }
}
