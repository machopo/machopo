//! The system's fonts as one process finds them and another uses them
//! (Chromium's `FontDataService`): the browser has the system's fonts
//! ([`SystemFontManager`], what `FontDataServiceImpl` answers from), and a
//! renderer's text asks it for what it needs as it needs it
//! ([`FontDataService`]), opening no font file and asking the system
//! nothing itself.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use fontique::{
    Blob, Collection, CollectionOptions, FallbackKey, FamilyId, FontInfoOverride, FontStyle,
    FontWeight, FontWidth, GenericFamily, Script, SourceCache, SourceKind,
};
use gfx::HanLanguage;
use read_fonts::types::NameId;
use read_fonts::{FileRef, FontRef, TableProvider};
use rustc_hash::{FxHashMap, FxHashSet};
use smallvec::SmallVec;

use crate::font_families::FamilyLookup;
use crate::fonts::{SystemFonts, font_has_usable_em};
use crate::han;

/// What a renderer is given of the system's fonts at the start: each name
/// a family goes by and its family number, and the families each generic
/// family stands for, in [`fontique::GenericFamily::all`]'s order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FontNames {
    pub names: Vec<(String, u32)>,
    pub families: u32,
    pub generics: Vec<Vec<u32>>,
}

/// A face's slant, as the system has it (`fontique::FontStyle`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FaceStyle {
    Normal,
    Italic,
    /// An angle in degrees, if the face has one.
    Oblique(Option<f32>),
}

/// One face of a family: which file it is in (a number the browser gave
/// the file), which of the file's faces it is, and what the system says
/// of it.
#[derive(Debug, Clone, PartialEq)]
pub struct FontFace {
    pub file: u32,
    pub index: u32,
    pub weight: f32,
    pub style: FaceStyle,
    /// As a ratio of the normal width.
    pub width: f32,
}

/// A family's faces, and its name as the system has it (the first of its
/// names).
#[derive(Debug, Clone, PartialEq)]
pub struct FontFamilyFaces {
    pub name: String,
    pub faces: Vec<FontFace>,
}

/// How many files one answer gives at most: a message's handles.
pub const FONT_FILES_PER_CALL: usize = 16;

/// A font file's bytes, as the renderer reads them (a mapping of the file
/// the browser opened).
pub type FontFileBytes = Arc<dyn AsRef<[u8]> + Send + Sync>;

/// Maximum UTF-8 byte length accepted by [`FontDataService::unique_name`].
pub const FONT_UNIQUE_NAME_MAX_BYTES: usize = 256;

/// How a renderer asks the browser of the system's fonts (Chromium's
/// `font_data_service::mojom::FontDataService`): each call waits for its
/// answer. Asked only for numbers [`FontNames`] or an earlier answer gave.
pub trait FontDataService {
    /// The faces of family `family`; none if it has none any more, or
    /// there is no answer.
    fn family(&mut self, family: u32) -> Option<FontFamilyFaces>;
    /// The families text of `script` (an ISO 15924 tag) falls back to. Of
    /// Chinese characters alone, `language` is whose shapes they are wanted in,
    /// or else the system's language's.
    fn fallback(&mut self, script: [u8; 4], language: Option<HanLanguage>) -> Vec<u32>;
    /// The bytes of each of `files` (at most [`FONT_FILES_PER_CALL`]), in
    /// order: none for one that couldn't be opened.
    fn files(&mut self, files: &[u32]) -> Vec<Option<FontFileBytes>>;
    /// The `(file, index)` of a single system font face whose OpenType full
    /// font name (name ID 4) or PostScript name (name ID 6) matches `name`,
    /// case-insensitively.
    fn unique_name(&mut self, _name: &str) -> Option<(u32, u32)> {
        None
    }
}

