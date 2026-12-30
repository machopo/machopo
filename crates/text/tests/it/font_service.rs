use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use gfx::HanLanguage::{self, Japanese, Korean, SimplifiedChinese, TraditionalChinese};
use text::{
    AHEM, BaseDirection, FaceStyle, FontContext, FontDataService, FontFace, FontFamily,
    FontFamilyFaces, FontFileBytes, FontNames, LATO, ShapeContext, ShapeStyle, shape_line,
};

struct FakeService {
    families: HashMap<u32, FontFamilyFaces>,
    files: HashMap<u32, Vec<u8>>,
    fallbacks: HashMap<[u8; 4], Vec<u32>>,
    family_calls: Arc<Mutex<usize>>,
    file_calls: Arc<Mutex<usize>>,
}

impl FontDataService for FakeService {
    fn family(&mut self, family: u32) -> Option<FontFamilyFaces> {
        *self.family_calls.lock().unwrap() += 1;
        self.families.get(&family).cloned()
    }

    fn files(&mut self, files: &[u32]) -> Vec<Option<FontFileBytes>> {
        *self.file_calls.lock().unwrap() += 1;
        files
            .iter()
            .map(|&file| {
                self.files
                    .get(&file)
                    .map(|bytes| Arc::new(bytes.clone()) as FontFileBytes)
            })
            .collect()
    }

    fn fallback(&mut self, script: [u8; 4], _language: Option<HanLanguage>) -> Vec<u32> {
        self.fallbacks.get(&script).cloned().unwrap_or_default()
    }
}

#[test]
fn served_fonts_loads_families_lazily_and_bumps_generation() {
    let family_calls = Arc::new(Mutex::new(0));
    let file_calls = Arc::new(Mutex::new(0));

    let mut families = HashMap::new();
    families.insert(
        0,
        FontFamilyFaces {
            name: "Lato".to_owned(),
            faces: vec![FontFace {
                file: 0,
                index: 0,
                weight: 500.0,
                style: FaceStyle::Normal,
                width: 1.0,
            }],
        },
    );
    families.insert(
        1,
        FontFamilyFaces {
            name: "Ahem".to_owned(),
            faces: vec![FontFace {
                file: 1,
                index: 0,
                weight: 400.0,
                style: FaceStyle::Normal,
                width: 1.0,
            }],
        },
    );
    let mut files = HashMap::new();
    files.insert(0, LATO.to_vec());
    files.insert(1, AHEM.to_vec());
    let mut fallbacks = HashMap::new();
    fallbacks.insert(*b"Latn", vec![0]);

    let generics = fontique::GenericFamily::all()
        .iter()
        .map(|_| vec![0])
        .collect::<Vec<_>>();
    let names = FontNames {
        names: vec![("Lato".to_owned(), 0), ("Ahem".to_owned(), 1)],
        families: 2,
        generics,
    };

    let service = FakeService {
        families,
        files,
        fallbacks,
        family_calls: Arc::clone(&family_calls),
        file_calls: Arc::clone(&file_calls),
    };

    let mut fonts = FontContext::with_font_service(names, Box::new(service));
    let gen0 = fonts.generation();

    // First lookup loads Lato and bumps generation.
    let lato_ids = fonts.resolve_families_direct(&[FontFamily::named("Lato")]);
    assert_eq!(lato_ids.len(), 1);
    assert_eq!(*family_calls.lock().unwrap(), 1);
    assert_eq!(*file_calls.lock().unwrap(), 1);
    assert_ne!(fonts.generation(), gen0);
    let gen1 = fonts.generation();

    // Second lookup of the same family is cached without IPC or generation bump.
    let lato_ids_again = fonts.resolve_families_direct(&[FontFamily::named("Lato")]);
    assert_eq!(lato_ids_again, lato_ids);
    assert_eq!(*family_calls.lock().unwrap(), 1);
    assert_eq!(*file_calls.lock().unwrap(), 1);
    assert_eq!(fonts.generation(), gen1);

    // Resolve text populates script fallback without re-fetching Lato.
    fonts.resolve_text("Hello", &[None]);
    assert_eq!(*file_calls.lock().unwrap(), 1);

    let mut shaper = ShapeContext::new();
    let style = ShapeStyle::new(&lato_ids, 20.0);
    let line = shape_line(
        &mut fonts,
        &mut shaper,
        "Hello",
        BaseDirection::Ltr,
        &style,
        1.0,
    );
    assert!(line.width > 0.0);
    assert_eq!(line.runs.len(), 1);

    // Loading a second family (Ahem) fetches its bytes and advances generation.
    let ahem_ids = fonts.resolve_families_direct(&[FontFamily::named("Ahem")]);
    assert_eq!(ahem_ids.len(), 1);
    assert_eq!(*file_calls.lock().unwrap(), 2);
    assert_ne!(fonts.generation(), gen1);
}

/// A script, and of Chinese characters whose shapes, whose fallback families
/// were asked for.
type Asked = ([u8; 4], Option<HanLanguage>);

