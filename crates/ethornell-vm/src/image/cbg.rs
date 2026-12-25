use crate::image::{DecodedImage, parse_cbg_metadata};
use crate::core::{EthornellError, Result};

pub(crate) mod bf_movie;
mod mt;
#[cfg(target_os = "vita")]
mod vita_idct;

pub fn decode_cbg(data: &[u8]) -> Result<DecodedImage> {
    if data.starts_with(b"CompressedBG_MT\0") {
        return mt::decode_cbg_mt(data);
    }
    let meta = parse_cbg_metadata(data)?;
    let version = meta.version.unwrap_or(0);
    if version > 2 {
        return Err(EthornellError::UnsupportedFormat(format!(
            "CBG version {version} decode is not implemented"
        )));
    }
    match (version, meta.bpp) {
        (1, 8 | 16 | 24 | 32) | (2, 8 | 24 | 32) => {}
        bpp => {
            return Err(EthornellError::UnsupportedFormat(format!(
                "CBG version/bpp {bpp:?} is not supported"
            )));
        }
    }

    let mut decoder = CbgV2Decoder::new(data)?;
    decoder.unpack()
}

/// sub_465880's decoded CBG buffer: the original 16-byte image descriptor
/// followed by native BGR/word/gray bytes. This deliberately avoids a display
/// RGBA round-trip for 16-bit data.
pub fn decode_native_buffer(data: &[u8]) -> Result<Vec<u8>> {
    if data.starts_with(b"CompressedBG_MT\0") {
        return mt::decode_cbg_mt_native_buffer(data);
    }
    let meta = parse_cbg_metadata(data)?;
    let mut decoder = CbgV2Decoder::new(data)?;
    let pixels = if meta.version.unwrap_or(0) < 2 {
        let raw = decoder.unpack_v1_pixels()?;
        if meta.bpp == 24 {
            raw.chunks_exact(3)
                .flat_map(|p| [p[0], p[1], p[2], 0])
                .collect()
        } else {
            raw
        }
    } else {
        let image = decode_cbg(data)?;
        match meta.bpp {
            8 => image.rgba.chunks_exact(4).map(|p| p[0]).collect(),
            24 => image
                .rgba
                .chunks_exact(4)
                .flat_map(|p| [p[2], p[1], p[0]])
                .collect(),
            32 => image
                .rgba
                .chunks_exact(4)
                .flat_map(|p| [p[2], p[1], p[0], p[3]])
                .collect(),
            _ => unreachable!("decode_cbg validates bit depth"),
        }
    };
    let mut output = data[16..32].to_vec();
    if meta.version.unwrap_or(0) < 2 && meta.bpp == 24 {
        output[4..6].copy_from_slice(&32u16.to_le_bytes());
        output[8..10].copy_from_slice(&7u16.to_le_bytes());
    }
    output.extend_from_slice(&pixels);
    // The v2 24-bit target reports a four-byte allocation even though its
    // decoder writes packed BGR. Its uninitialized tail is zero-filled here.
    let bytes_per_pixel = if meta.bpp == 24 { 4 } else { meta.bpp / 8 };
    output.resize(
        16 + meta.width as usize * meta.height as usize * bytes_per_pixel as usize,
        0,
    );
    Ok(output)
}

fn pixels_to_rgba(sampled: &[u8], width: u32, height: u32, bpp: u32) -> Result<DecodedImage> {
    let mut rgba = vec![0u8; width as usize * height as usize * 4];
    let dst_pixels = rgba.as_chunks_mut::<4>().0;
    match bpp {
        32 => {
            for (src, dst) in sampled.as_chunks::<4>().0.iter().zip(dst_pixels) {
                *dst = [src[2], src[1], src[0], src[3]];
            }
        }
        24 => {
            for (src, dst) in sampled.as_chunks::<3>().0.iter().zip(dst_pixels) {
                *dst = [src[2], src[1], src[0], 0xff];
            }
        }
        8 => {
            for (&g, dst) in sampled.iter().zip(dst_pixels) {
                *dst = [g, g, g, 0xff];
            }
        }
        16 => {
            for (src, dst) in sampled.as_chunks::<2>().0.iter().zip(dst_pixels) {
                let pixel = u16::from_le_bytes(*src);
                let blue = ((pixel & 0x1f) as u32 * 255 / 31) as u8;
                let green = (((pixel >> 5) & 0x3f) as u32 * 255 / 63) as u8;
                let red = (((pixel >> 11) & 0x1f) as u32 * 255 / 31) as u8;
                *dst = [red, green, blue, 0xff];
            }
        }
        _ => {
            return Err(EthornellError::UnsupportedFormat(format!(
                "CBG bpp {bpp} is not supported"
            )));
        }
    }
    Ok(DecodedImage {
        width,
        height,
        rgba,
    })
}

#[derive(Debug, Clone)]
struct CbgHeader {
    width: u32,
    height: u32,
    bpp: u32,
    version: u32,
    intermediate_length: u32,
    enc_length: u32,
    check_sum: u8,
    check_xor: u8,
}

struct CbgV2Decoder<'a> {
    input: Reader<'a>,
    header: CbgHeader,
    key: u32,
}

impl<'a> CbgV2Decoder<'a> {
    fn new(data: &'a [u8]) -> Result<Self> {
        if data.len() < 0x30 || !data.starts_with(b"CompressedBG___") {
            return Err(EthornellError::UnsupportedFormat(
                "missing CompressedBG___ header".into(),
            ));
        }
        let meta = parse_cbg_metadata(data)?;
        let key = meta.key.unwrap_or(0);
        Ok(Self {
            input: Reader::at(data, 0x30),
            header: CbgHeader {
                width: meta.width,
                height: meta.height,
                bpp: meta.bpp,
                version: meta.version.unwrap_or(0),
                intermediate_length: meta.intermediate_length.unwrap_or(0),
                enc_length: meta.encoded_length.unwrap_or(0),
                check_sum: meta.checksum.unwrap_or(0) as u8,
                check_xor: meta.xor_check.unwrap_or(0) as u8,
            },
            key,
        })
    }

    fn unpack(&mut self) -> Result<DecodedImage> {
        if self.header.version < 2 {
            return self.unpack_v1();
        }
        self.unpack_v2()
    }

    fn unpack_v1_pixels(&mut self) -> Result<Vec<u8>> {
        let encoded = self.read_encoded()?;
        let mut encoded_reader = Reader::new(&encoded);
        let weights = Self::read_weight_table(&mut encoded_reader, 0x100)?;
        let tree = HuffmanTree::new(&weights, false);
        let mut packed = vec![0u8; self.header.intermediate_length as usize];
        tree.decode_v1_bytes(self.input.remaining(), &mut packed)?;

        let pixel_size = (self.header.bpp / 8) as usize;
        if pixel_size == 0 {
            return Err(EthornellError::Parse("CBG v1 pixel size is zero".into()));
        }
        let stride = self.header.width as usize * pixel_size;
        let mut sampled = vec![0u8; stride * self.header.height as usize];
        Self::unpack_zeros(&packed, &mut sampled);
        Self::reverse_average_sampling(
            &mut sampled,
            self.header.width as usize,
            self.header.height as usize,
            stride,
            pixel_size,
        );
        Ok(sampled)
    }

    fn unpack_v1(&mut self) -> Result<DecodedImage> {
        let sampled = self.unpack_v1_pixels()?;
        pixels_to_rgba(
            &sampled,
            self.header.width,
            self.header.height,
            self.header.bpp,
        )
    }