/// The system's fonts as the browser answers of them (what Chromium's
/// `FontDataServiceImpl` asks its `SkFontMgr`): the same lookups a
/// renderer's own collection of the system's fonts would make, with the
/// families and the files each a number.
pub struct SystemFontManager {
    collection: Collection,
    _source_cache: SourceCache,
    /// Each family's id in `collection`, by its number.
    families: Vec<FamilyId>,
    numbers: FxHashMap<FamilyId, u32>,
    names: FontNames,
    /// Each file a face was answered with, by its number.
    files: Vec<PathBuf>,
    file_numbers: FxHashMap<PathBuf, u32>,
    /// Case-folded OpenType full (ID 4) and PostScript (ID 6) names mapped to
    /// `(path, face_index)`, populated lazily on the first `unique_name` call.
    unique_names: Option<FxHashMap<String, (PathBuf, u32)>>,
}

impl SystemFontManager {
    pub fn new(fonts: SystemFonts) -> Self {
        let (collection, source_cache) = fonts.into_parts();
        Self::with_parts(collection, source_cache)
    }

    /// The fonts in `directories` as though they were the system's, each
    /// generic family of `generics` (by its CSS keyword) the family named
    /// with it, for tests.
    pub fn for_testing(directories: &[&Path], generics: &[(&str, &str)]) -> Self {
        let mut collection = Collection::new(CollectionOptions {
            shared: false,
            system_fonts: false,
        });
        collection.load_fonts_from_paths(directories);
        for &(generic, name) in generics {
            if let (Some(generic), Some(family)) =
                (GenericFamily::parse(generic), collection.family_id(name))
            {
                collection.set_generic_families(generic, std::iter::once(family));
            }
        }
        Self::with_parts(collection, SourceCache::default())
    }

    /// As though the system's font for Chinese characters in each of `fonts`'
    /// languages were the family named with it, for tests.
    pub fn with_han_fonts_for_testing(mut self, fonts: &[(HanLanguage, &str)]) -> Self {
        for &(language, name) in fonts {
            let family = self.collection.family_id(name);
            self.collection
                .set_fallbacks(han::fallback_key(Some(language)), family.into_iter());
        }
        self
    }

    fn with_parts(mut collection: Collection, source_cache: SourceCache) -> Self {
        let families: Vec<FamilyId> = collection.family_ids().collect();
        let numbers: FxHashMap<FamilyId, u32> = families
            .iter()
            .zip(0_u32..)
            .map(|(&id, number)| (id, number))
            .collect();
        let mut names: Vec<String> = collection.family_names().map(str::to_owned).collect();
        names.sort_unstable();
        let names = names
            .into_iter()
            .filter_map(|name| {
                let number = *numbers.get(&collection.family_id(&name)?)?;
                Some((name, number))
            })
            .collect();
        let generics = GenericFamily::all()
            .iter()
            .map(|&generic| {
                collection
                    .generic_families(generic)
                    .filter_map(|id| numbers.get(&id).copied())
                    .collect()
            })
            .collect();
        let names = FontNames {
            names,
            families: u32::try_from(families.len()).unwrap_or(u32::MAX),
            generics,
        };
        Self {
            collection,
            _source_cache: source_cache,
            families,
            numbers,
            names,
            files: Vec::new(),
            file_numbers: FxHashMap::default(),
            unique_names: None,
        }
    }

    /// What every renderer is given at the start.
    pub fn names(&self) -> &FontNames {
        &self.names
    }

