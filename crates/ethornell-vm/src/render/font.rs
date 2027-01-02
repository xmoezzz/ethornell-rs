use ab_glyph::{Font, FontArc, FontVec, PxScale, ScaleFont};
use crate::core::{EthornellError, Result};
use std::collections::{BTreeSet, HashMap};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

/// How deep to descend into font directories. Distro layouts nest one or two
/// levels (`truetype/noto`, `opentype/noto`), vendor bundles rarely more.
const FONT_SCAN_DEPTH: usize = 4;
/// Directory entries the scan may visit, fonts or not, so a pathological
/// font tree cannot stall bootstrap.
const FONT_SCAN_ENTRY_LIMIT: usize = 16384;
/// Discovered files tried at most when no face matches.
const FONT_SCAN_FILE_LIMIT: usize = 4096;
/// Faces checked per TrueType/OpenType collection.
const MAX_COLLECTION_FACES: u32 = 32;

/// Stateless font loading shared by GPU text, CPU snapshots and text metrics.
/// Keep the returned FontArc in the session, not a process-wide OnceLock.
pub struct FontProvider;

impl FontProvider {
    /// BGI's logical font size measures a full-width em, not the substitute
    /// face's ascent+descent. PxScale measures the latter: using the script
    /// size directly shrinks Noto CJK (1448 height units per 1000-unit em).
    /// Keep this conversion shared by rasterization and advance measurement.
    pub fn pixel_em_scale(font: &FontArc, size: f32) -> PxScale {
        let size = size.max(1.0);
        let height = font.height_unscaled();
        let factor = font
            .units_per_em()
            .filter(|em| em.is_finite() && *em > 0.0 && height.is_finite() && height > 0.0)
            .map_or(1.0, |em| height / em);
        PxScale::from(size * factor)
    }

    /// Align replacement outlines to BGI's logical cell rather than the face's
    /// extra vertical headroom. The em-font path in sub_42DF40 subtracts
    /// max(tmAscent - 7 * height / 8, 0) from the rasterized glyph origin.
    /// Apply that same baseline limit before drawing into fixed-height cells.
    pub fn cell_ascent(font: &FontArc, size: f32) -> f32 {
        let size = size.max(1.0);
        font.as_scaled(Self::pixel_em_scale(font, size))
            .ascent()
            .min(size * 7.0 / 8.0)
    }

    /// Loads exactly the requested face (TTC/OTC indices are zero-based).
    /// Explicit selection never silently falls back to a different file/face.
    pub fn load_file(path: impl AsRef<Path>, face_index: u32) -> Result<FontArc> {
        let bytes = std::fs::read(path)?;
        Self::load_bytes(bytes, face_index)
    }

    pub fn load_bytes(bytes: Vec<u8>, face_index: u32) -> Result<FontArc> {
        FontVec::try_from_vec_and_index(bytes, face_index)
            .map(FontArc::new)
            .map_err(|_| EthornellError::Other(format!("invalid font or face index {face_index}")))
    }

    /// Unique missing printable codepoints, in deterministic order. This is a
    /// cmap check, not a guarantee of shaping or of coverage of an entire script.
    pub fn missing_glyphs(font: &FontArc, text: &str) -> Vec<char> {
        required_chars(text)
            .into_iter()
            .filter(|ch| font.glyph_id(*ch).0 == 0)
            .collect()
    }

    pub fn require_coverage(font: &FontArc, text: &str) -> Result<()> {
        let missing = Self::missing_glyphs(font, text);
        if missing.is_empty() {
            Ok(())
        } else {
            Err(EthornellError::Other(format!(
                "font missing {} required glyphs: {:?}",
                missing.len(),
                missing
            )))
        }
    }

    pub fn load_system_cjk_font() -> Result<FontArc> {
        Self::load_system_for_text("A日本語中文")
    }

    /// Hosts should pass their own required SJIS/GBK repertoire/sample here,
    /// or validate their explicit font with require_coverage before bootstrap.
    pub fn load_system_for_text(required_text: &str) -> Result<FontArc> {
        Self::load_system_for_text_preferring(&[], required_text)
    }

    pub(crate) fn system_fallback_for(ch: char) -> Option<FontArc> {
        SystemFontSearch::new(&ch.to_string())
            .first_matching_face(None, |face| Self::can_draw(face, ch))
    }

    pub(crate) fn can_draw(face: &FontArc, ch: char) -> bool {
        let id = face.glyph_id(ch);
        id.0 != 0 && (ch.is_whitespace() || face.outline(id).is_some())
    }

