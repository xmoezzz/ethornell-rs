//! Decode one game string at a time. Keep the original bytes in VM memory.
use encoding_rs::{BIG5, Encoding, GBK, SHIFT_JIS, UTF_8};
use std::borrow::Cow;

/// Prefer the declared code page even when another decoder also accepts the
/// bytes. Only a decoding error permits a different code page. If no decoder
/// accepts the entire string, retain the original decoder's lossy result.
pub(crate) fn decode_game_text<'a>(
    bytes: &'a [u8],
    preferred: &'static Encoding,
) -> (Cow<'a, str>, &'static Encoding) {
    let (text, errors) = preferred.decode_without_bom_handling(bytes);
    if errors {
        for encoding in [UTF_8, SHIFT_JIS, GBK, BIG5] {
            if encoding != preferred
                && let Some(decoded) =
                    encoding.decode_without_bom_handling_and_without_replacement(bytes)
            {
                return (decoded, encoding);
            }
        }
    }
    (text, preferred)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_preference_wins_even_for_ambiguous_bytes() {
        let bytes = b"\xc4\xb8";
        assert!(std::str::from_utf8(bytes).is_ok());
        let (text, encoding) = decode_game_text(bytes, GBK);
        assert_eq!(encoding, GBK);
        assert_eq!(text, "\u{6bcd}");
        assert_eq!(decode_game_text(b"ASCII", BIG5).1, BIG5);
    }

    #[test]
    fn fallback_accepts_only_complete_strings() {
        let quoted = "\u{201c}Hello\u{201d}";
        let (text, encoding) = decode_game_text(quoted.as_bytes(), SHIFT_JIS);
        assert_eq!(encoding, UTF_8);
        assert_eq!(text, quoted);
        let (text, encoding) = decode_game_text(b"\x81\x40", UTF_8);
        assert_eq!(encoding, SHIFT_JIS);
        assert_eq!(text, "\u{3000}");
        let (text, encoding) = decode_game_text(b"\xb9\xa7\xbd\xe9", SHIFT_JIS);
        assert_eq!(encoding, GBK);
        assert_eq!(text, "\u{606d}\u{4ecb}");
        let (text, encoding) = decode_game_text(b"abc\x81", UTF_8);
        assert_eq!(encoding, UTF_8);
        assert_eq!(text, "abc\u{fffd}");
    }
}