    /// Family `family`'s faces, each in a file of the system's (each file
    /// numbered the first time it is answered with); none if it has no
    /// such face, or there is no such family.
    pub fn family(&mut self, family: u32) -> Option<FontFamilyFaces> {
        let id = *self.families.get(usize::try_from(family).ok()?)?;
        let info = self.collection.family(id)?;
        let mut faces = Vec::new();
        for font in info.fonts() {
            // A system's font is in a file; one of bytes alone isn't the
            // system's to give.
            let SourceKind::Path(path) = font.source().kind() else {
                continue;
            };
            let Some(file) = self.file_number(path) else {
                continue;
            };
            faces.push(FontFace {
                file,
                index: font.index(),
                weight: font.weight().value(),
                style: match font.style() {
                    FontStyle::Normal => FaceStyle::Normal,
                    FontStyle::Italic => FaceStyle::Italic,
                    FontStyle::Oblique(angle) => FaceStyle::Oblique(angle),
                },
                width: font.width().ratio(),
            });
        }
        (!faces.is_empty()).then(|| FontFamilyFaces {
            name: info.name().to_owned(),
            faces,
        })
    }

    fn file_number(&mut self, path: &Path) -> Option<u32> {
        if let Some(&number) = self.file_numbers.get(path) {
            return Some(number);
        }
        let number = u32::try_from(self.files.len()).ok()?;
        self.files.push(path.to_path_buf());
        self.file_numbers.insert(path.to_path_buf(), number);
        Some(number)
    }

    /// The families text of `script` falls back to
    /// ([`FontDataService::fallback`]).
    pub fn fallback(&mut self, script: [u8; 4], language: Option<HanLanguage>) -> Vec<u32> {
        let key = if script == HAN {
            han::fallback_key(language)
        } else {
            FallbackKey::new(Script::from_bytes(script), None)
        };
        self.collection
            .fallback_families(key)
            .filter_map(|id| self.numbers.get(&id).copied())
            .collect()
    }

    /// How many files have been answered with: every file's number is
    /// below it.
    pub fn files_numbered(&self) -> u32 {
        u32::try_from(self.files.len()).unwrap_or(u32::MAX)
    }

    /// File `file`'s path, if it has been answered with.
    pub fn file(&self, file: u32) -> Option<&Path> {
        self.files
            .get(usize::try_from(file).ok()?)
            .map(PathBuf::as_path)
    }

    /// Looks up a single indexed system face by case-folded OpenType full font
    /// name (ID 4) or PostScript name (ID 6), assigning its file number if
    /// found so the caller can fetch bytes through `file()`.
    pub fn unique_name(&mut self, name: &str) -> Option<(u32, u32)> {
        if name.is_empty() || name.len() > FONT_UNIQUE_NAME_MAX_BYTES {
            return None;
        }
        if self.unique_names.is_none() {
            let mut index = FxHashMap::default();
            let mut seen_paths = FxHashSet::default();
            for &family_id in &self.families {
                let Some(info) = self.collection.family(family_id) else {
                    continue;
                };
                for font in info.fonts() {
                    let SourceKind::Path(path) = font.source().kind() else {
                        continue;
                    };
                    if !seen_paths.insert(path.to_path_buf()) {
                        continue;
                    }
                    let Ok(bytes) = std::fs::read(path.as_ref()) else {
                        continue;
                    };
                    for (folded, face_index) in extract_unique_font_names(&bytes) {
                        index
                            .entry(folded)
                            .or_insert_with(|| (path.to_path_buf(), face_index));
                    }
                }
            }
            self.unique_names = Some(index);
        }
        let key = fold(name);
        let (path, face_index) = self.unique_names.as_ref()?.get(&key)?.clone();
        let file = self.file_number(&path)?;
        Some((file, face_index))
    }
}

