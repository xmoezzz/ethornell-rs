//! 1.687 1400F8240: BP-stack printf for string buffers. `%f` consumes
//! signed 16.16, `%c` retains the low byte through the native sentinel pass.
use crate::*;

impl Vm {
    pub(super) fn encode_buffer_text(&self, text: &str) -> Vec<u8> {
        self.encode_native_string(text).into_owned()
    }

    pub(super) fn render_buffer_format(
        &mut self,
        format: &str,
        mut encoding: Option<&'static encoding_rs::Encoding>,
    ) -> VmResult<version_system::GuestStringBytes> {
        let mut output = String::new();
        let mut byte_characters = Vec::new();
        let mut chars = format.chars().peekable();
        while let Some(ch) = chars.next() {
            if ch != '%' {
                output.push(ch);
            } else if chars.peek() == Some(&'%') {
                chars.next();
                output.push('%');
            } else {
                // The native scanner's 03FF600100000000h mask permits
                // space, '-', '.', digits; '+' and '#' are not flags here.
                let (mut left, mut space, mut zero) = (false, false, false);
                loop {
                    match chars.peek() {
                        Some('-') => left = true,
                        Some(' ') => space = true,
                        Some('0') => zero = true,
                        _ => break,
                    };
                    chars.next();
                }
                let number =
                    |chars: &mut std::iter::Peekable<std::str::Chars<'_>>| -> VmResult<usize> {
                        let mut number = 0usize;
                        while let Some(digit) = chars.peek().and_then(|c| c.to_digit(10)) {
                            number = number
                                .checked_mul(10)
                                .and_then(|n| n.checked_add(digit as usize))
                                .filter(|n| *n < 65536)
                                .ok_or_else(|| {
                                    VmError::Runtime("native format field limit".into())
                                })?;
                            chars.next();
                        }
                        Ok(number)
                    };
                let width = number(&mut chars)?;
                let precision = if chars.peek() == Some(&'.') {
                    chars.next();
                    Some(number(&mut chars)?)
                } else {
                    None
                };
                let spec = chars
                    .next()
                    .ok_or_else(|| VmError::Runtime("unterminated native buffer format".into()))?;
                let mut wide_length = None;
                let (prefix, value, numeric) = match spec {
                    'd' | 'x' | 'X' => {
                        let raw = self.pop_int()?;
                        let negative = spec == 'd' && raw < 0;
                        let mut digits = match spec {
                            'x' => format!("{:x}", raw as u32),
                            'X' => format!("{:X}", raw as u32),
                            _ => raw.unsigned_abs().to_string(),
                        };
                        if precision == Some(0) && raw == 0 {
                            digits.clear();
                        }
                        if let Some(precision) = precision {
                            if digits.len() < precision {
                                digits =
                                    format!("{}{}", "0".repeat(precision - digits.len()), digits);
                            }
                        }
                        let prefix = if negative {
                            "-"
                        } else if spec == 'd' && space {
                            " "
                        } else {
                            ""
                        };
                        (prefix.as_bytes().to_vec(), digits.into_bytes(), true)
                    }
                    'f' => {
                        let raw = self.pop_int()?;
                        let prefix = if raw < 0 {
                            "-"
                        } else if space {
                            " "
                        } else {
                            ""
                        };
                        let precision = precision.unwrap_or(6);
                        let digits =
                            format!("{:.*}", precision, f64::from(raw.unsigned_abs()) / 65536.0);
                        (prefix.as_bytes().to_vec(), digits.into_bytes(), true)
                    }
                    'c' => (Vec::new(), vec![self.pop_int()? as u8], false),
                    's' => {
                        let string = self.pop_guest_string()?;
                        encoding = encoding.or(string.encoding);
                        let text = string.decode(6, self.system_encoding());
                        let text = if let Some(limit) = precision {
                            let mut used = 0;
                            text.chars()
                                .take_while(|c| {
                                    used += c.len_utf16();
                                    used <= limit
                                })
                                .collect::<String>()
                        } else {
                            text
                        };
                        wide_length = Some(text.encode_utf16().count());
                        (Vec::new(), text.into_bytes(), false)
                    }
                    _ => {
                        return Err(VmError::Runtime(format!(
                            "unsupported native buffer format %{spec}"
                        )));
                    }
                };
                let padding =
                    width.saturating_sub(prefix.len() + wide_length.unwrap_or(value.len()));
                if !left && !(zero && numeric && (precision.is_none() || spec == 'f')) {
                    output.extend(std::iter::repeat_n(' ', padding));
                }
                output.push_str(std::str::from_utf8(&prefix).expect("ASCII prefix"));
                if !left && zero && numeric && (precision.is_none() || spec == 'f') {
                    output.extend(std::iter::repeat_n('0', padding));
                }
                if spec == 'c' {
                    byte_characters.push((output.len(), value[0]));
                } else {
                    output.push_str(std::str::from_utf8(&value).expect("Unicode field"));
                }
                if left {
                    output.extend(std::iter::repeat_n(' ', padding));
                }
            }
            // Every character contributes at least one byte in a supported
            // code page. Check a lower bound before collecting more fields.
            if output.len() / 4 + byte_characters.len() >= 65536 {
                return Err(VmError::Runtime("native formatted buffer limit".into()));
            }
        }
        let mut result = self.format_guest_text(&output, encoding);
        if !byte_characters.is_empty() {
            let target = result.encoding.unwrap_or(self.native_string_encoding());
            result.bytes.clear();
            let mut start = 0;
            for (end, byte) in byte_characters {
                result
                    .bytes
                    .extend_from_slice(&version_system::encode_text(&output[start..end], target));
                result.bytes.push(byte);
                start = end;
            }
            result
                .bytes
                .extend_from_slice(&version_system::encode_text(&output[start..], target));
        }
        if result.bytes.len() >= 65536 {
            return Err(VmError::Runtime("native formatted buffer limit".into()));
        }
        if let Some(end) = result.bytes.iter().position(|b| *b == 0) {
            result.bytes.truncate(end);
        }
        Ok(result)
    }
}