    fn unpack_v2(&mut self) -> Result<DecodedImage> {
        if self.header.enc_length < 0x80 {
            return Err(EthornellError::Parse(format!(
                "invalid CBG v2 encoded length: {}",
                self.header.enc_length
            )));
        }
        let dct_data = self.read_encoded()?;
        let mut dct = [[0.0f32; 64]; 2];
        for i in 0..0x80usize {
            dct[i >> 6][i & 0x3f] = dct_data[i] as f32 * DCT_TABLE[i & 0x3f];
        }

        let base_offset = self.input.pos;
        let tree1 = HuffmanTree::new(&Self::read_weight_table(&mut self.input, 0x10)?, true);
        let tree2 = HuffmanTree::new(&Self::read_weight_table(&mut self.input, 0xb0)?, true);
        let width = ((self.header.width as i32 + 7) & !7).max(8);
        let height = ((self.header.height as i32 + 7) & !7).max(8);
        let y_blocks = height / 8;

        // sub_49D7B0 reads y_blocks + 1 offsets, counted from the start of
        // the weight tables. The engine's own encoder (sub_49C200) writes
        // only y_blocks of them for 24-bit images, so strips are addressed
        // from that start rather than from the end of the table.
        let mut offsets = Vec::with_capacity((y_blocks + 1) as usize);
        for _ in 0..=y_blocks {
            offsets.push(self.input.read_i32()?);
        }
        let input = &self.input.data[base_offset..];
        let pad_skip = ((width >> 3) + 7) >> 3;
        let allocation_bytes = (width as usize)
            .checked_mul(height as usize)
            .and_then(|pixels| pixels.checked_mul(4))
            .ok_or_else(|| EthornellError::Parse("CBG pixel buffer size overflows".into()))?;
        let mut output = Vec::new();
        output.try_reserve_exact(allocation_bytes).map_err(|err| {
            EthornellError::Other(format!(
                "allocating {width}x{height} CBG pixels failed: {err}"
            ))
        })?;
        output.resize(allocation_bytes, 0);
        let block_decoder = BlockDecoder {
            input: &input,
            bpp: self.header.bpp as i32,
            width,
            tree1,
            tree2,
            dct,
        };

        let strip_bytes = (width as usize) * 32;
        let max_workers = {
            #[cfg(target_os = "vita")]
            {
                3usize
            }
            #[cfg(not(target_os = "vita"))]
            {
                std::thread::available_parallelism()
                    .map(|n| n.get())
                    .unwrap_or(1)
                    .min(8)
            }
        };
        let worker_count = if max_workers > 1 && y_blocks >= 16 && allocation_bytes >= 256 * 1024 {
            max_workers.min((y_blocks as usize) / 4).max(1)
        } else {
            1
        };

        let decode_strip_range =
            |start_block: i32, end_block: i32, out_slice: &mut [u8]| -> Result<()> {
                let mut color_data = Vec::new();
                let mut local_dst = 0i32;
                for i in start_block..end_block {
                    let block_offset = offsets[i as usize] + pad_skip;
                    let next_offset = if i + 1 == y_blocks {
                        input.len() as i32
                    } else {
                        offsets[(i + 1) as usize]
                    };
                    if block_offset >= 0 && next_offset > block_offset {
                        block_decoder.unpack_block_reusing(
                            block_offset,
                            next_offset - block_offset,
                            local_dst,
                            out_slice,
                            &mut color_data,
                        )?;
                    }
                    local_dst += width * 32;
                }
                Ok(())
            };

        if worker_count <= 1 {
            decode_strip_range(0, y_blocks, &mut output)?;
        } else {
            // Dynamic 4-strip work queue balances uneven sprite density (e.g.
            // transparent top/bottom margins) and naturally falls back to the
            // calling thread if spawning a worker fails.
            let strips_per_job = 4usize;
            let job_bytes = strips_per_job * strip_bytes;
            let jobs: std::sync::Mutex<Vec<(i32, i32, &mut [u8])>> = std::sync::Mutex::new(
                output
                    .chunks_mut(job_bytes)
                    .enumerate()
                    .map(|(job_idx, slice)| {
                        let start = (job_idx * strips_per_job) as i32;
                        let end = ((job_idx + 1) * strips_per_job).min(y_blocks as usize) as i32;
                        (start, end, slice)
                    })
                    .rev()
                    .collect(),
            );
            let run_worker = || -> Result<()> {
                let mut color_data = Vec::new();
                loop {
                    let job = {
                        let mut guard = jobs.lock().unwrap_or_else(|e| e.into_inner());
                        guard.pop()
                    };
                    let Some((start_block, end_block, out_slice)) = job else {
                        break;
                    };
                    let mut local_dst = 0i32;
                    for i in start_block..end_block {
                        let block_offset = offsets[i as usize] + pad_skip;
                        let next_offset = if i + 1 == y_blocks {
                            input.len() as i32
                        } else {
                            offsets[(i + 1) as usize]
                        };
                        if block_offset >= 0 && next_offset > block_offset {
                            block_decoder.unpack_block_reusing(
                                block_offset,
                                next_offset - block_offset,
                                local_dst,
                                out_slice,
                                &mut color_data,
                            )?;
                        }
                        local_dst += width * 32;
                    }
                }
                Ok(())
            };
            let mut results: Vec<Result<()>> = Vec::with_capacity(worker_count);
            std::thread::scope(|scope| {
                let mut handles = Vec::with_capacity(worker_count.saturating_sub(1));
                for _ in 0..worker_count.saturating_sub(1) {
                    if let Ok(handle) = std::thread::Builder::new()
                        .stack_size(128 * 1024)
                        .spawn_scoped(scope, || run_worker())
                    {
                        handles.push(handle);
                    }
                }
                results.push(run_worker());
                for handle in handles {
                    match handle.join() {
                        Ok(res) => results.push(res),
                        Err(_) => results.push(Err(EthornellError::Other(
                            "CBG v2 worker thread panicked".into(),
                        ))),
                    }
                }
            });
            for res in results {
                res?;
            }
        }

        let has_alpha = if self.header.bpp == 32 {
            block_decoder.unpack_alpha(offsets[y_blocks as usize], &mut output)?
        } else {
            false
        };
        if !has_alpha {
            for alpha in output.chunks_exact_mut(4).map(|px| &mut px[3]) {
                *alpha = 0xff;
            }
        }

        let row_bytes = self.header.width as usize * 4;
        let decoded_bytes = row_bytes * self.header.height as usize;
        let padded_row_bytes = width as usize * 4;
        if row_bytes != padded_row_bytes {
            for y in 0..self.header.height as usize {
                let src = y * padded_row_bytes;
                let dst = y * row_bytes;
                output.copy_within(src..src + row_bytes, dst);
            }
        }
        output.truncate(decoded_bytes);

        Ok(DecodedImage {
            width: self.header.width,
            height: self.header.height,
            rgba: output,
        })
    }

    // Both v1 and MT expand into fresh, zero-filled pixels. Each literal
    // run is followed by a count of zeros that can be skipped in place
    fn unpack_zeros(mut input: &[u8], mut output: &mut [u8]) {
        fn count(input: &mut &[u8]) -> Option<usize> {
            let mut len = 0;
            for shift in (0..usize::BITS).step_by(7) {
                let (&byte, rest) = input.split_first()?;
                *input = rest;
                let part = usize::from(byte & 0x7f);
                if part > usize::MAX >> shift {
                    return None;
                }
                len |= part << shift;
                if byte < 128 {
                    return Some(len);
                }
            }
            None
        }

        while !output.is_empty() {
            let Some(n) = count(&mut input) else { return };
            // A fixed-size copy avoids a variable-length memcpy for short
            // runs. Clear the excess even if the next count is truncated
            if n <= 16 && input.len() >= 16 && output.len() >= 32 {
                output[..16].copy_from_slice(&input[..16]);
                output[n..n + 16].fill(0);
            } else if n <= input.len() && n <= output.len() {
                output[..n].copy_from_slice(&input[..n]);
            } else {
                return;
            }
            input = &input[n..];
            let tail = &mut output[n..];
            let Some(zeros) = count(&mut input) else {
                return;
            };
            let Some(remaining) = tail.get_mut(zeros..) else {
                return;
            };
            output = remaining;
        }
    }