/// A renderer's side (Chromium's `font_data_service::FontManager`): what
/// of the system's fonts its collection has been given, and how it asks
/// for more.
pub struct ServedFonts {
    service: Box<dyn FontDataService>,
    /// Each name, as fontique folds it to look it up, and its family.
    names: FxHashMap<String, u32>,
    generics: Vec<Vec<u32>>,
    /// The generic families set in the collection.
    generics_set: FxHashSet<GenericFamily>,
    /// Each family asked for, and what it is in the collection (none: it
    /// has no face that could be loaded).
    loaded: FxHashMap<u32, Option<FamilyId>>,
    /// Each file asked for, and its bytes (none: it couldn't be opened).
    files: FxHashMap<u32, Option<Blob<u8>>>,
    /// The font collections registered: each family of its faces, and the
    /// faces' indices.
    collections: FxHashMap<u32, Vec<(FamilyId, Vec<u32>)>>,
    /// The scripts whose fallback has been set; of Chinese characters, for
    /// each language as [`FontDataService::fallback`] is asked for them.
    scripts: FxHashSet<([u8; 4], Option<HanLanguage>)>,
    /// Cached `local()` lookups by case-folded full or PostScript name.
    unique_cache: FxHashMap<String, Option<(Blob<u8>, u32)>>,
}

/// Latin, which text of no script of its own is shaped as.
const LATIN: [u8; 4] = *b"Latn";
/// Chinese characters, whose fallback is added to every script's.
const HAN: [u8; 4] = *b"Hani";

impl ServedFonts {
    pub fn new(names: FontNames, service: Box<dyn FontDataService>) -> Self {
        let FontNames {
            names, generics, ..
        } = names;
        let names = names
            .into_iter()
            .map(|(name, family)| (fold(&name), family))
            .collect();
        Self {
            service,
            names,
            generics,
            generics_set: FxHashSet::default(),
            loaded: FxHashMap::default(),
            files: FxHashMap::default(),
            collections: FxHashMap::default(),
            scripts: FxHashSet::default(),
            unique_cache: FxHashMap::default(),
        }
    }

    /// O(1) counts of loaded families, generics, and script fallbacks so
    /// [`crate::FontContext`] can bump its generation whenever new system
    /// fonts are fetched into the collection.
    pub(crate) fn loaded_counts(&self) -> (usize, usize, usize) {
        (
            self.loaded.len(),
            self.generics_set.len(),
            self.scripts.len(),
        )
    }

    /// Resolves a `@font-face` `local()` face through `FontDataService`,
    /// caching misses and reusing previously fetched font file blobs.
    pub(crate) fn unique_name(&mut self, name: &str) -> Option<(Blob<u8>, u32)> {
        if name.is_empty() || name.len() > FONT_UNIQUE_NAME_MAX_BYTES {
            return None;
        }
        let key = fold(name);
        if let Some(cached) = self.unique_cache.get(&key) {
            return cached.clone();
        }
        let resolved = self.service.unique_name(name).and_then(|(file, index)| {
            let blob = if let Some(existing) = self.files.get(&file) {
                existing.clone()?
            } else {
                let fetched = self
                    .service
                    .files(&[file])
                    .into_iter()
                    .next()
                    .flatten()
                    .map(Blob::new);
                self.files.insert(file, fetched.clone());
                fetched?
            };
            font_has_usable_em(blob.as_ref(), index).then_some((blob, index))
        });
        self.unique_cache.insert(key, resolved.clone());
        resolved
    }

    fn family(&mut self, collection: &mut Collection, family: u32) -> Option<FamilyId> {
        if let Some(&known) = self.loaded.get(&family) {
            return known;
        }
        let ours = self.load(collection, family);
        self.loaded.insert(family, ours);
        ours
    }