    /// Like [`Self::load_system_for_text`], but first takes an installed face
    /// whose family name is one of `families`, as GDI's CreateFont resolves
    /// the face a game names. Family names (name ID 1) match in any language
    /// the face records, without case, as GDI matches `lfFaceName`. A named
    /// face that lacks `required_text` is passed over.
    pub fn load_system_for_text_preferring(
        families: &[&str],
        required_text: &str,
    ) -> Result<FontArc> {
        let mut search = SystemFontSearch::new(required_text);
        for family in families {
            if let Some(font) = search.first_match(Some(&family.trim().to_lowercase())) {
                tracing::info!(family, "loaded the requested font face from the system");
                return Ok(font);
            }
            tracing::info!(
                family,
                "requested font face is not installed; using a substitute"
            );
        }
        search.first_match(None).ok_or_else(|| {
            EthornellError::Other(format!(
                "no usable system font with required glyph coverage (tried {} faces in {} files; set ETHORNELL_FONT to a CJK-capable font file)",
                search.faces, search.files
            ))
        })
    }
}

/// The printable chars of `text`, each once, in order.
fn required_chars(text: &str) -> Vec<char> {
    text.chars()
        .filter(|&ch| !ch.is_control() && ch != crate::render::ZERO_WIDTH_SPACE)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

/// Tries system font files for the first face covering the required text,
/// and counts what the last search read for the failure message.
struct SystemFontSearch {
    chars: Vec<char>,
    candidates: Vec<PathBuf>,
    /// Font files under the system roots, minus the candidates; walked only
    /// when a search misses every candidate.
    discovered: Option<Vec<PathBuf>>,
    files: usize,
    faces: usize,
}

impl SystemFontSearch {
    fn new(required: &str) -> Self {
        Self {
            chars: required_chars(required),
            candidates: super::SYSTEM_CJK_FONT_CANDIDATES
                .iter()
                .filter_map(|path| std::fs::canonicalize(path).ok())
                .collect(),
            discovered: None,
            files: 0,
            faces: 0,
        }
    }

    /// The well-known paths usually hold a match, so the font directories
    /// are walked only when none of them does. A TTC can contain regional
    /// faces, so every face of each file is checked rather than assuming
    /// face 0 supports the session's language. Only the winning file is read
    /// whole and parsed. `family` is lowercased.
    fn first_match(&mut self, family: Option<&str>) -> Option<FontArc> {
        self.first_matching_face(family, |_| true)
    }

    fn first_matching_face(
        &mut self,
        family: Option<&str>,
        accepts: impl Fn(&FontArc) -> bool,
    ) -> Option<FontArc> {
        let Self {
            chars,
            candidates,
            discovered,
            files,
            faces,
        } = self;
        (*files, *faces) = (0, 0);
        let mut check = |path: &PathBuf| {
            *files += 1;
            find_covering_face(path, family, chars, faces, |index| {
                let font = FontProvider::load_file(path, index).ok()?;
                (chars.iter().all(|&ch| font.glyph_id(ch).0 != 0) && accepts(&font)).then(|| {
                    tracing::debug!(path = %path.display(), face = index, "loaded system CJK font");
                    font
                })
            })
        };
        candidates.iter().find_map(&mut check).or_else(|| {
            discovered
                .get_or_insert_with(|| {
                    let mut files = discovered_font_files(&system_font_roots());
                    files.retain(|path| !candidates.contains(path));
                    files
                })
                .iter()
                .find_map(&mut check)
        })
    }
}

/// Font files discovered under `roots`, in path order. Fontconfig installs
/// are not required to place CJK fonts at the paths of
/// `SYSTEM_CJK_FONT_CANDIDATES`, so desktop hosts need this fallback
/// (`/usr/share/fonts/droid/...`, Nix profiles, etc.). Checking a file reads
/// only its `cmap`, so no name heuristic is needed to try CJK fonts first.
fn discovered_font_files(roots: &[PathBuf]) -> Vec<PathBuf> {
    let mut found = BTreeSet::new();
    let mut budget = FONT_SCAN_ENTRY_LIMIT;
    for root in roots {
        collect_font_files(root, FONT_SCAN_DEPTH, &mut budget, &mut found);
    }
    found.into_iter().take(FONT_SCAN_FILE_LIMIT).collect()
}

/// Canonical font roots, user directories first as fontconfig orders them.
fn system_font_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if cfg!(target_os = "linux") || cfg!(target_os = "freebsd") {
        if let Some(data) = std::env::var_os("XDG_DATA_HOME") {
            roots.push(PathBuf::from(data).join("fonts"));
        }
        if let Some(home) = std::env::var_os("HOME") {
            let home = PathBuf::from(home);
            roots.push(home.join(".local/share/fonts"));
            roots.push(home.join(".fonts"));
        }
        roots.extend(
            [
                "/usr/local/share/fonts",
                "/usr/share/fonts",
                "/run/current-system/sw/share/fonts",
            ]
            .map(PathBuf::from),
        );
    } else if cfg!(target_os = "macos") {
        if let Some(home) = std::env::var_os("HOME") {
            roots.push(PathBuf::from(home).join("Library/Fonts"));
        }
        roots.extend(
            [
                "/Library/Fonts",
                "/System/Library/Fonts",
                "/System/Library/AssetsV2/com_apple_MobileAsset_Font7",
            ]
            .map(PathBuf::from),
        );
    } else if cfg!(windows) {
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            roots.push(PathBuf::from(local).join("Microsoft/Windows/Fonts"));
        }
        if let Some(windir) = std::env::var_os("WINDIR") {
            roots.push(PathBuf::from(windir).join("Fonts"));
        }
    }
    // Android/iOS/consoles ship fonts at fixed paths already covered by the
    // candidate list; scanning their system roots is neither useful nor safe.
    let mut seen_roots = BTreeSet::new();
    roots
        .into_iter()
        .filter_map(|root| std::fs::canonicalize(root).ok())
        .filter(|root| root.is_dir() && seen_roots.insert(root.clone()))
        .collect()
}

