use ab_glyph::{Font, FontArc, GlyphId, PxScale, ScaleFont};
use crate::core::{EthornellError, Result};
use std::{
    borrow::Cow,
    collections::{BTreeSet, HashMap},
    sync::{Arc, Mutex},
};

use crate::render::{FontProvider, SystemFonts};

pub const ZERO_WIDTH_SPACE: char = '\u{200b}';

#[derive(Clone, Default)]
pub struct FontFallback(Option<Arc<FallbackState>>);

struct FallbackState {
    system_fonts: Arc<SystemFonts>,
    strict: bool,
    find_face: Box<dyn Fn(char) -> Option<FontArc> + Send + Sync>,
    resolved: Mutex<HashMap<char, Option<FontArc>>>,
    primary_outlines: Option<PrimaryOutlines>,
}

struct PrimaryOutlines {
    font: FontArc,
    glyphs: Mutex<HashMap<GlyphId, bool>>,
}

impl PrimaryOutlines {
    fn contains(&self, font: &FontArc, id: GlyphId) -> bool {
        // The desktop session shares one owned font between CPU and GPU text.
        if std::ptr::eq(self.font.font_data(), font.font_data())
            && let Ok(mut glyphs) = self.glyphs.lock()
        {
            *glyphs.entry(id).or_insert_with(|| font.outline(id).is_some())
        } else {
            font.outline(id).is_some()
        }
    }
}

pub struct ResolvedGlyph<'a> {
    pub font: Cow<'a, FontArc>,
    pub id: Option<GlyphId>,
    pub missing: bool,
}

impl ResolvedGlyph<'_> {
    pub fn scale(&self, size: f32) -> PxScale {
        FontProvider::pixel_em_scale(&self.font, size)
    }

    pub fn advance(&self, size: f32) -> f32 {
        self.id
            .map_or(0.0, |id| self.font.as_scaled(self.scale(size)).h_advance(id))
    }
}

impl FontFallback {
    pub(crate) fn new(
        strict: bool,
        primary: Option<&FontArc>,
        find_face: impl Fn(char) -> Option<FontArc> + Send + Sync + 'static,
    ) -> Self {
        Self(Some(Arc::new(FallbackState {
            system_fonts: Arc::default(),
            strict,
            find_face: Box::new(find_face),
            resolved: Mutex::new(HashMap::new()),
            primary_outlines: primary.map(|font| PrimaryOutlines {
                font: font.clone(),
                glyphs: Mutex::new(HashMap::new()),
            }),
        })))
    }

    pub(crate) fn system_fonts(&self) -> Option<&Arc<SystemFonts>> {
        self.0.as_ref().map(|state| &state.system_fonts)
    }

    /// Reuse installed faces across missing characters for the lifetime of this game.
    pub fn system(primary: &FontArc) -> Self {
        let faces = Mutex::new(Vec::<FontArc>::new());
        Self::new(true, Some(primary), move |ch| {
            let mut faces = faces.lock().ok()?;
            if let Some(face) = faces.iter().find(|face| FontProvider::can_draw(face, ch)) {
                return Some(face.clone());
            }
            let face = FontProvider::system_fallback_for(ch)?;
            faces.push(face.clone());
            Some(face)
        })
    }

    #[cfg(target_os = "ios")]
    pub fn ios(gbk: bool, strict: bool) -> Self {
        let faces = Mutex::new(HashMap::new());
        Self::new(strict, None, move |ch| {
            let mut faces = faces.lock().ok()?;
            crate::render::ios_font::fallback_face(gbk, ch, &mut faces)
        })
    }

    #[cfg(target_os = "ios")]
    pub fn ios_primary(gbk: bool) -> Result<FontArc> {
        crate::render::ios_font::load_primary(crate::render::ios_font::preferred_family(gbk))
            .or_else(|| FontProvider::load_system_cjk_font().ok())
            .ok_or_else(|| EthornellError::Other("could not load an iOS system font".into()))
    }