    fn load(&mut self, collection: &mut Collection, family: u32) -> Option<FamilyId> {
        let FontFamilyFaces { name, faces } = self.service.family(family)?;
        let mut missing: Vec<u32> = Vec::new();
        for face in &faces {
            if !self.files.contains_key(&face.file) && !missing.contains(&face.file) {
                missing.push(face.file);
            }
        }
        for files in missing.chunks(FONT_FILES_PER_CALL) {
            let mut given = self.service.files(files).into_iter();
            for &file in files {
                let bytes = given.next().flatten().map(Blob::new);
                self.files.insert(file, bytes);
            }
        }
        let usable: Vec<(&FontFace, &Blob<u8>)> = faces
            .iter()
            .filter_map(|face| Some((face, self.files.get(&face.file)?.as_ref()?)))
            // Skip faces without a `head` table or with `unitsPerEm == 0`
            // (e.g. Apple bitmap fonts such as GB18030 Bitmap).
            .filter(|(face, blob)| font_has_usable_em(blob.as_ref(), face.index))
            .collect();
        // Of faces that match alike the first is taken, and the collection
        // puts those it is given before those the family has: the last goes
        // first.
        let mut ours = None;
        for (at, &(face, blob)) in usable.iter().enumerate().rev() {
            let id = if is_font_collection(blob.as_ref()) {
                // Its faces go together, where its first one is.
                let of_file = |other: &&(&FontFace, _)| other.0.file == face.file;
                if usable[..at].iter().any(|other| of_file(&other)) {
                    continue;
                }
                let families = self.collections.entry(face.file).or_insert_with(|| {
                    collection
                        .register_fonts(blob.clone(), None)
                        .into_iter()
                        .map(|(id, fonts)| (id, fonts.iter().map(|font| font.index()).collect()))
                        .collect()
                });
                usable[at..].iter().filter(of_file).find_map(|(face, _)| {
                    families
                        .iter()
                        .find(|(_, indices)| indices.contains(&face.index))
                        .map(|&(id, _)| id)
                })
            } else {
                let info = FontInfoOverride {
                    family_name: Some(&name),
                    width: Some(FontWidth::from_ratio(face.width)),
                    style: Some(match face.style {
                        FaceStyle::Normal => FontStyle::Normal,
                        FaceStyle::Italic => FontStyle::Italic,
                        FaceStyle::Oblique(angle) => FontStyle::Oblique(angle),
                    }),
                    weight: Some(FontWeight::new(face.weight)),
                    axes: None,
                    unicode_range: None,
                };
                collection
                    .register_fonts(blob.clone(), Some(info))
                    .first()
                    .map(|&(id, _)| id)
            };
            ours = id.or(ours);
        }
        ours
    }

    /// Before `text` is shaped in styles whose `lang` says `languages`, for a
    /// user who reads `user` (`han::languages`): loads the fallback families of
    /// every script in `text`, Latin's if it has none of its own, and those of
    /// Chinese characters, so the collection can serve fallback queries
    /// synchronously.
    pub fn prepare_text(
        &mut self,
        collection: &mut Collection,
        text: &str,
        languages: &[Option<HanLanguage>],
        user: Option<HanLanguage>,
    ) {
        let mut new: SmallVec<[([u8; 4], Option<HanLanguage>); 4]> = SmallVec::new();
        let scripts = &self.scripts;
        let mut want = |script: [u8; 4], language: Option<HanLanguage>| {
            if !scripts.contains(&(script, language)) && !new.contains(&(script, language)) {
                new.push((script, language));
            }
        };
        let han_languages = |script: Script| {
            let each = move |&language| han::languages(script, language, user);
            languages.iter().flat_map(each)
        };
        han_languages(Script::from_bytes(HAN)).for_each(|language| want(HAN, language));
        let mut any_script = false;
        // A text of Latin and of what takes the script around it (most are:
        // letters with quotes and dashes) asks for Latin's alone, whether a
        // letter of its own or none makes it so, without a script looked up
        // for each of its characters.
        if !text.is_ascii() && !text.chars().all(crate::analysis::script::stays_latin) {
            use icu_properties::props::Script as IcuScript;
            let scripts = icu_properties::CodePointMapData::<IcuScript>::new();
            let names = icu_properties::PropertyNamesShort::<IcuScript>::new();
            // The last character's: most are of the script of the one before.
            let mut last = IcuScript::Common;
            for ch in text.chars() {
                let script = scripts.get(ch);
                if script == last
                    || matches!(
                        script,
                        IcuScript::Common | IcuScript::Inherited | IcuScript::Unknown
                    )
                {
                    continue;
                }
                last = script;
                any_script = true;
                let Some(script) = names.get(script).and_then(|name| Script::parse(name).ok())
                else {
                    continue;
                };
                if han::is_written_among_han(script) {
                    han_languages(script).for_each(|language| want(HAN, language));
                } else {
                    want(script.to_bytes(), None);
                }
            }
        }
        if !any_script {
            want(LATIN, None);
        }
        for (script, language) in new {
            self.scripts.insert((script, language));
            let families = self.service.fallback(script, language);
            let ours: Vec<FamilyId> = families
                .into_iter()
                .filter_map(|family| self.family(collection, family))
                .collect();
            if !ours.is_empty() {
                let key = if script == HAN {
                    han::fallback_key(language)
                } else {
                    FallbackKey::new(Script::from_bytes(script), None)
                };
                collection.set_fallbacks(key, ours.into_iter());
            }
        }
    }