/// Collects canonical font paths below `dir`, which must itself be canonical.
fn collect_font_files(dir: &Path, depth: usize, budget: &mut usize, files: &mut BTreeSet<PathBuf>) {
    if depth == 0 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        // Every visited entry counts, not only fonts, so deep directories
        // and trees of bitmap or Type 1 fonts stay bounded too.
        let Some(left) = budget.checked_sub(1) else {
            return;
        };
        *budget = left;
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let name = entry.path();
        // Nix profiles and Debian alternatives link fonts, and whole font
        // directories, from elsewhere. Follow links to their targets: the
        // depth and entry limits bound a link back into its own tree, and
        // the canonical target dedups a font reached by two paths.
        let (path, is_dir, is_file) = if kind.is_symlink() {
            let Ok(target) = std::fs::canonicalize(&name) else {
                continue;
            };
            let (is_dir, is_file) = (target.is_dir(), target.is_file());
            (target, is_dir, is_file)
        } else {
            (name.clone(), kind.is_dir(), kind.is_file())
        };
        if is_dir {
            collect_font_files(&path, depth - 1, budget, files);
        } else if is_file && (is_font_file(&name) || is_font_file(&path)) {
            files.insert(path);
        }
    }
}

fn is_font_file(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            matches!(
                extension.to_ascii_lowercase().as_str(),
                "ttf" | "otf" | "ttc" | "otc"
            )
        })
}

/// The first face of the font file at `path` whose `cmap` maps every char of
/// `required` and, when `family` (lowercased) is given, whose `name` table
/// records that family. Reads only the collection header, each face's table
/// directory and the tables checked, not the whole file: glyph outlines are
/// most of a CJK font, so a miss costs a few KiB instead of megabytes. Counts
/// the faces it checks.
fn find_covering_face<T>(
    path: &Path,
    family: Option<&str>,
    required: &[char],
    faces: &mut usize,
    mut accept: impl FnMut(u32) -> Option<T>,
) -> Option<T> {
    let mut file = File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let offsets = face_offsets(&mut file, len)?;
    // Collection faces often share one cmap; check each table once.
    let mut checked: Option<((u64, u64), bool)> = None;
    for (face, offset) in offsets.into_iter().enumerate() {
        let Some(tables) = table_directory(&mut file, len, offset) else {
            continue;
        };
        let Some(cmap) = table_location(&tables, b"cmap") else {
            continue;
        };
        *faces += 1;
        if let Some(family) = family {
            let named = table_location(&tables, b"name")
                .and_then(|(at, size)| read_at(&mut file, len, at, size as usize))
                .is_some_and(|data| names_family(&data, family));
            if !named {
                continue;
            }
        }
        let covers = match checked {
            Some((location, covers)) if location == cmap => covers,
            _ => read_at(&mut file, len, cmap.0, cmap.1 as usize)
                .is_some_and(|data| cmap_covers(&data, required)),
        };
        if covers && let Some(value) = accept(face as u32) {
            return Some(value);
        }
        checked = Some((cmap, covers));
    }
    None
}

fn face_offsets(file: &mut File, len: u64) -> Option<Vec<u64>> {
    let header = read_at(file, len, 0, 12)?;
    Some(match ttf_parser::fonts_in_collection(&header) {
        Some(count) => read_at(
            file,
            len,
            12,
            count.min(MAX_COLLECTION_FACES) as usize * 4,
        )?
        .chunks_exact(4)
        .map(|offset| u64::from(be_u32(offset)))
        .collect(),
        None => vec![0],
    })
}

/// The table records of the face whose table directory starts at
/// `face_offset`, 16 bytes each.
fn table_directory(file: &mut File, len: u64, face_offset: u64) -> Option<Vec<u8>> {
    let directory = read_at(file, len, face_offset, 12)?;
    let tables = usize::from(u16::from_be_bytes([directory[4], directory[5]]));
    read_at(file, len, face_offset + 12, tables * 16)
}