    fn reverse_average_sampling(
        output: &mut [u8],
        width: usize,
        height: usize,
        stride: usize,
        pixel_size: usize,
    ) {
        if width == 0 || height == 0 {
            return;
        }
        // First row: only left neighbor exists.
        if pixel_size == 1 {
            let mut left = output[0];
            for px in &mut output[1..width] {
                left = px.wrapping_add(left);
                *px = left;
            }
        } else {
            for x in 1..width {
                let pixel = x * pixel_size;
                for p in 0..pixel_size {
                    output[pixel + p] =
                        output[pixel + p].wrapping_add(output[pixel + p - pixel_size]);
                }
            }
        }
        // Remaining rows: x == 0 uses top neighbor, x > 0 uses average of left and top.
        match pixel_size {
            1 => {
                for y in 1..height {
                    let (head, tail) = output.split_at_mut(y * stride);
                    let prev = &head[(y - 1) * stride..(y - 1) * stride + width];
                    let curr = &mut tail[..width];
                    let mut left = curr[0].wrapping_add(prev[0]);
                    curr[0] = left;
                    for (c, &up) in curr[1..].iter_mut().zip(&prev[1..]) {
                        left = c.wrapping_add(((u16::from(left) + u16::from(up)) >> 1) as u8);
                        *c = left;
                    }
                }
            }
            4 => {
                for y in 1..height {
                    let line = y * stride;
                    let prev = line - stride;
                    for p in 0..4 {
                        output[line + p] = output[line + p].wrapping_add(output[prev + p]);
                    }
                    let mut p = line + 4;
                    let mut up = prev + 4;
                    for _ in 1..width {
                        output[p] = output[p].wrapping_add(
                            ((u16::from(output[p - 4]) + u16::from(output[up])) >> 1) as u8,
                        );
                        output[p + 1] = output[p + 1].wrapping_add(
                            ((u16::from(output[p - 3]) + u16::from(output[up + 1])) >> 1) as u8,
                        );
                        output[p + 2] = output[p + 2].wrapping_add(
                            ((u16::from(output[p - 2]) + u16::from(output[up + 2])) >> 1) as u8,
                        );
                        output[p + 3] = output[p + 3].wrapping_add(
                            ((u16::from(output[p - 1]) + u16::from(output[up + 3])) >> 1) as u8,
                        );
                        p += 4;
                        up += 4;
                    }
                }
            }
            3 => {
                for y in 1..height {
                    let line = y * stride;
                    let prev = line - stride;
                    for p in 0..3 {
                        output[line + p] = output[line + p].wrapping_add(output[prev + p]);
                    }
                    let mut p = line + 3;
                    let mut up = prev + 3;
                    for _ in 1..width {
                        output[p] = output[p].wrapping_add(
                            ((u16::from(output[p - 3]) + u16::from(output[up])) >> 1) as u8,
                        );
                        output[p + 1] = output[p + 1].wrapping_add(
                            ((u16::from(output[p - 2]) + u16::from(output[up + 1])) >> 1) as u8,
                        );
                        output[p + 2] = output[p + 2].wrapping_add(
                            ((u16::from(output[p - 1]) + u16::from(output[up + 2])) >> 1) as u8,
                        );
                        p += 3;
                        up += 3;
                    }
                }
            }
            _ => {
                for y in 1..height {
                    let line = y * stride;
                    let prev = line - stride;
                    for p in 0..pixel_size {
                        output[line + p] = output[line + p].wrapping_add(output[prev + p]);
                    }
                    for x in 1..width {
                        let pixel = line + x * pixel_size;
                        let up = prev + x * pixel_size;
                        for p in 0..pixel_size {
                            let avg = (u16::from(output[pixel + p - pixel_size])
                                + u16::from(output[up + p]))
                                >> 1;
                            output[pixel + p] = output[pixel + p].wrapping_add(avg as u8);
                        }
                    }
                }
            }
        }
    }

    fn read_encoded(&mut self) -> Result<Vec<u8>> {
        let mut output = self
            .input
            .read_bytes(self.header.enc_length as usize)?
            .to_vec();
        let mut sum = 0u8;
        let mut xor = 0u8;
        for byte in &mut output {
            *byte = byte.wrapping_sub(self.update_key());
            sum = sum.wrapping_add(*byte);
            xor ^= *byte;
        }
        if sum != self.header.check_sum || xor != self.header.check_xor {
            return Err(EthornellError::Parse(format!(
                "CBG checksum mismatch: sum={sum} expected={} xor={xor} expected={}",
                self.header.check_sum, self.header.check_xor
            )));
        }
        Ok(output)
    }

    fn update_key(&mut self) -> u8 {
        let v0 = 20021u32.wrapping_mul(self.key & 0xffff);
        let mut v1 = self.key >> 16;
        v1 = v1
            .wrapping_mul(20021)
            .wrapping_add(self.key.wrapping_mul(346));
        v1 = v1.wrapping_add(v0 >> 16) & 0xffff;
        self.key = (v1 << 16).wrapping_add(v0 & 0xffff).wrapping_add(1);
        v1 as u8
    }

    fn read_int(input: &mut Reader<'_>) -> Result<i32> {
        let mut value = 0i32;
        let mut code_length = 0;
        loop {
            let code = input.read_i8()?;
            if code_length >= 32 {
                return Err(EthornellError::Parse("CBG variable int is too long".into()));
            }
            value |= ((code & 0x7f) as i32) << code_length;
            code_length += 7;
            if code & -128 == 0 {
                break;
            }
        }
        Ok(value)
    }

    fn read_weight_table(input: &mut Reader<'_>, length: usize) -> Result<Vec<u32>> {
        let mut weights = Vec::with_capacity(length);
        for _ in 0..length {
            weights.push(Self::read_int(input)? as u32);
        }
        Ok(weights)
    }
}

struct BlockDecoder<'a> {
    input: &'a [u8],
    bpp: i32,
    width: i32,
    tree1: HuffmanTree,
    tree2: HuffmanTree,
    dct: [[f32; 64]; 2],
}

