//! WaveMaster BW codec 2, as used by BGI 1.00 build 265.5.
//! An MSB-first Huffman stream supplies 8-bit deltas to per-channel predictors.
use crate::audio::read_u32;
use kira::dsp::Frame;
use std::io::{Error, ErrorKind, Result};

const HEADER_LEN: usize = 0x40;
const CODE_TABLE_LEN: usize = 0x408;

pub(crate) fn matches(header: &[u8]) -> bool {
    header.get(4..8) == Some(b"bw  ")
        && read_u32(header, 0) == Some(HEADER_LEN as u32)
        && read_u32(header, 0x30) == Some(2)
}

fn invalid(message: &str) -> Error {
    Error::new(ErrorKind::InvalidData, format!("WaveMaster BW: {message}"))
}

#[derive(Clone, Copy)]
struct Predictor {
    sample: i32,
    step: i32,
}

impl Predictor {
    const INITIAL: Self = Self {
        sample: 0,
        step: 127,
    };

    // Build 265.5 at 424B30 stores the unclipped predictor and clips only
    // the PCM sample. The adaptation multiplier uses truncation toward zero.
    fn next(&mut self, code: u8, threshold: u32) -> f32 {
        let magnitude = u32::from(code & 0x7f);
        let delta =
            (u64::from(2 * magnitude + 1) * self.step as u64 / (2 * u64::from(threshold))) as i32;
        self.sample = if code & 0x80 == 0 {
            self.sample.wrapping_add(delta)
        } else {
            self.sample.wrapping_sub(delta)
        };
        let gain = if magnitude < threshold {
            57
        } else {
            77 + ((magnitude - threshold) * 128 / 5) as i32
        };
        self.step = (self.step * gain / 64).clamp(127, 0x6000);
        self.sample.clamp(-32768, 32767) as f32 / 32768.0
    }
}

#[derive(Clone, Copy)]
struct Position {
    frame: usize,
    bit: usize,
    predictors: [Predictor; 2],
}

impl Position {
    const START: Self = Self {
        frame: 0,
        bit: 0,
        predictors: [Predictor::INITIAL; 2],
    };
}

pub(crate) struct WaveMasterDecoder<B> {
    bytes: B,
    pub(crate) sample_rate: u32,
    frame_count: usize,
    bit_count: usize,
    channels: usize,
    threshold: u32,
    root: usize,
    position: Position,
    #[cfg(not(target_arch = "wasm32"))]
    loop_position: Option<Position>,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) gain: f32,
}

impl<B: AsRef<[u8]>> WaveMasterDecoder<B> {
    pub(crate) fn new(bytes: B) -> Result<Self> {
        let data = bytes.as_ref();
        let field = |offset| read_u32(data, offset).ok_or_else(|| invalid("truncated header"));
        if !matches(data) {
            return Err(invalid("unrecognized header"));
        }
        let sample_rate = field(0x10)?;
        let channels = field(0x14)? as usize;
        let frame_count = field(0x0c)? as usize;
        let code_count = field(HEADER_LEN)? as usize;
        let bit_count = field(HEADER_LEN + 4)? as usize;
        let root = field(HEADER_LEN + 8)? as usize;
        // The original x86 shift masks the shift count. A denominator of
        // zero is invalid. Nonlooping streams can encode the parameter as -1.
        let shift = (field(0x3c)?.wrapping_add(1) >> 1) & 31;
        if sample_rate == 0
            || !matches!(channels, 1 | 2)
            || frame_count.checked_mul(channels) != Some(code_count)
            || root > 510
            || shift == 31
            || data.len() < HEADER_LEN + CODE_TABLE_LEN + bit_count.div_ceil(8)
        {
            return Err(invalid("invalid codec dimensions or truncated bitstream"));
        }
        Ok(Self {
            bytes,
            sample_rate,
            frame_count,
            bit_count,
            channels,
            threshold: 1 << shift,
            root,
            position: Position::START,
            #[cfg(not(target_arch = "wasm32"))]
            loop_position: None,
            #[cfg(not(target_arch = "wasm32"))]
            gain: 1.0,
        })
    }