    /// How a family list's names and generic families are found.
    pub fn lookup<'a>(&'a mut self, collection: &'a mut Collection) -> Served<'a> {
        Served {
            served: self,
            collection,
        }
    }
}

/// [`ServedFonts`] and the collection it fills, as a family list is looked
/// up.
pub struct Served<'a> {
    served: &'a mut ServedFonts,
    collection: &'a mut Collection,
}

impl FamilyLookup for Served<'_> {
    fn named(&mut self, name: &str) -> Option<FamilyId> {
        match self.served.names.get(&fold(name)) {
            Some(&family) => self.served.family(self.collection, family),
            None => self
                .collection
                .family_by_name(name)
                .map(|family| family.id()),
        }
    }

    fn generic(&mut self, generic: GenericFamily) -> Vec<FamilyId> {
        if !self.served.generics_set.contains(&generic) {
            self.served.generics_set.insert(generic);
            let index = GenericFamily::all()
                .iter()
                .position(|&each| each == generic);
            let families = index
                .and_then(|index| self.served.generics.get(index))
                .cloned()
                .unwrap_or_default();
            let ours: Vec<FamilyId> = families
                .into_iter()
                .filter_map(|family| self.served.family(self.collection, family))
                .collect();
            self.collection
                .set_generic_families(generic, ours.into_iter());
        }
        self.collection.generic_families(generic).collect()
    }
}

pub(crate) fn fold(name: &str) -> String {
    name.chars().flat_map(char::to_lowercase).collect()
}

/// Extracts case-folded OpenType full font names (ID 4) and PostScript names
/// (ID 6) paired with their face index from a single SFNT or font collection.
pub(crate) fn extract_unique_font_names(bytes: &[u8]) -> Vec<(String, u32)> {
    let mut out = Vec::new();
    let mut collect_face = |font: &FontRef<'_>, face_index: u32| {
        let Ok(name_table) = font.name() else {
            return;
        };
        let strings = name_table.string_data();
        for record in name_table.name_record() {
            if !matches!(
                record.name_id(),
                NameId::FULL_NAME | NameId::POSTSCRIPT_NAME
            ) {
                continue;
            }
            let Ok(text) = record.string(strings) else {
                continue;
            };
            let decoded: String = text.chars().collect();
            if !decoded.is_empty() {
                out.push((fold(&decoded), face_index));
            }
        }
    };
    match FileRef::new(bytes) {
        Ok(FileRef::Font(font)) => collect_face(&font, 0),
        Ok(FileRef::Collection(collection)) => {
            for (idx, face) in collection.iter().enumerate() {
                if let (Ok(font), Ok(face_index)) = (face, u32::try_from(idx)) {
                    collect_face(&font, face_index);
                }
            }
        }
        Err(_) => {}
    }
    out
}

fn is_font_collection(bytes: &[u8]) -> bool {
    matches!(
        read_fonts::FileRef::new(bytes),
        Ok(read_fonts::FileRef::Collection(_))
    )
}