impl BlockDecoder<'_> {
    #[cfg(test)]
    fn unpack_block(&self, offset: i32, length: i32, dst: i32, output: &mut [u8]) -> Result<()> {
        let mut color_data = Vec::new();
        self.unpack_block_reusing(offset, length, dst, output, &mut color_data)
    }

    fn unpack_block_reusing(
        &self,
        offset: i32,
        length: i32,
        dst: i32,
        output: &mut [u8],
        color_data: &mut Vec<i16>,
    ) -> Result<()> {
        let start = offset as usize;
        let end = offset.saturating_add(length) as usize;
        if end > self.input.len() || start >= end {
            return Ok(());
        }
        let mut reader = MsbBitStream::new(Reader::new(&self.input[start..end]));
        let block_size = CbgV2Decoder::read_int(&mut reader.input)?;
        if block_size == -1 {
            return Ok(());
        }
        if block_size < 0 || block_size as usize > 128 * 1024 * 1024 {
            return Err(EthornellError::Parse(format!(
                "invalid CBG block size: {block_size}"
            )));
        }

        // The codes run to the strip's last bit, as the target reads them
        // (sub_49FB40, sub_49FD70): the reader may already hold the last byte
        // while bits of it are still unread.
        let strip_bits = reader.input.data.len() * 8;
        color_data.clear();
        color_data.resize(block_size as usize, 0);
        let mut acc = 0i32;
        let mut i = 0i32;
        while i < block_size && reader.bits_used() < strip_bits {
            let count = self.tree1.decode_token(&mut reader)?;
            if count != 0 {
                let mut v = reader.get_bits(count as u32)? as i32;
                if (v >> (count - 1)) == 0 {
                    v = (-1 << count | v) + 1;
                }
                acc += v;
            }
            color_data[i as usize] = acc as i16;
            i += 64;
        }
        if (reader.cached_bits & 7) != 0 {
            reader.get_bits(reader.cached_bits & 7)?;
        }

        i = 0;
        while i < block_size && reader.bits_used() < strip_bits {
            let mut index = 1usize;
            while index < 64 && reader.bits_used() < strip_bits {
                let code = self.tree2.decode_token(&mut reader)?;
                if code == 0 {
                    break;
                }
                if code == 0xf {
                    index += 0x10;
                    continue;
                }
                index += code & 0xf;
                if index >= BLOCK_FILL_ORDER.len() {
                    break;
                }
                let bits = code >> 4;
                let mut v = reader.get_bits(bits as u32)? as i32;
                if bits != 0 && (v >> (bits - 1)) == 0 {
                    v = (-1 << bits | v) + 1;
                }
                let data_index = i as usize + BLOCK_FILL_ORDER[index] as usize;
                if data_index < color_data.len() {
                    color_data[data_index] = v as i16;
                }
                index += 1;
            }
            i += 64;
        }

        if self.bpp == 8 {
            self.decode_grayscale(color_data, dst, output)
        } else {
            self.decode_rgb(color_data, dst, output)
        }
    }

    fn decode_rgb(&self, data: &[i16], dst: i32, output: &mut [u8]) -> Result<()> {
        let block_count = self.width / 8;
        let row_stride = self.width as usize * 4;
        let plane_stride = (self.width * 8) as usize;
        let rgb = |[cy, cb, cr]: [i16; 3]| {
            let cy = f32::from(cy);
            let cb = f32::from(cb);
            let cr = f32::from(cr);
            let r = cy + 1.402f32 * cr - 178.956f32;
            let g = cy - 0.34414f32 * cb - 0.71414f32 * cr + 135.95984f32;
            let b = cy + 1.772f32 * cb - 226.316f32;
            [
                Self::float_to_byte(r),
                Self::float_to_byte(g),
                Self::float_to_byte(b),
            ]
        };
        let mut dst = dst as usize;
        for i in 0..block_count {
            let mut src = (i * 64) as usize;
            let mut ycbcr_block = [[0i16; 3]; 64];
            for channel in 0..3 {
                self.decode_dct(channel, data, src, &mut ycbcr_block)?;
                src += plane_stride;
            }
            let out_end = dst + 7 * row_stride + 32;
            if out_end <= output.len() {
                for y in 0..8usize {
                    let row = &mut output[dst + y * row_stride..dst + y * row_stride + 32];
                    let block_row = &ycbcr_block[y * 8..y * 8 + 8];
                    for (px, &ycbcr) in row.as_chunks_mut::<4>().0.iter_mut().zip(block_row) {
                        px[..3].copy_from_slice(&rgb(ycbcr));
                    }
                }
            } else {
                for (j, &ycbcr) in ycbcr_block.iter().enumerate() {
                    let y = j >> 3;
                    let x = j & 7;
                    let p = y * row_stride + x * 4 + dst;
                    if p + 2 < output.len() {
                        output[p..p + 3].copy_from_slice(&rgb(ycbcr));
                    }
                }
            }
            dst += 32;
        }
        Ok(())
    }

    fn decode_grayscale(&self, data: &[i16], dst: i32, output: &mut [u8]) -> Result<()> {
        let block_count = self.width / 8;
        let mut dst = dst as usize;
        let mut src = 0usize;
        for _ in 0..block_count {
            let mut ycbcr_block = [[0i16; 3]; 64];
            self.decode_dct(0, data, src, &mut ycbcr_block)?;
            src += 64;
            for (j, block) in ycbcr_block.iter().enumerate() {
                let y = j >> 3;
                let x = j & 7;
                let p = (y * self.width as usize + x) * 4 + dst;
                if p + 2 < output.len() {
                    let value = block[0] as u8;
                    output[p] = value;
                    output[p + 1] = value;
                    output[p + 2] = value;
                }
            }
            dst += 32;
        }
        Ok(())
    }

    fn unpack_alpha(&self, offset: i32, output: &mut [u8]) -> Result<bool> {
        if offset < 0 || offset as usize >= self.input.len() {
            return Ok(false);
        }
        let mut input = Reader::new(&self.input[offset as usize..]);
        if input.read_i32()? != 1 {
            return Ok(false);
        }
        let mut dst = 3usize;
        let mut ctl = 1i32 << 1;
        while dst < output.len() {
            ctl >>= 1;
            if ctl == 1 {
                ctl = input.read_u8()? as i32 | 0x100;
            }
            if (ctl & 1) != 0 {
                let v = input.read_u16()? as i32;
                let mut x = v & 0x3f;
                if x > 0x1f {
                    x |= -0x40;
                }
                let mut y = (v >> 6) & 7;
                if y != 0 {
                    y |= -8;
                }
                let count = ((v >> 9) & 0x7f) + 3;
                let src = dst as isize + (x as isize + y as isize * self.width as isize) * 4;
                if src < 0 || src >= dst as isize {
                    return Ok(true);
                }
                let mut src = src as usize;
                for _ in 0..count {
                    if dst >= output.len() || src >= output.len() {
                        break;
                    }
                    output[dst] = output[src];
                    src += 4;
                    dst += 4;
                }
            } else {
                output[dst] = input.read_u8()?;
                dst += 4;
            }
        }
        Ok(true)
    }

    fn decode_dct(
        &self,
        channel: usize,
        data: &[i16],
        src: usize,
        output: &mut [[i16; 3]; 64],
    ) -> Result<()> {
        let Some(coefficients) = data.get(src..).and_then(|data| data.first_chunk::<64>()) else {
            return Ok(());
        };
        let d = if channel > 0 { 1 } else { 0 };
        if coefficients[1..]
            .iter()
            .all(|&coefficient| coefficient == 0)
        {
            let sample = Self::float_to_short(f32::from(coefficients[0]) * self.dct[d][0]);
            for pixel in output {
                pixel[channel] = sample;
            }
            return Ok(());
        }
        #[cfg(target_os = "vita")]
        vita_idct::decode(coefficients, &self.dct[d], channel, output);
        #[cfg(not(target_os = "vita"))]
        Self::decode_dct_scalar(coefficients, &self.dct[d], channel, output);
        Ok(())
    }

    #[cfg(any(not(target_os = "vita"), test))]
    fn decode_dct_scalar(
        data: &[i16; 64],
        quant: &[f32; 64],
        channel: usize,
        output: &mut [[i16; 3]; 64],
    ) {
        let mut tmp = [[0f32; 8]; 8];
        for i in 0..8 {
            if data[8 + i] == 0
                && data[16 + i] == 0
                && data[24 + i] == 0
                && data[32 + i] == 0
                && data[40 + i] == 0
                && data[48 + i] == 0
                && data[56 + i] == 0
            {
                let t = data[i] as f32 * quant[i];
                for row in &mut tmp {
                    row[i] = t;
                }
                continue;
            }
            let v1 = data[i] as f32 * quant[i];
            let v2 = data[8 + i] as f32 * quant[8 + i];
            let v3 = data[16 + i] as f32 * quant[16 + i];
            let v4 = data[24 + i] as f32 * quant[24 + i];
            let v5 = data[32 + i] as f32 * quant[32 + i];
            let v6 = data[40 + i] as f32 * quant[40 + i];
            let v7 = data[48 + i] as f32 * quant[48 + i];
            let v8 = data[56 + i] as f32 * quant[56 + i];
            let v10 = v1 + v5;
            let v11 = v1 - v5;
            let v12 = v3 + v7;
            let v13 = (v3 - v7) * 1.414213562f32 - v12;
            let v1 = v10 + v12;
            let v7 = v10 - v12;
            let v3 = v11 + v13;
            let v5 = v11 - v13;
            let v14 = v2 + v8;
            let v15 = v2 - v8;
            let v16 = v6 + v4;
            let v17 = v6 - v4;
            let v8 = v14 + v16;
            let v11 = (v14 - v16) * 1.414213562f32;
            let v9 = (v17 + v15) * 1.847759065f32;
            let v10 = 1.082392200f32 * v15 - v9;
            let v13 = -2.613125930f32 * v17 + v9;
            let v6 = v13 - v8;
            let v4 = v11 - v6;
            let v2 = v10 + v4;
            tmp[0][i] = v1 + v8;
            tmp[1][i] = v3 + v6;
            tmp[2][i] = v5 + v4;
            tmp[3][i] = v7 - v2;
            tmp[4][i] = v7 + v2;
            tmp[5][i] = v5 - v4;
            tmp[6][i] = v3 - v6;
            tmp[7][i] = v1 - v8;
        }

        let mut dst = 0;
        for row in &tmp {
            if row[1..].iter().all(|&coefficient| coefficient == 0.0) {
                let sample = Self::float_to_short(row[0]);
                for pixel in &mut output[dst..dst + 8] {
                    pixel[channel] = sample;
                }
                dst += 8;
                continue;
            }
            let v10 = row[0] + row[4];
            let v11 = row[0] - row[4];
            let v12 = row[2] + row[6];
            let v13 = row[2] - row[6];
            let v14 = row[1] + row[7];
            let v15 = row[1] - row[7];
            let v16 = row[5] + row[3];
            let v17 = row[5] - row[3];
            let v13 = 1.414213562f32 * v13 - v12;
            let v1 = v10 + v12;
            let v7 = v10 - v12;
            let v3 = v11 + v13;
            let v5 = v11 - v13;
            let v8 = v14 + v16;
            let v11 = (v14 - v16) * 1.414213562f32;
            let v9 = (v17 + v15) * 1.847759065f32;
            let v10 = v9 - v15 * 1.082392200f32;
            let v13 = v9 - v17 * 2.613125930f32;
            let v6 = v13 - v8;
            let v4 = v11 - v6;
            let v2 = v10 - v4;
            output[dst][channel] = Self::float_to_short(v1 + v8);
            output[dst + 1][channel] = Self::float_to_short(v3 + v6);
            output[dst + 2][channel] = Self::float_to_short(v5 + v4);
            output[dst + 3][channel] = Self::float_to_short(v7 + v2);
            output[dst + 4][channel] = Self::float_to_short(v7 - v2);
            output[dst + 5][channel] = Self::float_to_short(v5 - v4);
            output[dst + 6][channel] = Self::float_to_short(v3 - v6);
            output[dst + 7][channel] = Self::float_to_short(v1 - v8);
            dst += 8;
        }
    }

    fn float_to_short(f: f32) -> i16 {
        let a = 0x80 + ((f as i32) >> 3);
        if a <= 0 {
            0
        } else if a <= 0xff {
            a as i16
        } else if a < 0x180 {
            0xff
        } else {
            0
        }
    }

    fn float_to_byte(f: f32) -> u8 {
        if f >= 255.0 {
            0xff
        } else if f <= 0.0 {
            0
        } else {
            f as u8
        }
    }
}