    fn next_sample(&mut self, channel: usize) -> Result<f32> {
        let bytes = self.bytes.as_ref();
        let mut node = self.root;
        while node >= 256 {
            let bit = self.position.bit;
            if bit >= self.bit_count {
                return Err(invalid("truncated Huffman symbol"));
            }
            let byte = bytes[HEADER_LEN + CODE_TABLE_LEN + bit / 8];
            let branch = usize::from((byte >> (7 - bit % 8)) & 1);
            let offset = HEADER_LEN + 8 + (2 * (node - 255) + branch) * 2;
            let child = u16::from_le_bytes([bytes[offset], bytes[offset + 1]]) as usize;
            if child >= node {
                return Err(invalid("invalid Huffman tree"));
            }
            node = child;
            self.position.bit += 1;
        }
        Ok(self.position.predictors[channel].next(node as u8, self.threshold))
    }

    fn next_frame(&mut self) -> Result<Frame> {
        let left = self.next_sample(0)?;
        let right = if self.channels == 2 {
            self.next_sample(1)?
        } else {
            left
        };
        self.position.frame += 1;
        Ok(Frame::new(left, right))
    }

    pub(crate) fn decode_all(mut self) -> Result<Vec<Frame>> {
        // Grow only with decoded frames, since the length in the header
        // alone does not establish that the bitstream is complete.
        let mut frames = Vec::new();
        while self.position.frame < self.frame_count {
            frames.push(self.next_frame()?);
        }
        Ok(frames)
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl kira::sound::streaming::Decoder for WaveMasterDecoder<Vec<u8>> {
    type Error = kira::sound::FromFileError;

    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    fn num_frames(&self) -> usize {
        self.frame_count
    }

    fn decode(&mut self) -> std::result::Result<Vec<Frame>, Self::Error> {
        let end = self
            .position
            .frame
            .saturating_add(1024)
            .min(self.frame_count);
        let loop_point = read_u32(&self.bytes, 0x1c).unwrap_or_default() as usize;
        let mut frames = Vec::with_capacity(end - self.position.frame);
        while self.position.frame < end {
            if self.position.frame == loop_point {
                self.loop_position = Some(self.position);
            }
            let frame = self.next_frame()?;
            frames.push(Frame::new(
                (frame.left * self.gain).clamp(-1.0, 1.0),
                (frame.right * self.gain).clamp(-1.0, 1.0),
            ));
        }
        Ok(frames)
    }

    fn seek(&mut self, index: usize) -> std::result::Result<usize, Self::Error> {
        let index = index.min(self.frame_count);
        if let Some(position) = self
            .loop_position
            .filter(|position| position.frame == index)
        {
            self.position = position;
        } else {
            if index < self.position.frame {
                self.position = Position::START;
            }
            while self.position.frame < index {
                self.next_frame()?;
            }
        }
        Ok(index)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_interleaved_deltas_with_independent_channel_state() {
        let mut bw = vec![0; HEADER_LEN + CODE_TABLE_LEN + 1];
        let mut write = |offset: usize, value: u32| {
            bw[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        };
        write(0, HEADER_LEN as u32);
        write(4, u32::from_le_bytes(*b"bw  "));
        write(0x0c, 2);
        write(0x10, 44_100);
        write(0x14, 2);
        write(0x30, 2);
        write(0x3c, 8);
        write(HEADER_LEN, 4);
        write(HEADER_LEN + 4, 4);
        write(HEADER_LEN + 8, 256);
        write(HEADER_LEN + 12, 0x0080_0000);
        bw[HEADER_LEN + CODE_TABLE_LEN] = 0b0110_0000;

        let frames = WaveMasterDecoder::new(bw.as_slice())
            .unwrap()
            .decode_all()
            .unwrap();
        let pcm: Vec<_> = frames
            .iter()
            .map(|f| (f.left * 32768.0, f.right * 32768.0))
            .collect();
        assert_eq!(pcm, [(3.0, -3.0), (0.0, 0.0)]);

        bw[HEADER_LEN + 12..HEADER_LEN + 14].copy_from_slice(&256u16.to_le_bytes());
        assert!(
            WaveMasterDecoder::new(bw.as_slice())
                .unwrap()
                .decode_all()
                .is_err()
        );
    }
}
