use ab_glyph::{Font, FontArc};
use core_foundation::{
    base::{CFIndex, CFRange, CFType, CFTypeRef, TCFType},
    string::{CFString, CFStringRef},
    url::CFURL,
};
use std::{collections::HashMap, ffi::c_void, path::PathBuf};

use crate::render::FontProvider;

#[link(name = "CoreText", kind = "framework")]
unsafe extern "C" {
    static kCTFontURLAttribute: CFStringRef;

    fn CTFontCreateWithName(name: CFStringRef, size: f64, matrix: *const c_void) -> CFTypeRef;
    fn CTFontCreateForString(font: CFTypeRef, text: CFStringRef, range: CFRange) -> CFTypeRef;
    fn CTFontCopyPostScriptName(font: CFTypeRef) -> CFStringRef;
    fn CTFontCopyAttribute(font: CFTypeRef, attribute: CFStringRef) -> CFTypeRef;
    fn CTFontGetGlyphsForCharacters(
        font: CFTypeRef,
        chars: *const u16,
        glyphs: *mut u16,
        count: CFIndex,
    ) -> bool;
}

pub(crate) fn preferred_family(gbk: bool) -> &'static str {
    if gbk {
        "PingFangSC-Regular"
    } else {
        "HiraginoSans-W3"
    }
}

pub(crate) fn load_primary(preferred: &str) -> Option<FontArc> {
    let font = named_font(preferred)?;
    let (path, name) = file_face(&font)?;
    load_file_face(&path, &name)
}

pub(crate) fn fallback_face(
    gbk: bool,
    ch: char,
    faces: &mut HashMap<(PathBuf, String), Option<FontArc>>,
) -> Option<FontArc> {
    let font = named_font(preferred_family(gbk))?;
    let mut chars = [0; 2];
    let chars = ch.encode_utf16(&mut chars);
    let mut glyphs = [0; 2];
    // The output buffer has room for each input UTF-16 code unit.
    let covers = unsafe {
        CTFontGetGlyphsForCharacters(
            font.as_CFTypeRef(),
            chars.as_ptr(),
            glyphs.as_mut_ptr(),
            chars.len() as CFIndex,
        )
    };
    let matched = if covers {
        Some(font)
    } else {
        let mut utf8 = [0; 4];
        let text = CFString::new(ch.encode_utf8(&mut utf8));
        // Core Text uses UTF-16 length for CFString ranges.
        owned_font(unsafe {
            CTFontCreateForString(
                font.as_CFTypeRef(),
                text.as_concrete_TypeRef(),
                CFRange {
                    location: 0,
                    length: text.char_len(),
                },
            )
        })
    };
    matched
        .and_then(|font| cached_outline(&font, ch, faces))
        .or_else(|| {
            let complementary = named_font(preferred_family(!gbk))?;
            cached_outline(&complementary, ch, faces)
        })
}

fn cached_outline(
    font: &CFType,
    ch: char,
    faces: &mut HashMap<(PathBuf, String), Option<FontArc>>,
) -> Option<FontArc> {
    let key = file_face(font)?;
    // LastResort provides placeholders, and Apple Color Emoji supplies bitmap
    // glyphs. Use the complementary CJK face if it can draw a text outline.
    if key.1.contains("LastResort") || key.1.contains("AppleColorEmoji") {
        return None;
    }
    let face = if let Some(face) = faces.get(&key) {
        face.clone()
    } else {
        let face = load_file_face(&key.0, &key.1);
        faces.insert(key, face.clone());
        face
    }?;
    let id = face.glyph_id(ch);
    (id.0 != 0 && (ch.is_whitespace() || face.outline(id).is_some())).then_some(face)
}

fn named_font(name: &str) -> Option<CFType> {
    let name = CFString::new(name);
    // A null transform requests the font's default matrix.
    owned_font(unsafe { CTFontCreateWithName(name.as_concrete_TypeRef(), 16.0, std::ptr::null()) })
}

fn owned_font(reference: CFTypeRef) -> Option<CFType> {
    // Both font constructors transfer ownership of a non-null return value.
    (!reference.is_null()).then(|| unsafe { CFType::wrap_under_create_rule(reference) })
}

fn file_face(font: &CFType) -> Option<(PathBuf, String)> {
    let name = unsafe {
        let name = CTFontCopyPostScriptName(font.as_CFTypeRef());
        if name.is_null() {
            return None;
        }
        CFString::wrap_under_create_rule(name)
    };
    let url = unsafe {
        let url = CTFontCopyAttribute(font.as_CFTypeRef(), kCTFontURLAttribute);
        if url.is_null() {
            return None;
        }
        CFType::wrap_under_create_rule(url)
    }
    .downcast_into::<CFURL>()?;
    Some((url.to_path()?, name.to_string()))
}

fn load_file_face(path: &std::path::Path, name: &str) -> Option<FontArc> {
    let bytes = std::fs::read(path).ok()?;
    let Some(count) = ttf_parser::fonts_in_collection(&bytes) else {
        return FontProvider::load_bytes(bytes, 0).ok();
    };
    // iOS can report the public PingFang name for a face stored in the
    // collection under its private UI PostScript name.
    let ui_name = name
        .strip_prefix("PingFang")
        .map(|suffix| format!(".PingFangUIText{suffix}"));
    let index = (0..count).find(|&index| {
        let Ok(face) = ttf_parser::Face::parse(&bytes, index) else {
            return false;
        };
        face.names().into_iter().any(|record| {
            record.name_id == ttf_parser::name_id::POST_SCRIPT_NAME
                && record.to_string().is_some_and(|candidate| {
                    candidate == name || ui_name.as_ref() == Some(&candidate)
                })
        })
    })?;
    FontProvider::load_bytes(bytes, index).ok()
}