#[derive(Debug)]
struct HuffmanNode {
    valid: bool,
    is_parent: bool,
    weight: u32,
    left_index: usize,
    right_index: usize,
}

const CBG_LUT_BITS: u32 = 10;
const CBG_LUT_SIZE: usize = 1 << CBG_LUT_BITS;
const CBG_LUT_INVALID: u32 = u32::MAX;

#[derive(Debug)]
struct HuffmanTree {
    nodes: Vec<HuffmanNode>,
    lut: Box<[u32; CBG_LUT_SIZE]>,
}

// A v1 lookup can emit up to four bytes from the next 12 bits
const V1_PREFIX_BITS: u32 = 12;

// Eight-byte entries allow a single scaled index into the table
#[derive(Clone, Copy, Default)]
#[repr(align(4))]
struct V1Prefix {
    bytes: [u8; 4],
    len: u8,
    bits: u8,
}

impl HuffmanTree {
    fn build_lut(nodes: &[HuffmanNode]) -> Box<[u32; CBG_LUT_SIZE]> {
        let mut lut = Box::new([CBG_LUT_INVALID; CBG_LUT_SIZE]);
        if let Some(root) = nodes.len().checked_sub(1) {
            Self::fill_lut(nodes, root, 0, 0, &mut lut);
        }
        lut
    }

    fn fill_lut(
        nodes: &[HuffmanNode],
        node_idx: usize,
        prefix: usize,
        depth: u32,
        lut: &mut [u32; CBG_LUT_SIZE],
    ) {
        let Some(node) = nodes.get(node_idx) else {
            return;
        };
        if !node.is_parent {
            let entry = ((node_idx as u32) << 8) | depth;
            let shift = CBG_LUT_BITS - depth;
            let base = prefix << shift;
            let count = 1usize << shift;
            lut[base..base + count].fill(entry);
            return;
        }
        if depth == CBG_LUT_BITS {
            lut[prefix] = 0x8000_0000 | (node_idx as u32);
            return;
        }
        Self::fill_lut(nodes, node.left_index, prefix << 1, depth + 1, lut);
        Self::fill_lut(nodes, node.right_index, (prefix << 1) | 1, depth + 1, lut);
    }

    fn new(weights: &[u32], v2: bool) -> Self {
        let mut nodes = Vec::with_capacity(weights.len() * 2);
        let mut root_weight = 0u32;
        for &weight in weights {
            nodes.push(HuffmanNode {
                valid: weight != 0,
                is_parent: false,
                weight,
                left_index: 0,
                right_index: 0,
            });
            root_weight = root_weight.wrapping_add(weight);
        }
        if root_weight == 0 {
            nodes.push(HuffmanNode {
                valid: true,
                is_parent: true,
                weight: 0,
                left_index: 0,
                right_index: 0,
            });
            let lut = Self::build_lut(&nodes);
            return Self { nodes, lut };
        }
        let mut child = [0usize; 2];
        loop {
            let mut weight = 0u32;
            for i in 0..2usize {
                let mut min_weight = u32::MAX;
                child[i] = usize::MAX;
                let mut n = 0usize;
                if v2 {
                    while n < nodes.len() {
                        if nodes[n].valid {
                            min_weight = nodes[n].weight;
                            child[i] = n;
                            n += 1;
                            break;
                        }
                        n += 1;
                    }
                    n = n.max(i + 1);
                }
                while n < nodes.len() {
                    if nodes[n].valid && nodes[n].weight < min_weight {
                        min_weight = nodes[n].weight;
                        child[i] = n;
                    }
                    n += 1;
                }
                if child[i] == usize::MAX {
                    continue;
                }
                nodes[child[i]].valid = false;
                weight = weight.wrapping_add(nodes[child[i]].weight);
            }
            nodes.push(HuffmanNode {
                valid: true,
                is_parent: true,
                weight,
                left_index: child[0],
                right_index: child[1],
            });
            if weight >= root_weight {
                break;
            }
        }
        let lut = Self::build_lut(&nodes);
        Self { nodes, lut }
    }

    fn v1_prefixes(&self) -> Vec<V1Prefix> {
        let mut table = vec![V1Prefix::default(); 1 << V1_PREFIX_BITS];
        self.fill_prefixes(self.nodes.len() - 1, &mut table, V1Prefix::default(), 0);
        table
    }