/// Offset and length of the table `tag` among `records`. Table offsets count
/// from the start of the file, in collections too.
fn table_location(records: &[u8], tag: &[u8; 4]) -> Option<(u64, u64)> {
    records
        .chunks_exact(16)
        .find(|record| &record[..4] == tag)
        .map(|record| {
            (
                be_u32(&record[8..12]).into(),
                be_u32(&record[12..16]).into(),
            )
        })
}

/// Whether a `name` table records `family` (lowercased) as a family name
/// (name ID 1) in any language. A face carries localized family names, such
/// as both "MS Gothic" and "ＭＳ ゴシック", and GDI accepts either.
fn names_family(name: &[u8], family: &str) -> bool {
    let Some(table) = ttf_parser::name::Table::parse(name) else {
        return false;
    };
    table.names.into_iter().any(|record| {
        record.name_id == ttf_parser::name_id::FAMILY
            && record
                .to_string()
                .is_some_and(|name| name.trim().to_lowercase() == family)
    })
}

/// Mirrors ttf-parser's `Face::glyph_index`, which ab_glyph's `glyph_id`
/// uses: a char is covered when any Unicode subtable maps it to a glyph.
fn cmap_covers(cmap: &[u8], required: &[char]) -> bool {
    let Some(table) = ttf_parser::cmap::Table::parse(cmap) else {
        return false;
    };
    required.iter().all(|&ch| {
        table
            .subtables
            .into_iter()
            .any(|subtable| subtable.is_unicode() && subtable.glyph_index(u32::from(ch)).is_some())
    })
}

/// `len` bytes at `offset`, refusing ranges past the end of the file so a
/// corrupt length cannot request a huge allocation.
fn read_at(file: &mut File, file_len: u64, offset: u64, len: usize) -> Option<Vec<u8>> {
    if offset.checked_add(len as u64)? > file_len {
        return None;
    }
    file.seek(SeekFrom::Start(offset)).ok()?;
    let mut bytes = vec![0; len];
    file.read_exact(&mut bytes).ok()?;
    Some(bytes)
}

