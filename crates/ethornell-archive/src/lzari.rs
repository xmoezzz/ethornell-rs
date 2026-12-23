//! LZARI payloads in the DSC container. The arithmetic model follows Haruhiko
//! Okumura's freely reusable LZARI reference implementation.

use super::{EthornellError, Result};

const WINDOW_SIZE: usize = 4096;
const MATCH_LIMIT: usize = 60;
const SYMBOL_COUNT: usize = 256 + MATCH_LIMIT - 2;
const WINDOW_MASK: usize = WINDOW_SIZE - 1;
const QUARTER: u64 = 1 << 15;
const HALF: u64 = 2 * QUARTER;
const THREE_QUARTERS: u64 = 3 * QUARTER;
const VALUE_BITS: u8 = 17;

struct Decoder<'a> {
    input: &'a [u8],
    byte: u8,
    bits_left: u8,
    tail_bits: u8,
    low: u64,
    high: u64,
    value: u64,
}

impl<'a> Decoder<'a> {
    fn new(input: &'a [u8]) -> Result<Self> {
        if input.is_empty() {
            return Err(EthornellError::Parse("empty DSC LZARI payload".into()));
        }
        let mut decoder = Self {
            input,
            byte: 0,
            bits_left: 0,
            tail_bits: VALUE_BITS,
            low: 0,
            high: 4 * QUARTER,
            value: 0,
        };
        for _ in 0..VALUE_BITS {
            decoder.value = 2 * decoder.value + decoder.bit()?;
        }
        Ok(decoder)
    }

    fn bit(&mut self) -> Result<u64> {
        if self.bits_left == 0 {
            if let Some((&byte, rest)) = self.input.split_first() {
                self.input = rest;
                self.byte = byte;
                self.bits_left = 8;
            } else {
                // The original bit buffer reads ones after EOF while flushing
                // the last arithmetic symbol. Bound this to one value register.
                self.tail_bits = self
                    .tail_bits
                    .checked_sub(1)
                    .ok_or_else(|| EthornellError::Parse("truncated DSC LZARI bitstream".into()))?;
                return Ok(1);
            }
        }
        self.bits_left -= 1;
        Ok(u64::from((self.byte >> self.bits_left) & 1))
    }

    fn symbol(&mut self, cumulative: &[u64]) -> Result<usize> {
        let range = self.high - self.low;
        if !(self.low..self.high).contains(&self.value) {
            return Err(EthornellError::Parse("invalid DSC LZARI code".into()));
        }
        let total = cumulative[0];
        let target = ((self.value - self.low + 1) * total - 1) / range;
        let symbol = cumulative.partition_point(|&frequency| frequency > target);
        self.high = self.low + range * cumulative[symbol - 1] / total;
        self.low += range * cumulative[symbol] / total;
        loop {
            let shift = if self.low >= HALF {
                HALF
            } else if self.low >= QUARTER && self.high <= THREE_QUARTERS {
                QUARTER
            } else if self.high <= HALF {
                0
            } else {
                break;
            };
            self.low = 2 * (self.low - shift);
            self.high = 2 * (self.high - shift);
            self.value = 2 * (self.value - shift) + self.bit()?;
        }
        Ok(symbol)
    }
}

struct Symbols {
    values: [usize; SYMBOL_COUNT + 1],
    counts: [u64; SYMBOL_COUNT + 1],
    cumulative: [u64; SYMBOL_COUNT + 1],
}

impl Symbols {
    fn new() -> Self {
        let mut counts = [1; SYMBOL_COUNT + 1];
        counts[0] = 0;
        Self {
            values: std::array::from_fn(|index| index.saturating_sub(1)),
            counts,
            cumulative: std::array::from_fn(|index| (SYMBOL_COUNT - index) as u64),
        }
    }

    fn read(&mut self, decoder: &mut Decoder<'_>) -> Result<usize> {
        let symbol = decoder.symbol(&self.cumulative)?;
        let value = self.values[symbol];
        if self.cumulative[0] >= QUARTER - 1 {
            let mut total = 0;
            for index in (1..=SYMBOL_COUNT).rev() {
                self.cumulative[index] = total;
                self.counts[index] = self.counts[index].div_ceil(2);
                total += self.counts[index];
            }
            self.cumulative[0] = total;
        }
        let mut first = symbol;
        while self.counts[first - 1] == self.counts[symbol] {
            first -= 1;
        }
        self.values.swap(first, symbol);
        self.counts[first] += 1;
        for frequency in &mut self.cumulative[..first] {
            *frequency += 1;
        }
        Ok(value)
    }
}

pub(super) fn decode(input: &[u8], mut output: Vec<u8>) -> Result<Vec<u8>> {
    let mut decoder = Decoder::new(input)?;
    let mut symbols = Symbols::new();
    let mut positions = [0; WINDOW_SIZE + 1];
    for index in (1..=WINDOW_SIZE).rev() {
        positions[index - 1] = positions[index] + 10_000 / (index as u64 + 200);
    }
    // This DSC variant initializes the entire dictionary to zero.
    let mut window = [0; WINDOW_SIZE];
    let mut cursor = WINDOW_SIZE - MATCH_LIMIT;
    let mut written = 0;
    while written < output.len() {
        let symbol = symbols.read(&mut decoder)?;
        if symbol < 256 {
            output[written] = symbol as u8;
            window[cursor] = symbol as u8;
            cursor = (cursor + 1) & WINDOW_MASK;
            written += 1;
        } else {
            let distance = decoder.symbol(&positions)?;
            let start = (cursor + WINDOW_SIZE - distance) & WINDOW_MASK;
            let length = symbol - 253;
            let destination = output.get_mut(written..written + length).ok_or_else(|| {
                EthornellError::Parse("DSC LZARI match exceeds decoded size".into())
            })?;
            for (index, byte) in destination.iter_mut().enumerate() {
                *byte = window[(start + index) & WINDOW_MASK];
                window[cursor] = *byte;
                cursor = (cursor + 1) & WINDOW_MASK;
            }
            written += length;
        }
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    #[test]
    fn dsc_lzari_uses_a_zeroed_window_and_rejects_truncation() {
        // Encoded with the reference LZARI encoder using a zeroed window.
        let payload = [
            0x0e, 0xac, 0x6b, 0x29, 0xdc, 0x75, 0xd9, 0xea, 0xe4, 0xa2, 0x1e, 0xd0, 0xd3, 0x2a,
            0x95, 0xad, 0x6e, 0xe4, 0x90,
        ];
        let mut expected = vec![0; 43];
        expected.extend_from_slice(b"Fictional data");
        expected.extend_from_slice(&[0; 31]);
        expected.extend_from_slice(b"Fictional data");

        let mut block = [0u8; 0x20].to_vec();
        block[..crate::MAGIC_DSC_FORMAT.len()].copy_from_slice(crate::MAGIC_DSC_FORMAT);
        block[0x14..0x18].copy_from_slice(&(expected.len() as u32).to_le_bytes());
        block[0x1c..0x20].fill(0xff);
        block.extend_from_slice(&payload);

        assert_eq!(crate::decode_payload("fixture", &block).unwrap(), expected);
        assert!(crate::decode_payload("fixture", &block[..0x24]).is_err());
    }
}