    // The next bit selects a half of the table. Record only whole codes,
    // so any unfinished code starts the next lookup or tree walk
    fn fill_prefixes(&self, node: usize, table: &mut [V1Prefix], mut entry: V1Prefix, depth: u8) {
        let Some(mut branch) = self.nodes.get(node) else {
            // A tree with just one symbol has no right child
            table.fill(entry);
            return;
        };
        if !branch.is_parent {
            entry.bytes[usize::from(entry.len)] = node as u8;
            entry.len += 1;
            entry.bits = depth;
            branch = self.nodes.last().unwrap();
        }
        if table.len() == 1 || usize::from(entry.len) == entry.bytes.len() {
            table.fill(entry);
            return;
        }
        let (left, right) = table.split_at_mut(table.len() / 2);
        self.fill_prefixes(branch.left_index, left, entry, depth + 1);
        self.fill_prefixes(branch.right_index, right, entry, depth + 1);
    }

    /// Tight 32-bit-register Huffman byte decoder for CBG v1 streams.
    /// Keeps bit buffer state in local 32-bit registers so 32-bit ARM targets
    /// avoid 64-bit variable shifts and per-byte `Result` plumbing.
    fn decode_v1_bytes(&self, data: &[u8], out: &mut [u8]) -> Result<()> {
        let lut = &*self.lut;
        let len = data.len();
        let mut pos = 0usize;
        let mut bits = 0u32;
        let mut cached = 0u32;

        // Building the table pays off on longer streams with short codes
        // Use the input size to estimate whether two codes fit in 12 bits
        let mut written = 0;
        if out.len() >= 32 * 1024 && data.len() <= out.len() / 4 * 3 {
            let prefixes = self.v1_prefixes();
            while let Some(room) = out[written..].first_chunk_mut::<8>() {
                // Two lookups consume at most 24 bits. Count only the whole
                // bytes that fit. Any partial byte is read again next time
                if cached < 2 * V1_PREFIX_BITS {
                    let Some(chunk) = data[pos..].first_chunk::<4>() else {
                        break;
                    };
                    bits |= u32::from_be_bytes(*chunk) >> cached;
                    let bytes = (32 - cached) / 8;
                    pos += bytes as usize;
                    cached += bytes * 8;
                }
                let mut n = 0;
                for _ in 0..2 {
                    let entry = prefixes[(bits >> (32 - V1_PREFIX_BITS)) as usize];
                    if entry.len == 0 {
                        // Long or invalid code. Walking the tree can drain the cache
                        let code = lut[(bits >> (32 - CBG_LUT_BITS)) as usize];
                        room[n] =
                            self.decode_v1_byte_slow(data, &mut pos, &mut bits, &mut cached, code)?;
                        n += 1;
                        break;
                    }
                    // The next write replaces any unused bytes of this entry
                    room[n..n + 4].copy_from_slice(&entry.bytes);
                    n += usize::from(entry.len);
                    bits <<= entry.bits;
                    cached -= u32::from(entry.bits);
                }
                written += n;
            }
        }

        for dst in &mut out[written..] {
            if cached < CBG_LUT_BITS {
                if pos + 2 <= len {
                    let chunk = u16::from_be_bytes([data[pos], data[pos + 1]]);
                    bits |= u32::from(chunk) << (16 - cached);
                    pos += 2;
                    cached += 16;
                } else {
                    while cached <= 24 && pos < len {
                        bits |= u32::from(data[pos]) << (24 - cached);
                        pos += 1;
                        cached += 8;
                    }
                }
            }
            let entry = lut[(bits >> (32 - CBG_LUT_BITS)) as usize];
            if entry != CBG_LUT_INVALID && (entry & 0x8000_0000) == 0 {
                let depth = entry & 0xff;
                if depth <= cached {
                    bits <<= depth;
                    cached -= depth;
                    *dst = (entry >> 8) as u8;
                    continue;
                }
                return Err(EthornellError::Parse("CBG stream exhausted".into()));
            }
            *dst = self.decode_v1_byte_slow(data, &mut pos, &mut bits, &mut cached, entry)?;
        }
        Ok(())
    }

    #[cold]
    #[inline(never)]
    fn decode_v1_byte_slow(
        &self,
        data: &[u8],
        pos: &mut usize,
        bits: &mut u32,
        cached: &mut u32,
        entry: u32,
    ) -> Result<u8> {
        let mut node_index = if entry != CBG_LUT_INVALID {
            if *cached < CBG_LUT_BITS {
                return Err(EthornellError::Parse("CBG stream exhausted".into()));
            }
            *bits <<= CBG_LUT_BITS;
            *cached -= CBG_LUT_BITS;
            (entry & 0x7fff_ffff) as usize
        } else {
            self.nodes.len().saturating_sub(1)
        };
        loop {
            let node = self
                .nodes
                .get(node_index)
                .ok_or_else(|| EthornellError::Parse("CBG Huffman node out of range".into()))?;
            if !node.is_parent {
                return Ok(node_index as u8);
            }
            if *cached == 0 {
                if *pos >= data.len() {
                    return Err(EthornellError::Parse("CBG stream exhausted".into()));
                }
                *bits = u32::from(data[*pos]) << 24;
                *pos += 1;
                *cached = 8;
            }
            let bit = (*bits >> 31) != 0;
            *bits <<= 1;
            *cached -= 1;
            node_index = if bit {
                node.right_index
            } else {
                node.left_index
            };
        }
    }

    #[inline(always)]
    fn decode_token(&self, stream: &mut MsbBitStream<'_>) -> Result<usize> {
        if stream.cached_bits < CBG_LUT_BITS {
            stream.refill();
        }
        let entry = self.lut[(stream.bits >> (64 - CBG_LUT_BITS)) as usize];
        if entry != CBG_LUT_INVALID {
            if (entry & 0x8000_0000) == 0 {
                let depth = entry & 0xff;
                if depth <= stream.cached_bits {
                    stream.bits <<= depth;
                    stream.cached_bits -= depth;
                    return Ok((entry >> 8) as usize);
                }
                return Err(EthornellError::Parse("CBG stream exhausted".into()));
            }
            if stream.cached_bits < CBG_LUT_BITS {
                return Err(EthornellError::Parse("CBG stream exhausted".into()));
            }
            stream.bits <<= CBG_LUT_BITS;
            stream.cached_bits -= CBG_LUT_BITS;
            return self.decode_token_slow(stream, (entry & 0x7fff_ffff) as usize);
        }
        self.decode_token_slow(stream, self.nodes.len().saturating_sub(1))
    }

    #[cold]
    #[inline(never)]
    fn decode_token_slow(
        &self,
        stream: &mut MsbBitStream<'_>,
        mut node_index: usize,
    ) -> Result<usize> {
        loop {
            let node = self
                .nodes
                .get(node_index)
                .ok_or_else(|| EthornellError::Parse("CBG Huffman node out of range".into()))?;
            if !node.is_parent {
                return Ok(node_index);
            }
            let bit = stream.get_next_bit()?;
            node_index = if bit {
                node.right_index
            } else {
                node.left_index
            };
        }
    }

    fn decode_token_with(&self, mut next_bit: impl FnMut() -> Result<bool>) -> Result<usize> {
        let mut node_index = self.nodes.len().saturating_sub(1);
        loop {
            let node = self
                .nodes
                .get(node_index)
                .ok_or_else(|| EthornellError::Parse("CBG Huffman node out of range".into()))?;
            if !node.is_parent {
                return Ok(node_index);
            }
            let bit = next_bit()?;
            node_index = if bit {
                node.right_index
            } else {
                node.left_index
            };
        }
    }
}