fn be_u32(bytes: &[u8]) -> u32 {
    u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

/// Bounded per-session cache of fully parsed faces.
const SYSTEM_FONT_CACHE_LIMIT: usize = 8;
/// Metadata tables are tiny; caps keep a corrupt length from allocating a
/// large buffer while indexing an untrusted font directory.
const MAX_NAME_TABLE_BYTES: u64 = 1 << 20;
const MAX_OS2_TABLE_BYTES: u64 = 64 << 10;

/// Lazily indexed system font families with a bounded per-session face cache.
#[derive(Default)]
pub(crate) struct SystemFonts {
    index: OnceLock<SystemFontIndex>,
    cache: Mutex<Vec<CachedFace>>,
}

impl SystemFonts {
    fn loaded_index(&self) -> &SystemFontIndex {
        self.index.get_or_init(build_system_font_index)
    }

    pub(crate) fn families(&self) -> Vec<String> {
        self.loaded_index().families.clone()
    }

    pub(crate) fn contains(&self, family: &str) -> bool {
        let key = normalize_family_name(family);
        !key.is_empty() && self.loaded_index().aliases.contains_key(&key)
    }

    pub(crate) fn load(&self, family: &str) -> Option<FontArc> {
        let key = normalize_family_name(family);
        if key.is_empty() {
            return None;
        }
        let index = self.loaded_index();
        let &family_id = index.aliases.get(&key)?;
        if let Some(font) = cached_face(&self.cache, family_id) {
            return font;
        }
        let locations = index.faces.get(family_id)?;
        let font = locations
            .iter()
            .find_map(|location| FontProvider::load_file(&location.path, location.face_index).ok());
        cache_face(&self.cache, family_id, font.clone());
        font
    }
}

struct SystemFontIndex {
    families: Vec<String>,
    aliases: HashMap<String, usize>,
    faces: Vec<Vec<FaceLocation>>,
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct FaceLocation {
    // Upright faces closest to regular weight sort first.
    style: (bool, u16, bool),
    path: PathBuf,
    face_index: u32,
}

struct CachedFace {
    family: usize,
    font: Option<FontArc>,
}

fn normalize_family_name(family: &str) -> String {
    family.trim().to_lowercase()
}

fn build_system_font_index() -> SystemFontIndex {
    index_font_files(&discovered_font_files(&system_font_roots()))
}

fn index_font_files(files: &[PathBuf]) -> SystemFontIndex {
    index_faces(files.iter().flat_map(|path| scan_font_file(path)).collect())
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct FamilyName {
    language_rank: u8,
    name_id_rank: u8,
    text: String,
}

struct ParsedFace {
    location: FaceLocation,
    names: Vec<FamilyName>,
}

fn scan_font_file(path: &Path) -> Vec<ParsedFace> {
    let Ok(mut file) = File::open(path) else {
        return Vec::new();
    };
    let Ok(len) = file.metadata().map(|metadata| metadata.len()) else {
        return Vec::new();
    };
    face_offsets(&mut file, len)
        .unwrap_or_default()
        .into_iter()
        .enumerate()
        .filter_map(|(index, offset)| {
            let tables = table_directory(&mut file, len, offset)?;
            let (at, size) = table_location(&tables, b"name")?;
            if size > MAX_NAME_TABLE_BYTES {
                return None;
            }
            let data = read_at(&mut file, len, at, size as usize)?;
            let names = family_names(&data);
            if names.is_empty() {
                return None;
            }
            let style = table_location(&tables, b"OS/2")
                .filter(|&(_, size)| size <= MAX_OS2_TABLE_BYTES)
                .and_then(|(at, size)| {
                    let data = read_at(&mut file, len, at, size as usize)?;
                    let table = ttf_parser::os2::Table::parse(&data)?;
                    Some((
                        table.style() != ttf_parser::Style::Normal,
                        table.weight().to_number().abs_diff(400),
                        table.is_bold(),
                    ))
                })
                .unwrap_or_default();
            Some(ParsedFace {
                location: FaceLocation {
                    style,
                    path: path.to_owned(),
                    face_index: index as u32,
                },
                names,
            })
        })
        .collect()
}

fn family_names(data: &[u8]) -> Vec<FamilyName> {
    use ttf_parser::name_id;
    let Some(table) = ttf_parser::name::Table::parse(data) else {
        return Vec::new();
    };
    table
        .names
        .into_iter()
        .filter_map(|record| {
            // Typographic family groups the legacy weight-specific GDI names.
            let name_id_rank = match record.name_id {
                name_id::TYPOGRAPHIC_FAMILY => 0,
                name_id::FAMILY => 1,
                name_id::WWS_FAMILY => 2,
                _ => return None,
            };
            let text = record.to_string()?;
            let text = text.trim();
            if text.is_empty() || text.chars().any(char::is_control) {
                return None;
            }
            Some(FamilyName {
                text: text.to_owned(),
                language_rank: name_language_rank(&record),
                name_id_rank,
            })
        })
        .collect()
}

fn name_language_rank(record: &ttf_parser::name::Name<'_>) -> u8 {
    use ttf_parser::{Language, PlatformId};
    match record.language() {
        Language::Chinese_PeoplesRepublicOfChina | Language::Chinese_Singapore => 0,
        Language::Chinese_Taiwan | Language::Chinese_HongKongSAR | Language::Chinese_MacaoSAR => 1,
        Language::Japanese_Japan => 2,
        Language::English_UnitedStates => 3,
        _ => {
            if (record.platform_id == PlatformId::Windows && record.language_id & 0x03ff == 0x0009)
                || (record.platform_id == PlatformId::Unicode && record.language_id == 0)
            {
                3
            } else {
                4
            }
        }
    }
}

fn index_faces(faces: Vec<ParsedFace>) -> SystemFontIndex {
    // A localized face can bridge two previously seen names. Merge their
    // families before choosing display names and the preferred regular face.
    let mut parent: Vec<usize> = (0..faces.len()).collect();
    let mut aliases = HashMap::new();
    for (index, face) in faces.iter().enumerate() {
        for name in &face.names {
            if let Some(first) = aliases.insert(normalize_family_name(&name.text), index) {
                union_root(&mut parent, first, index);
            }
        }
    }
    #[derive(Default)]
    struct Family {
        names: Vec<FamilyName>,
        locations: Vec<FaceLocation>,
    }
    let mut groups = HashMap::<usize, Family>::new();
    for (index, face) in faces.into_iter().enumerate() {
        let family = groups.entry(find_root(&mut parent, index)).or_default();
        family.names.extend(face.names);
        family.locations.push(face.location);
    }
    let mut groups: Vec<_> = groups.into_values().collect();
    for group in &mut groups {
        group.names.sort();
        group.locations.sort();
    }
    groups.sort_by(|a, b| a.names[0].text.cmp(&b.names[0].text));
    let mut index = SystemFontIndex {
        families: Vec::with_capacity(groups.len()),
        faces: Vec::with_capacity(groups.len()),
        aliases,
    };
    for (id, group) in groups.into_iter().enumerate() {
        index.families.push(group.names[0].text.clone());
        index.faces.push(group.locations);
        for name in group.names {
            index.aliases.insert(normalize_family_name(&name.text), id);
        }
    }
    index
}

fn find_root(parent: &mut [usize], mut index: usize) -> usize {
    while parent[index] != index {
        parent[index] = parent[parent[index]];
        index = parent[index];
    }
    index
}

fn union_root(parent: &mut [usize], left: usize, right: usize) {
    let left = find_root(parent, left);
    let right = find_root(parent, right);
    if left != right {
        let (root, child) = if left < right {
            (left, right)
        } else {
            (right, left)
        };
        parent[child] = root;
    }
}

fn cached_face(cache: &Mutex<Vec<CachedFace>>, family: usize) -> Option<Option<FontArc>> {
    let mut cache = cache
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let position = cache.iter().position(|entry| entry.family == family)?;
    let entry = cache.remove(position);
    let font = entry.font.clone();
    cache.push(entry);
    Some(font)
}

fn cache_face(cache: &Mutex<Vec<CachedFace>>, family: usize, font: Option<FontArc>) {
    let mut cache = cache
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    cache.retain(|entry| entry.family != family);
    while cache.len() >= SYSTEM_FONT_CACHE_LIMIT {
        cache.remove(0);
    }
    cache.push(CachedFace { family, font });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_font_and_face_fail_explicitly() {
        assert!(FontProvider::load_bytes(vec![0; 64], 0).is_err());
        assert!(FontProvider::load_file("/nonexistent/ethornell-font.ttf", 0).is_err());
    }

    #[test]
    fn coverage_reports_missing_without_process_cache() {
        let font = FontProvider::load_system_cjk_font().expect("system CJK font");
        assert!(FontProvider::missing_glyphs(&font, "A日本語中文\n").is_empty());
        assert_eq!(
            FontProvider::missing_glyphs(&font, "\u{10ffff}\u{10ffff}"),
            vec!['\u{10ffff}']
        );
        assert!(FontProvider::require_coverage(&font, "\u{10ffff}").is_err());
        assert!(FontProvider::require_coverage(&font, "日本語").is_ok());
    }

    /// A Nix-style tree: fonts and font directories linked from a store
    /// outside the root, plus a link back into the root itself.
    #[cfg(unix)]
    #[test]
    fn font_scan_follows_links_and_dedups_targets() {
        use std::os::unix::fs::symlink;
        let root = std::env::temp_dir().join(format!("ethornell-font-scan-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let store = root.join("store");
        let fonts = root.join("fonts");
        std::fs::create_dir_all(store.join("wqy")).unwrap();
        std::fs::create_dir_all(fonts.join("latin")).unwrap();
        for file in [
            fonts.join("latin/Arimo.ttf"),
            fonts.join("readme.txt"),
            store.join("DroidSansFallback.ttf"),
            store.join("wqy/wqy-zenhei.ttc"),
        ] {
            std::fs::write(file, b"").unwrap();
        }
        symlink(
            store.join("DroidSansFallback.ttf"),
            fonts.join("DroidSansFallback.ttf"),
        )
        .unwrap();
        symlink(store.join("wqy"), fonts.join("wqy")).unwrap();
        symlink(&fonts, fonts.join("loop")).unwrap();

        let files = discovered_font_files(&[std::fs::canonicalize(&fonts).unwrap()]);
        let canonical_root = std::fs::canonicalize(&root).unwrap();
        let _ = std::fs::remove_dir_all(&root);
        let names: Vec<_> = files
            .iter()
            .map(|path| path.strip_prefix(&canonical_root).unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            names,
            [
                "fonts/latin/Arimo.ttf",
                "store/DroidSansFallback.ttf",
                "store/wqy/wqy-zenhei.ttc"
            ]
        );
    }

    /// The header-and-cmap check must pick the same face as parsing the
    /// whole font with ab_glyph would.
    #[test]
    fn cmap_check_agrees_with_parsed_faces() {
        let files: Vec<PathBuf> = super::super::SYSTEM_CJK_FONT_CANDIDATES
            .iter()
            .filter_map(|path| std::fs::canonicalize(path).ok())
            .chain(
                discovered_font_files(&system_font_roots())
                    .into_iter()
                    .take(64),
            )
            .collect();
        assert!(!files.is_empty(), "no system font files to compare");
        for required in ["A日本語中文", "A日本語中文简体繁體", "Ag", "\u{0378}"] {
            for path in &files {
                let bytes = std::fs::read(path).unwrap();
                let parsed = (0..MAX_COLLECTION_FACES)
                    .map_while(|face| {
                        Some((face, FontProvider::load_bytes(bytes.clone(), face).ok()?))
                    })
                    .find(|(_, font)| FontProvider::missing_glyphs(font, required).is_empty())
                    .map(|(face, _)| face);
                let checked =
                    find_covering_face(path, None, &required_chars(required), &mut 0, Some);
                assert_eq!(checked, parsed, "{} for {required:?}", path.display());
            }
        }
    }

    #[test]
    fn rejected_collection_face_does_not_hide_later_faces_with_the_same_cmap() {
        // Two TTC entries share one table directory and a format-0 cmap mapping A to glyph 1.
        let mut collection = b"ttcf\0\x01\0\0\0\0\0\x02\0\0\0\x14\0\0\0\x14".to_vec();
        collection.extend_from_slice(&[0, 1, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0]);
        collection.extend_from_slice(b"cmap\0\0\0\0");
        collection.extend_from_slice(&48u32.to_be_bytes());
        collection.extend_from_slice(&274u32.to_be_bytes());
        collection.extend_from_slice(&[0, 0, 0, 1, 0, 3, 0, 1, 0, 0, 0, 12, 0, 0, 1, 6, 0, 0]);
        let mut glyph_ids = [0; 256];
        glyph_ids[b'A' as usize] = 1;
        collection.extend_from_slice(&glyph_ids);
        let path = std::env::temp_dir().join(format!(
            "ethornell-face-selection-{}.ttc",
            std::process::id()
        ));
        std::fs::write(&path, collection).unwrap();
        let found = find_covering_face(&path, None, &['A'], &mut 0, |index| {
            (index == 1).then_some(index)
        });
        std::fs::remove_file(path).unwrap();
        assert_eq!(found, Some(1));
    }

    /// A `name` table (format 0) of Windows Unicode records.
    fn name_table(records: &[(u16, u16, &str)]) -> Vec<u8> {
        let strings: Vec<Vec<u8>> = records
            .iter()
            .map(|(_, _, text)| text.encode_utf16().flat_map(u16::to_be_bytes).collect())
            .collect();
        let count = records.len() as u16;
        let mut table = Vec::new();
        for value in [0, count, 6 + 12 * count] {
            table.extend(value.to_be_bytes());
        }
        let mut offset = 0u16;
        for ((language, name_id, _), bytes) in records.iter().zip(&strings) {
            for value in [3, 1, *language, *name_id, bytes.len() as u16, offset] {
                table.extend(value.to_be_bytes());
            }
            offset += bytes.len() as u16;
        }
        strings.iter().for_each(|bytes| table.extend(bytes));
        table
    }

    #[test]
    fn family_matches_any_localized_name_without_case() {
        let table = name_table(&[
            (0x409, 1, "MS Gothic"),
            (0x411, 1, "ＭＳ ゴシック"),
            (0x409, 4, "MS Mincho"),
        ]);
        assert!(names_family(&table, &"ＭＳ ゴシック".to_lowercase()));
        assert!(names_family(&table, &"MS GOTHIC".to_lowercase()));
        // Only family names (ID 1) count, not the full name (ID 4).
        assert!(!names_family(&table, "ms mincho"));
        assert!(!names_family(&table, "ms"));
        assert!(!names_family(&[0, 0], "ms gothic"));
    }

    #[test]
    fn installed_face_is_found_by_family_name() {
        let path = super::super::SYSTEM_CJK_FONT_CANDIDATES
            .iter()
            .filter_map(|path| std::fs::canonicalize(path).ok())
            .chain(discovered_font_files(&system_font_roots()))
            .next()
            .expect("system font file");
        let bytes = std::fs::read(&path).unwrap();
        let face = ttf_parser::Face::parse(&bytes, 0).unwrap();
        let family = face
            .names()
            .into_iter()
            .filter(|name| name.name_id == ttf_parser::name_id::FAMILY)
            .find_map(|name| name.to_string())
            .expect("family name");
        let mut search = SystemFontSearch::new("A");
        assert!(search.first_match(Some(&family.to_lowercase())).is_some());
        assert!(search.first_match(Some("ethornell no such face")).is_none());
        // A missing face falls back to the coverage search.
        assert!(
            FontProvider::load_system_for_text_preferring(&["Ethornell No Such Face"], "A").is_ok()
        );
    }

    #[test]
    fn truncated_or_corrupt_font_headers_are_rejected() {
        let dir = std::env::temp_dir().join(format!("ethornell-font-bad-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut huge_collection = b"ttcf\0\x01\0\0\xff\xff\xff\xff".to_vec();
        huge_collection.extend([0; 8]);
        let mut cmap_past_end = vec![0, 1, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0];
        cmap_past_end.extend(b"cmap\0\0\0\0\0\0\0\x1c\x7f\xff\xff\xff");
        for (name, bytes) in [
            ("empty.ttf", Vec::new()),
            ("short.ttf", b"\0\x01\0\0".to_vec()),
            ("collection.ttc", huge_collection),
            ("cmap.ttf", cmap_past_end),
        ] {
            let path = dir.join(name);
            std::fs::write(&path, bytes).unwrap();
            assert_eq!(
                find_covering_face(&path, None, &['A'], &mut 0, Some),
                None,
                "{name}"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn explicit_ttc_face_and_invalid_index_are_respected() {
        let path = super::super::SYSTEM_CJK_FONT_CANDIDATES
            .iter()
            .find(|path| Path::new(path).is_file())
            .expect("system font file");
        let bytes = std::fs::read(path).unwrap();
        assert!(FontProvider::load_bytes(bytes.clone(), 0).is_ok());
        assert!(FontProvider::load_bytes(bytes, u32::MAX).is_err());
    }

    #[test]
    fn localized_family_names_prefer_simplified_then_traditional_japanese_english() {
        let names = [
            (0x0804, 1, "简体字"),
            (0x0404, 1, "繁體字"),
            (0x0411, 1, "日本語"),
            (0x0409, 16, "English"),
        ];
        for i in 0..names.len() {
            let mut records = names[i..].to_vec();
            records.reverse();
            records.extend([(0x0804, 1, ""), (0x0804, 1, "bad\0name")]);
            let best = family_names(&name_table(&records))
                .into_iter()
                .min()
                .unwrap();
            assert_eq!(best.text, names[i].2);
        }
    }

    #[test]
    fn families_group_localized_aliases_and_prefer_regular_collection_face() {
        // Two weights and a separate family in a single TTC. Table offsets
        // are absolute, including for the second and third faces.
        let mut collection = b"ttcf\0\x01\0\0\0\0\0\x03".to_vec();
        collection.resize(24, 0);
        for (i, (weight, names)) in [
            (
                700u16,
                name_table(&[(0x409, 1, "Shared Bold"), (0x409, 16, "Shared")]),
            ),
            (
                400,
                name_table(&[(0x409, 1, "SHARED"), (0x804, 1, "共享字体")]),
            ),
            (400, name_table(&[(0x409, 1, "Another")])),
        ]
        .into_iter()
        .enumerate()
        {
            let offset = collection.len() as u32;
            collection[12 + i * 4..16 + i * 4].copy_from_slice(&offset.to_be_bytes());
            collection.extend([0, 1, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0]);
            let mut os2 = vec![0u8; 96];
            os2[0..2].copy_from_slice(&4u16.to_be_bytes());
            os2[4..6].copy_from_slice(&weight.to_be_bytes());
            for (tag, at, len) in [
                (b"name", offset + 44, names.len()),
                (b"OS/2", offset + 44 + names.len() as u32, os2.len()),
            ] {
                collection.extend(tag);
                collection.extend([0; 4]);
                collection.extend(at.to_be_bytes());
                collection.extend((len as u32).to_be_bytes());
            }
            collection.extend(names);
            collection.extend(os2);
        }
        let path = std::env::temp_dir().join(format!("ethornell-index-{}.ttc", std::process::id()));
        std::fs::write(&path, collection).unwrap();
        let index = index_font_files(std::slice::from_ref(&path));
        std::fs::remove_file(path).unwrap();
        assert_eq!(index.families, ["Another", "共享字体"]);
        for alias in ["shared", "shared bold", "共享字体"] {
            assert_eq!(index.aliases[alias], 1);
        }
        assert_eq!(index.faces[1][0].face_index, 1);
        assert_eq!(index.faces[1][1].face_index, 0);
        assert_eq!(index.faces[0][0].face_index, 2);
    }

    #[test]
    fn default_system_fonts_is_lazy_and_cache_is_bounded() {
        let fonts = SystemFonts::default();
        assert!(fonts.index.get().is_none());
        let _ = fonts.families();
        assert!(fonts.index.get().is_some());

        let font = FontProvider::load_system_cjk_font().expect("system CJK font");
        let cache = SystemFonts::default();
        for family in 0..(SYSTEM_FONT_CACHE_LIMIT + 3) {
            cache_face(&cache.cache, family, Some(font.clone()));
        }
        {
            let cached = cache.cache.lock().unwrap();
            assert_eq!(cached.len(), SYSTEM_FONT_CACHE_LIMIT);
            assert!(cached.iter().all(|entry| entry.family >= 3));
        }
        assert!(cached_face(&cache.cache, 3).is_some());
        cache_face(&cache.cache, 999, Some(font));
        let cached = cache.cache.lock().unwrap();
        assert_eq!(cached.len(), SYSTEM_FONT_CACHE_LIMIT);
        assert!(cached.iter().any(|entry| entry.family == 3));
        assert!(!cached.iter().any(|entry| entry.family == 4));
    }

    #[test]
    fn installed_families_are_sorted_and_reuse_cached_faces() {
        let fonts = SystemFonts::default();
        let families = fonts.families();
        assert!(families.windows(2).all(|pair| pair[0] < pair[1]));
        assert!(!fonts.contains(""));
        assert!(fonts.load("").is_none());
        // A system font directory may be empty. The synthetic collection
        // above exercises alias and weight selection on every platform.
        if families.is_empty() {
            return;
        }
        let (family, font) = families
            .iter()
            .find_map(|family| fonts.load(family).map(|face| (family, face)))
            .expect("load an indexed system family");
        let alias = format!("  {}  ", family.to_lowercase());
        assert!(fonts.contains(family));
        assert!(fonts.contains(&alias));
        let same = fonts.load(&alias).unwrap();
        assert!(std::ptr::eq(same.font_data(), font.font_data()));
    }

}
