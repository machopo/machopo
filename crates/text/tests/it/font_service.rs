use std::collections::HashMap;
use std::sync::{Arc, Mutex};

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

    fn fallback(&mut self, script: [u8; 4]) -> Vec<u32> {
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
    fonts.resolve_text("Hello");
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