#[derive(Clone)]
struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn at(data: &'a [u8], pos: usize) -> Self {
        Self { data, pos }
    }

    fn remaining(&self) -> &'a [u8] {
        &self.data[self.pos.min(self.data.len())..]
    }

    fn read_bytes(&mut self, len: usize) -> Result<&'a [u8]> {
        let end = self.pos.saturating_add(len);
        let out = self
            .data
            .get(self.pos..end)
            .ok_or_else(|| EthornellError::Parse("CBG stream exhausted".into()))?;
        self.pos = end;
        Ok(out)
    }

    fn read_u8(&mut self) -> Result<u8> {
        let byte = *self
            .data
            .get(self.pos)
            .ok_or_else(|| EthornellError::Parse("CBG stream exhausted".into()))?;
        self.pos += 1;
        Ok(byte)
    }

    fn read_i8(&mut self) -> Result<i8> {
        Ok(self.read_u8()? as i8)
    }

    fn read_u16(&mut self) -> Result<u16> {
        let bytes = self.read_bytes(2)?;
        Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
    }

    fn read_i32(&mut self) -> Result<i32> {
        let bytes = self.read_bytes(4)?;
        Ok(i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn read_u32(&mut self) -> Result<u32> {
        let bytes = self.read_bytes(4)?;
        Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }
}

struct MsbBitStream<'a> {
    input: Reader<'a>,
    bits: u64,
    cached_bits: u32,
}

impl<'a> MsbBitStream<'a> {
    fn new(input: Reader<'a>) -> Self {
        Self {
            input,
            bits: 0,
            cached_bits: 0,
        }
    }

    #[inline(always)]
    fn refill(&mut self) {
        if self.cached_bits <= 32 && self.input.pos + 4 <= self.input.data.len() {
            let p = self.input.pos;
            let d = self.input.data;
            let chunk = u32::from_be_bytes([d[p], d[p + 1], d[p + 2], d[p + 3]]);
            self.bits |= u64::from(chunk) << (32 - self.cached_bits);
            self.input.pos = p + 4;
            self.cached_bits += 32;
            return;
        }
        while self.cached_bits <= 56 && self.input.pos < self.input.data.len() {
            let byte = self.input.data[self.input.pos];
            self.bits |= u64::from(byte) << (56 - self.cached_bits);
            self.input.pos += 1;
            self.cached_bits += 8;
        }
    }

    #[inline(always)]
    fn get_bits(&mut self, count: u32) -> Result<u32> {
        if count == 0 {
            return Ok(0);
        }
        if self.cached_bits < count {
            self.refill();
            if self.cached_bits < count {
                return Err(EthornellError::Parse("CBG stream exhausted".into()));
            }
        }
        let value = (self.bits >> (64 - count)) as u32;
        self.bits <<= count;
        self.cached_bits -= count;
        Ok(value)
    }

    /// The bits taken so far: `get_bits` fetches whole bytes ahead of them.
    #[inline(always)]
    fn bits_used(&self) -> usize {
        self.input.pos * 8 - self.cached_bits as usize
    }

    #[inline(always)]
    fn get_next_bit(&mut self) -> Result<bool> {
        if self.cached_bits == 0 {
            self.refill();
            if self.cached_bits == 0 {
                return Err(EthornellError::Parse("CBG stream exhausted".into()));
            }
        }
        let bit = (self.bits >> 63) != 0;
        self.bits <<= 1;
        self.cached_bits -= 1;
        Ok(bit)
    }
}

const DCT_TABLE: [f32; 64] = [
    1.00000000, 1.38703990, 1.30656302, 1.17587554, 1.00000000, 0.78569496, 0.54119611, 0.27589938,
    1.38703990, 1.92387950, 1.81225491, 1.63098633, 1.38703990, 1.08979023, 0.75066054, 0.38268343,
    1.30656302, 1.81225491, 1.70710683, 1.53635550, 1.30656302, 1.02655995, 0.70710677, 0.36047992,
    1.17587554, 1.63098633, 1.53635550, 1.38268340, 1.17587554, 0.92387950, 0.63637930, 0.32442334,
    1.00000000, 1.38703990, 1.30656302, 1.17587554, 1.00000000, 0.78569496, 0.54119611, 0.27589938,
    0.78569496, 1.08979023, 1.02655995, 0.92387950, 0.78569496, 0.61731654, 0.42521504, 0.21677275,
    0.54119611, 0.75066054, 0.70710677, 0.63637930, 0.54119611, 0.42521504, 0.29289323, 0.14931567,
    0.27589938, 0.38268343, 0.36047992, 0.32442334, 0.27589938, 0.21677275, 0.14931567, 0.07612047,
];