/// A service of no fonts that writes down what it is asked for.
struct AskedScripts(Arc<Mutex<Vec<Asked>>>);

impl FontDataService for AskedScripts {
    fn family(&mut self, _family: u32) -> Option<FontFamilyFaces> {
        None
    }

    fn files(&mut self, files: &[u32]) -> Vec<Option<FontFileBytes>> {
        files.iter().map(|_| None).collect()
    }

    fn fallback(&mut self, script: [u8; 4], language: Option<HanLanguage>) -> Vec<u32> {
        self.0.lock().unwrap().push((script, language));
        Vec::new()
    }
}

fn asking_for_scripts() -> (FontContext, Arc<Mutex<Vec<Asked>>>) {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let names = FontNames {
        names: Vec::new(),
        families: 0,
        generics: fontique::GenericFamily::all()
            .iter()
            .map(|_| Vec::new())
            .collect(),
    };
    let service = AskedScripts(Arc::clone(&asked));
    (
        FontContext::with_font_service(names, Box::new(service)),
        asked,
    )
}

#[test]
fn a_text_asks_for_the_fallbacks_of_its_scripts_once() {
    let (mut fonts, asked) = asking_for_scripts();
    let take = |asked: &Mutex<Vec<Asked>>| std::mem::take(&mut *asked.lock().unwrap());

    // Quotes and a dash, of no script of their own: Latin's, after Han's
    // that every text asks for.
    fonts.resolve_text("\u{201C}\u{2014}\u{201D}", &[None]);
    assert_eq!(take(&asked), [(*b"Hani", None), (*b"Latn", None)]);
    // Latin with letters past ASCII, punctuation and signs: asked already.
    fonts.resolve_text(
        "caf\u{E9} \u{201C}\u{17F}\u{2014}\u{20AC}\u{2192}\u{201D}",
        &[None],
    );
    assert_eq!(take(&asked), []);
    // A letter of another script among them is looked at, wherever it is.
    fonts.resolve_text("\u{201C}caf\u{E9}\u{201D} \u{3B1}", &[None]);
    assert_eq!(take(&asked), [(*b"Grek", None)]);
    fonts.resolve_text("\u{5D0} caf\u{E9}", &[None]);
    assert_eq!(take(&asked), [(*b"Hebr", None)]);
    fonts.resolve_text("\u{3B1}\u{5D0}\u{4E2D}", &[None]);
    assert_eq!(take(&asked), []);
}

#[test]
fn a_text_of_another_script_alone_asks_for_no_latin() {
    let (mut fonts, asked) = asking_for_scripts();
    fonts.resolve_text("\u{3B1}\u{3B2} \u{2014}", &[None]);
    assert_eq!(*asked.lock().unwrap(), [(*b"Hani", None), (*b"Grek", None)]);
    // And one with a Latin letter past ASCII asks for Latin's.
    fonts.resolve_text("\u{3B1}\u{E9}", &[None]);
    assert_eq!(
        *asked.lock().unwrap(),
        [(*b"Hani", None), (*b"Grek", None), (*b"Latn", None)]
    );
}

/// Chinese characters are asked for as the text's language writes them, as
/// the user's does where it says nothing of them, and in Chinese where a
/// language's font hasn't every one; once each.
#[test]
fn chinese_characters_are_asked_for_in_their_language() {
    let han = |language| (*b"Hani", Some(language));
    let (mut fonts, asked) = asking_for_scripts();
    let take = |asked: &Mutex<Vec<Asked>>| std::mem::take(&mut *asked.lock().unwrap());
    fonts.set_han_language(TraditionalChinese);

    fonts.resolve_text("\u{76F4}", &[None]);
    assert_eq!(take(&asked), [han(TraditionalChinese)]);
    fonts.resolve_text("\u{76F4}", &[Some(Japanese)]);
    assert_eq!(take(&asked), [han(Japanese)]);
    fonts.resolve_text("\u{76F4}", &[Some(Japanese), None, Some(Korean)]);
    assert_eq!(take(&asked), [han(Korean)]);
    // Latin, whose punctuation may be Chinese.
    fonts.resolve_text("a", &[Some(SimplifiedChinese)]);
    assert_eq!(take(&asked), [han(SimplifiedChinese), (*b"Latn", None)]);

    // Kana and Bopomofo are in the fonts of who writes them, and none of
    // their own are asked for.
    let (mut fonts, asked) = asking_for_scripts();
    fonts.set_han_language(SimplifiedChinese);
    fonts.resolve_text("\u{76F4}\u{3042}\u{30A2}", &[None]);
    assert_eq!(take(&asked), [han(SimplifiedChinese), han(Japanese)]);
    fonts.resolve_text("\u{3105}", &[None]);
    assert_eq!(take(&asked), [han(TraditionalChinese)]);
    let (mut fonts, asked) = asking_for_scripts();
    fonts.set_han_language(SimplifiedChinese);
    fonts.resolve_text("\u{3042}\u{3105}", &[Some(TraditionalChinese)]);
    assert_eq!(take(&asked), [han(TraditionalChinese)]);
}