    pub fn resolve<'a>(&self, primary: &'a FontArc, ch: char) -> ResolvedGlyph<'a> {
        if ch == ZERO_WIDTH_SPACE {
            return ResolvedGlyph {
                font: Cow::Borrowed(primary),
                id: None,
                missing: false,
            };
        }
        let id = primary.glyph_id(ch);
        let outlines = self
            .0
            .as_ref()
            .and_then(|state| state.primary_outlines.as_ref());
        if ch.is_control()
            || (id.0 != 0
                && (ch.is_whitespace() || outlines.is_none_or(|cache| cache.contains(primary, id))))
        {
            return ResolvedGlyph {
                font: Cow::Borrowed(primary),
                id: Some(id),
                missing: false,
            };
        }
        let Some(state) = &self.0 else {
            return ResolvedGlyph {
                font: Cow::Borrowed(primary),
                id: Some(id),
                missing: true,
            };
        };
        // A selected Latin face can miss a whole line of CJK. Prefer the
        // game's original face before consulting the system glyph cache.
        if let Some(session) = outlines
            && !std::ptr::eq(session.font.font_data(), primary.font_data())
        {
            let id = session.font.glyph_id(ch);
            if id.0 != 0 && (ch.is_whitespace() || session.contains(&session.font, id)) {
                return ResolvedGlyph {
                    font: Cow::Owned(session.font.clone()),
                    id: Some(id),
                    missing: false,
                };
            }
        }
        let face = state.resolved.lock().ok().and_then(|mut resolved| {
            resolved
                .entry(ch)
                .or_insert_with(|| {
                    let face = (state.find_face)(ch).filter(|font| FontProvider::can_draw(font, ch));
                    if face.is_none() && !state.strict {
                        tracing::warn!(
                            codepoint = u32::from(ch),
                            "displaying a placeholder for a missing glyph"
                        );
                    }
                    face
                })
                .clone()
        });
        if let Some(face) = face {
            return ResolvedGlyph {
                id: Some(face.glyph_id(ch)),
                font: Cow::Owned(face),
                missing: false,
            };
        }

        let replacement = primary.glyph_id('\u{fffd}');
        let id = if replacement.0 == 0 {
            primary.glyph_id('?')
        } else {
            replacement
        };
        ResolvedGlyph {
            font: Cow::Borrowed(primary),
            id: Some(id),
            missing: true,
        }
    }

    pub(crate) fn require_coverage(&self, primary: &FontArc, text: &str) -> Result<()> {
        let Some(state) = &self.0 else {
            return FontProvider::require_coverage(primary, text);
        };
        if !state.strict {
            return Ok(());
        }
        let missing: BTreeSet<_> = text
            .chars()
            .filter(|&ch| self.resolve(primary, ch).missing)
            .collect();
        if missing.is_empty() {
            return Ok(());
        }
        Err(EthornellError::Other(format!(
            "font missing {} required glyphs: {missing:?}",
            missing.len()
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn without_cmap(font: &FontArc) -> FontArc {
        let mut bytes = font.font_data().to_vec();
        let face = if bytes.starts_with(b"ttcf") {
            u32::from_be_bytes(bytes[12..16].try_into().unwrap()) as usize
        } else {
            0
        };
        let count = u16::from_be_bytes(bytes[face + 4..face + 6].try_into().unwrap()) as usize;
        let table = bytes[face + 12..face + 12 + count * 16]
            .chunks_exact(16)
            .find(|table| &table[..4] == b"cmap")
            .unwrap();
        let offset = u32::from_be_bytes(table[8..12].try_into().unwrap()) as usize;
        bytes[offset + 2..offset + 4].fill(0);
        FontProvider::load_bytes(bytes, 0).unwrap()
    }

    #[test]
    fn selected_font_falls_back_to_the_session_before_system_search() {
        let session = FontProvider::load_system_cjk_font().unwrap();
        let selected = without_cmap(&session);
        let fallback = FontFallback::new(true, Some(&session), |_| panic!("unexpected lookup"));
        let resolved = fallback.resolve(&selected, '中');
        assert!(!resolved.missing);
        assert!(std::ptr::eq(resolved.font.font_data(), session.font_data()));
        assert_eq!(resolved.id, Some(session.glyph_id('中')));
    }

    #[test]
    fn rasterization_and_measurement_use_the_same_fallback_face() {
        let font = FontProvider::load_system_cjk_font().unwrap();
        let primary = without_cmap(&font);
        let calls = Arc::new(AtomicUsize::new(0));
        let fallback = FontFallback::new(true, Some(&primary), {
            let font = font.clone();
            let calls = calls.clone();
            move |ch| {
                calls.fetch_add(1, Ordering::Relaxed);
                (ch == 'A').then(|| font.clone())
            }
        });
        assert_eq!(primary.glyph_id('A').0, 0);
        fallback.require_coverage(&primary, "A").unwrap();
        let actual =
            crate::render::shared::rasterize_text(&primary, &fallback, "A", 20.0, None, [1.0; 4], &[]);
        let expected = crate::render::shared::rasterize_text(
            &font,
            &FontFallback::default(),
            "A",
            20.0,
            None,
            [1.0; 4],
            &[],
        );
        assert_eq!(
            (actual.width, actual.height),
            (expected.width, expected.height)
        );
        assert_eq!(actual.rgba, expected.rgba);
        assert_eq!(calls.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn zero_width_space_has_no_glyph_or_advance_with_or_without_fallback() {
        let font = FontProvider::load_system_cjk_font().unwrap();
        for primary in [&font, &without_cmap(&font)] {
            for fallback in [FontFallback::default(), FontFallback::system(primary)] {
                let resolved = fallback.resolve(primary, ZERO_WIDTH_SPACE);
                assert!(!resolved.missing);
                assert_eq!(resolved.id, None);
                assert_eq!(resolved.advance(32.0), 0.0);
                assert!(fallback.require_coverage(primary, "\u{200b}").is_ok());
            }
        }
        let fallback = FontFallback::system(&font);
        let draw = |text| crate::render::shared::rasterize_text(&font, &fallback, text, 32.0, None, [1.0; 4], &[]);
        let plain = draw("AB");
        let separated = draw("A\u{200b}B");
        assert_eq!((separated.width, separated.height), (plain.width, plain.height));
        assert_eq!(separated.rgba, plain.rgba);
    }

    #[test]
    fn normal_playback_uses_a_placeholder_and_strict_playback_reports_missing_coverage() {
        let font = FontProvider::load_system_cjk_font().unwrap();
        let character = '\u{10ffff}';
        let normal = FontFallback::new(false, None, |_| None);
        let resolved = normal.resolve(&font, character);
        assert!(resolved.missing);
        assert_ne!(resolved.id.unwrap().0, 0);
        normal
            .require_coverage(&font, &character.to_string())
            .unwrap();
        let strict = FontFallback::new(true, None, |_| None);
        assert!(
            strict
                .require_coverage(&font, &character.to_string())
                .is_err()
        );
    }
}