const BLOCK_FILL_ORDER: [u8; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20,
    13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59,
    52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "vita")]
    #[test]
    fn vita_idct_matches_scalar_at_sample_boundaries() {
        let quant = [1.0; 64];
        for (dc, sample) in [
            (-1024, 0),
            (-1017, 0),
            (-1016, 1),
            (0, 128),
            (1015, 254),
            (1016, 255),
            (2047, 255),
            (2048, 0),
        ] {
            let mut coefficients = [0; 64];
            coefficients[0] = dc;
            let mut scalar = [[-1; 3]; 64];
            let mut neon = scalar;
            BlockDecoder::decode_dct_scalar(&coefficients, &quant, 1, &mut scalar);
            vita_idct::decode(&coefficients, &quant, 1, &mut neon);
            assert_eq!(scalar, [[-1, sample, -1]; 64], "DC {dc}");
            assert_eq!(neon, scalar, "DC {dc}");
        }
    }

    /// MSB-first bit writer, the inverse of `MsbBitStream`.
    #[derive(Default)]
    struct Bits {
        bytes: Vec<u8>,
        used: usize,
    }

    impl Bits {
        fn put(&mut self, value: u32, count: u32) {
            for shift in (0..count).rev() {
                if self.used.is_multiple_of(8) {
                    self.bytes.push(0);
                }
                let bit = ((value >> shift) & 1) as u8;
                *self.bytes.last_mut().unwrap() |= bit << (7 - self.used % 8);
                self.used += 1;
            }
        }

        /// A symbol's code, read off the decoder's own tree, then its value
        /// bits.
        fn token(&mut self, tree: &HuffmanTree, symbol: usize, value: u32, bits: u32) {
            let mut pending = vec![(tree.nodes.len() - 1, 0, 0)];
            while let Some((index, code, length)) = pending.pop() {
                let node = &tree.nodes[index];
                if node.is_parent {
                    pending.push((node.left_index, code << 1, length + 1));
                    pending.push((node.right_index, code << 1 | 1, length + 1));
                } else if index == symbol {
                    self.put(code, length);
                    self.put(value, bits);
                    return;
                }
            }
            panic!("no code for symbol {symbol}");
        }

        fn align(&mut self) {
            self.used = self.used.next_multiple_of(8);
        }
    }

    #[test]
    fn v1_mixes_short_codes_with_codes_longer_than_the_lookup() {
        // Fibonacci weights give the two rarest bytes 15-bit codes
        let mut weights = [0u32; 256];
        weights[..2].fill(1);
        for i in 2..16 {
            weights[i] = weights[i - 1] + weights[i - 2];
        }
        let tree = HuffmanTree::new(&weights, false);
        let mut bits = Bits::default();
        let mut expected = Vec::new();
        for i in 0..32_773 {
            let byte = if i % 37 == 0 { 0 } else { 15 - (i % 5) };
            bits.token(&tree, byte, 0, 0);
            expected.push(byte as u8);
        }
        let mut decoded = vec![0; expected.len()];
        tree.decode_v1_bytes(&bits.bytes, &mut decoded).unwrap();
        assert_eq!(decoded, expected);

        bits.bytes.pop();
        assert!(tree.decode_v1_bytes(&bits.bytes, &mut decoded).is_err());
    }

    #[test]
    fn v1_checks_the_entire_declared_stream() {
        // A single pixel of value 1 encodes as [literal count 1, value 1]
        // Both use the same one-bit code. Only the left branch is valid
        let mut data = v1_picture(1, 1, 8, &[1]);
        data.extend_from_slice(&[0; 4095]);
        data[32..36].copy_from_slice(&32_768u32.to_le_bytes());
        assert_eq!(decode_cbg(&data).unwrap().rgba, [1, 1, 1, 255]);
        // An invalid branch in the middle and at the very last bit
        for (offset, bit) in [(data.len() - 2048, 0x40), (data.len() - 1, 1)] {
            data[offset] = bit;
            assert!(decode_cbg(&data).is_err());
            data[offset] = 0;
        }
        data.pop();
        assert!(decode_native_buffer(&data).is_err());
    }

    fn v1_picture(width: u16, height: u16, bpp: u16, pixels: &[u8]) -> Vec<u8> {
        let mut header = [0; 16];
        header[..2].copy_from_slice(&width.to_le_bytes());
        header[2..4].copy_from_slice(&height.to_le_bytes());
        header[4..6].copy_from_slice(&bpp.to_le_bytes());
        header[8..].copy_from_slice(&[2, 0, 1, 0, 7, 0, 9, 0]);
        crate::image::encode_cbg_v1(&header, pixels, 1234)
    }

    #[test]
    fn v1_preserves_complete_runs_before_an_incomplete_literal() {
        // A literal, 128 zeros, then two literals with no zeros between
        // them. The last literal run asks for seven bytes but only six remain
        let packed = [1, 7, 0x80, 1, 1, 8, 0, 1, 9, 1, 7, 10, 11, 12, 13, 14, 15];
        let mut pixels = [0; 139];
        CbgV2Decoder::unpack_zeros(&packed, &mut pixels);
        assert_eq!(pixels[0], 7);
        assert_eq!(pixels[1..129], [0; 128]);
        assert_eq!(pixels[129..131], [8, 9]);
        assert_eq!(pixels[131..], [0; 8]);
    }

    #[test]
    fn v1_stops_at_an_oversized_run_count() {
        let mut packed = vec![1, 7];
        packed.extend([0x80; 10]);
        packed.extend([0, 1, 9]);
        let mut pixels = [0; 4];
        CbgV2Decoder::unpack_zeros(&packed, &mut pixels);
        assert_eq!(pixels, [7, 0, 0, 0]);
    }

    #[test]
    fn v1_restores_display_and_native_pixels() {
        for bpp in [8u16, 16, 24, 32] {
            for (w, h) in [(1, 17), (17, 1), (157, 103)] {
                let size = usize::from(bpp / 8);
                let len = usize::from(w) * usize::from(h) * size;
                let pixels: Vec<_> = (0..len)
                    .map(|i| if i % 97 < 55 { (i * 131 + 17) as u8 } else { 0 })
                    .collect();
                let data = v1_picture(w, h, bpp, &pixels);
                let mut native = data[16..32].to_vec();
                if bpp == 24 {
                    native[4..6].copy_from_slice(&32u16.to_le_bytes());
                    native[8..10].copy_from_slice(&7u16.to_le_bytes());
                }
                let mut rgba = Vec::new();
                for pixel in pixels.chunks_exact(size) {
                    native.extend_from_slice(pixel);
                    if bpp == 24 {
                        native.push(0);
                    }
                    rgba.extend_from_slice(&match *pixel {
                        [g] => [g, g, g, 255],
                        [lo, hi] => {
                            let word = u32::from(u16::from_le_bytes([lo, hi]));
                            let r = (word >> 11) * 255 / 31;
                            let g = ((word >> 5) & 63) * 255 / 63;
                            let b = (word & 31) * 255 / 31;
                            [r as u8, g as u8, b as u8, 255]
                        }
                        [b, g, r] => [r, g, b, 255],
                        [b, g, r, a] => [r, g, b, a],
                        _ => unreachable!(),
                    });
                }
                assert_eq!(decode_cbg(&data).unwrap().rgba, rgba);
                assert_eq!(decode_native_buffer(&data).unwrap(), native);
            }
        }
    }

    #[test]
    #[ignore = "timing only, run with --release -- --ignored --nocapture"]
    fn time_cbg_v1() {
        use std::hint::black_box;
        use std::time::Instant;

        for (name, width, height, bpp) in [
            ("icon", 32u16, 32u16, 32u16),
            ("gray", 1280, 720, 8),
            ("rgb565", 1280, 720, 16),
            ("bgr", 1280, 720, 24),
            ("bgra", 1280, 720, 32),
            ("sprite", 1280, 720, 32),
            ("flat", 1280, 720, 32),
            ("noise", 1280, 720, 32),
        ] {
            // A gradient with a little deterministic noise, plus two extremes
            let mut seed = 42u32;
            let mut pixels = Vec::new();
            for y in 0..height {
                for x in 0..width {
                    for c in 0..bpp / 8 {
                        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                        let noise = (seed >> 24) as u8;
                        let gradient = (x / 4 + y / 5 + 61 * c) as u8;
                        pixels.push(match name {
                            "flat" => 0,
                            "noise" => noise,
                            "sprite" if x < width / 4 || x >= 3 * width / 4 => 0,
                            "sprite" if c == 3 => 255,
                            _ => gradient.wrapping_add(noise >> 5),
                        });
                    }
                }
            }
            let data = v1_picture(width, height, bpp, &pixels);
            drop(pixels);
            let measure = |decode: fn(&[u8]) -> Vec<u8>| {
                black_box(decode(&data));
                let mut times = [0; 11];
                for t in &mut times {
                    let start = Instant::now();
                    let output = decode(black_box(&data));
                    *t = start.elapsed().as_micros();
                    black_box(output);
                }
                times.sort_unstable();
                times[5]
            };
            let rgba = measure(|data| decode_cbg(data).unwrap().rgba);
            let native = measure(|data| decode_native_buffer(data).unwrap());
            println!("{name:8} {width}x{height}x{bpp}  RGBA {rgba} us  native {native} us");
        }
    }

    #[test]
    fn a_strip_decodes_the_codes_in_its_last_byte() {
        // One 8x8 block of a 24-bit image: grey, with a horizontal Cr
        // coefficient that makes it redder on the left.
        let mut dc_weights = vec![0u32; 0x10];
        let mut ac_weights = vec![0u32; 0xb0];
        (dc_weights[0], dc_weights[1]) = (2, 1);
        (ac_weights[0], ac_weights[0x40]) = (3, 1);
        let tree1 = HuffmanTree::new(&dc_weights, true);
        let tree2 = HuffmanTree::new(&ac_weights, true);
        let mut bits = Bits::default();
        // DC differences of Y, Cb and Cr (symbol: the value's size).
        bits.token(&tree1, 1, 1, 1);
        bits.token(&tree1, 0, 0, 0);
        bits.token(&tree1, 0, 0, 0);
        bits.align();
        // AC codes, one byte: Y and Cb end at once, Cr has 15 at zigzag
        // position 1 (size 4, no zero run) and ends.
        bits.token(&tree2, 0, 0, 0);
        bits.token(&tree2, 0, 0, 0);
        bits.token(&tree2, 0x40, 15, 4);
        bits.token(&tree2, 0, 0, 0);
        assert_eq!(bits.used, 16);
        let mut strip = vec![0xc0, 0x01]; // 192 coefficients
        strip.extend(&bits.bytes);

        let decode = |strip: &[u8]| {
            let decoder = BlockDecoder {
                input: strip,
                bpp: 24,
                width: 8,
                tree1: HuffmanTree::new(&dc_weights, true),
                tree2: HuffmanTree::new(&ac_weights, true),
                dct: [DCT_TABLE; 2],
            };
            let mut rgba = vec![0u8; 8 * 8 * 4];
            decoder
                .unpack_block(0, strip.len() as i32, 0, &mut rgba)
                .unwrap();
            rgba
        };
        let rgba = decode(&strip);
        // The strip's last byte was fetched for Y's end code; Cb's end code
        // and Cr's coefficient follow in it.
        let red = |x: usize| rgba[x * 4];
        assert!(red(0) > red(7) + 4, "red {} .. {}", red(0), red(7));
        // Bytes after the strip's codes change nothing.
        let mut padded = strip.clone();
        padded.push(0);
        assert_eq!(rgba, decode(&padded));
    }
}
