//! Which fonts a `font-family` list asks the font collection for, in order,
//! as Chrome finds them (Blink's `FontFallbackMap` and `AlternateFamilyName`,
//! Skia's Linux `kFontEquivMap`, and Chrome's default generic families).

use fontique::{Collection, FamilyId};
use rustc_hash::FxHashMap;

/// CSS generic font families supported by machopo.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GenericFamily {
    Serif,
    SansSerif,
    Monospace,
    Cursive,
    Fantasy,
    SystemUi,
}

impl GenericFamily {
    pub fn to_fontique(self) -> fontique::GenericFamily {
        match self {
            Self::Serif => fontique::GenericFamily::Serif,
            Self::SansSerif => fontique::GenericFamily::SansSerif,
            Self::Monospace => fontique::GenericFamily::Monospace,
            Self::Cursive => fontique::GenericFamily::Cursive,
            Self::Fantasy => fontique::GenericFamily::Fantasy,
            Self::SystemUi => fontique::GenericFamily::SystemUi,
        }
    }
}

/// One entry of a `font-family` list.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum FontFamily {
    Named(String),
    Generic(GenericFamily),
}

impl FontFamily {
    pub fn named(name: impl Into<String>) -> Self {
        Self::Named(name.into())
    }
}

/// An expanded font family stack entry ready to look up in a collection.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum FamilyName {
    Named(String),
    Generic(fontique::GenericFamily),
}

/// What a family list resolves differently on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    Linux,
    MacOs,
    Windows,
}

impl Platform {
    pub const CURRENT: Self = if cfg!(target_os = "windows") {
        Self::Windows
    } else if cfg!(target_os = "macos") {
        Self::MacOs
    } else {
        Self::Linux
    };
}

/// Skia's `kFontEquivMap`: each font with its class of metric-compatible
/// ones, in Skia's order (a name's class is its first entry's).
const METRIC_COMPATIBLE: &[(&str, &str)] = &[
    ("sans", "Arial"),
    ("sans", "Arimo"),
    ("sans", "Liberation Sans"),
    ("serif", "Times New Roman"),
    ("serif", "Tinos"),
    ("serif", "Liberation Serif"),
    ("mono", "Courier New"),
    ("mono", "Cousine"),
    ("mono", "Liberation Mono"),
    ("symbol", "Symbol"),
    ("symbol", "Symbol Neu"),
    ("cambria", "Cambria"),
    ("cambria", "Caladea"),
    ("calibri", "Calibri"),
    ("calibri", "Carlito"),
];

/// The standard font, Chrome's default on Linux.
const STANDARD: &str = "Times New Roman";

/// `name`'s class of metric-compatible fonts (Skia's `GetFontEquivClass`).
fn class_of(name: &str) -> Option<&'static str> {
    METRIC_COMPATIBLE
        .iter()
        .find(|(_, font)| font.eq_ignore_ascii_case(name))
        .map(|&(class, _)| class)
}

/// The other fonts Skia takes for `name`: those whose class is `name`'s.
fn metric_compatible(name: &str) -> impl Iterator<Item = &'static str> {
    let class = class_of(name);
    METRIC_COMPATIBLE
        .iter()
        .map(|&(_, font)| font)
        .filter(move |font| {
            class.is_some() && class_of(font) == class && !font.eq_ignore_ascii_case(name)
        })
}

/// Blink's `AlternateFamilyName`: the name tried when `name` isn't there.
/// On Windows Courier New has none, Courier being a bitmap font there.
fn alternate(name: &str, platform: Platform) -> Option<&'static str> {
    let pairs: &[(&str, &str)] = &[
        ("Courier", "Courier New"),
        ("Courier New", "Courier"),
        ("Times", "Times New Roman"),
        ("Times New Roman", "Times"),
        ("Arial", "Helvetica"),
        ("Helvetica", "Arial"),
    ];
    pairs
        .iter()
        .find(|(from, _)| from.eq_ignore_ascii_case(name))
        .map(|&(_, to)| to)
        .filter(|to| !(platform == Platform::Windows && *to == "Courier"))
}

/// The families the shaper is to try for `families`, in order, on
/// `platform`: the list ends in the UA's standard font.
pub fn font_stack(families: &[FontFamily], platform: Platform) -> Vec<FamilyName> {
    let mut stack = Stack::default();
    for family in families {
        match family {
            FontFamily::Named(name) => stack.named(name, platform),
            FontFamily::Generic(generic) => stack.generic(*generic, platform),
        }
    }
    // The UA's standard font when none of the listed ones is available,
    // then fontique's `serif` should that be missing too.
    if platform == Platform::Linux {
        stack.named(STANDARD, platform);
    }
    stack.push_generic(fontique::GenericFamily::Serif);
    stack.out
}

/// Where a family list's names and generic families are found: the font
/// collection itself, or what the browser gives of the system's fonts
/// (`font_service`).
pub trait FamilyLookup {
    /// The family `name` is, as the shaper finds a name: a family it can't
    /// load isn't one.
    fn named(&mut self, name: &str) -> Option<FamilyId>;
    /// The families `generic` stands for.
    fn generic(&mut self, generic: fontique::GenericFamily) -> Vec<FamilyId>;
}

impl FamilyLookup for Collection {
    fn named(&mut self, name: &str) -> Option<FamilyId> {
        self.family_by_name(name).map(|family| family.id())
    }

    fn generic(&mut self, generic: fontique::GenericFamily) -> Vec<FamilyId> {
        self.generic_families(generic).collect()
    }
}

/// What each `font-family` value came to in the font collection (Blink's
/// `FontFallbackMap`): a value's names are looked up once; text in it
/// afterwards gives the shaper the families themselves.
#[derive(Default)]
pub struct FontFallbackMap {
    lists: FxHashMap<Box<[FontFamily]>, Box<[FamilyId]>>,
    /// Names looked up since [`Self::take_looked_up`].
    looked_up: usize,
}

impl FontFallbackMap {
    /// Looks `families` up in `fonts`, unless it has been: expands through
    /// Chrome's [`font_stack`] for web CSS.
    pub fn resolve(&mut self, fonts: &mut impl FamilyLookup, families: &[FontFamily]) {
        if self.lists.contains_key(families) {
            return;
        }
        let mut ids = Vec::new();
        for family in font_stack(families, Platform::CURRENT) {
            match family {
                FamilyName::Named(name) => {
                    self.looked_up = self.looked_up.wrapping_add(1);
                    ids.extend(fonts.named(&name));
                }
                FamilyName::Generic(generic) => {
                    ids.extend(fonts.generic(generic));
                }
            }
        }
        self.lists.insert(families.into(), ids.into());
    }

    /// Looks `families` up directly without web CSS alias expansion or a
    /// trailing standard font (for browser UI text such as `system-ui`).
    pub fn resolve_direct(fonts: &mut impl FamilyLookup, families: &[FontFamily]) -> Vec<FamilyId> {
        let mut ids = Vec::new();
        for family in families {
            match family {
                FontFamily::Named(name) => ids.extend(fonts.named(name)),
                FontFamily::Generic(generic) => ids.extend(fonts.generic(generic.to_fontique())),
            }
        }
        ids
    }

    /// The families of `families`, which [`Self::resolve`] looked up.
    pub fn ids(&self, families: &[FontFamily]) -> &[FamilyId] {
        self.lists
            .get(families)
            .expect("resolved before shaping was begun")
    }

    /// Forgets every value: the collection has other fonts, or a generic
    /// family stands for other families.
    pub fn clear(&mut self) {
        self.lists.clear();
    }

    /// The names looked up since the last call.
    pub fn take_looked_up(&mut self) -> usize {
        std::mem::take(&mut self.looked_up)
    }
}

#[derive(Default)]
struct Stack {
    out: Vec<FamilyName>,
}

impl Stack {
    /// `name` and what Chrome takes for it, each name once.
    fn named(&mut self, name: &str, platform: Platform) {
        self.push_with_metric_compatible(name, platform);
        if let Some(alternate) = alternate(name, platform) {
            self.push_with_metric_compatible(alternate, platform);
        }
    }

    fn push_with_metric_compatible(&mut self, name: &str, platform: Platform) {
        self.push(name);
        if platform == Platform::Linux {
            for font in metric_compatible(name) {
                self.push(font);
            }
        }
    }

    fn push(&mut self, name: &str) {
        let seen = self.out.iter().any(
            |family| matches!(family, FamilyName::Named(seen) if seen.eq_ignore_ascii_case(name)),
        );
        if !seen {
            self.out.push(FamilyName::Named(name.to_owned()));
        }
    }

    fn generic(&mut self, generic: GenericFamily, platform: Platform) {
        let named = match generic {
            GenericFamily::Serif => Some(STANDARD),
            GenericFamily::SansSerif => Some("Arial"),
            GenericFamily::Cursive => Some("Comic Sans MS"),
            GenericFamily::Fantasy => Some("Impact"),
            GenericFamily::Monospace | GenericFamily::SystemUi => None,
        };
        if platform == Platform::Linux
            && let Some(named) = named
        {
            self.named(named, platform);
            return;
        }
        self.push_generic(generic.to_fontique());
    }

    fn push_generic(&mut self, generic: fontique::GenericFamily) {
        let family = FamilyName::Generic(generic);
        if !self.out.contains(&family) {
            self.out.push(family);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stack(css: &[&str], platform: Platform) -> Vec<String> {
        let families: Vec<FontFamily> = css
            .iter()
            .map(|name| match *name {
                "serif" => FontFamily::Generic(GenericFamily::Serif),
                "sans-serif" => FontFamily::Generic(GenericFamily::SansSerif),
                "monospace" => FontFamily::Generic(GenericFamily::Monospace),
                "cursive" => FontFamily::Generic(GenericFamily::Cursive),
                "fantasy" => FontFamily::Generic(GenericFamily::Fantasy),
                "system-ui" => FontFamily::Generic(GenericFamily::SystemUi),
                name => FontFamily::Named(name.into()),
            })
            .collect();
        font_stack(&families, platform)
            .into_iter()
            .map(|family| match family {
                FamilyName::Named(name) => name,
                FamilyName::Generic(generic) => format!("<{generic:?}>"),
            })
            .collect()
    }

    const LINUX_END: [&str; 5] = [
        "Times New Roman",
        "Tinos",
        "Liberation Serif",
        "Times",
        "<Serif>",
    ];

    fn linux(css: &[&str], expected: &[&str]) {
        let end = LINUX_END.iter().filter(|end| !expected.contains(end));
        let expected: Vec<&str> = expected.iter().chain(end).copied().collect();
        assert_eq!(stack(css, Platform::Linux), expected, "{css:?}");
    }

    #[test]
    fn linux_takes_chromes_names_for_each() {
        linux(
            &["Helvetica Neue", "Helvetica", "Verdana", "sans-serif"],
            &[
                "Helvetica Neue",
                "Helvetica",
                "Arial",
                "Arimo",
                "Liberation Sans",
                "Verdana",
            ],
        );
        linux(
            &["ARIAL"],
            &["ARIAL", "Arimo", "Liberation Sans", "Helvetica"],
        );
        linux(&["Liberation Sans"], &["Liberation Sans", "Arial", "Arimo"]);
        linux(
            &["Times"],
            &["Times", "Times New Roman", "Tinos", "Liberation Serif"],
        );
        linux(
            &["Courier"],
            &["Courier", "Courier New", "Cousine", "Liberation Mono"],
        );
        linux(
            &["Calibri", "Cambria"],
            &["Calibri", "Carlito", "Cambria", "Caladea"],
        );
        linux(&["SimSun", "ＭＳ 明朝"], &["SimSun", "ＭＳ 明朝"]);
        linux(&["Symbol"], &["Symbol", "Symbol Neu"]);
        linux(&["Palatino"], &["Palatino"]);
        linux(
            &["sans-serif"],
            &["Arial", "Arimo", "Liberation Sans", "Helvetica"],
        );
        linux(&["serif"], &[]);
        linux(&["cursive", "fantasy"], &["Comic Sans MS", "Impact"]);
        linux(&["monospace"], &["<Monospace>"]);
        linux(&["system-ui"], &["<SystemUi>"]);
    }

    #[test]
    fn macos_and_windows_take_the_alternate_names() {
        assert_eq!(
            stack(&["Helvetica", "sans-serif"], Platform::MacOs),
            ["Helvetica", "Arial", "<SansSerif>", "<Serif>"]
        );
        assert_eq!(
            stack(&["Liberation Sans", "cursive"], Platform::MacOs),
            ["Liberation Sans", "<Cursive>", "<Serif>"]
        );
        assert_eq!(
            stack(&["Courier New"], Platform::MacOs),
            ["Courier New", "Courier", "<Serif>"]
        );
        assert_eq!(
            stack(&["Courier New"], Platform::Windows),
            ["Courier New", "<Serif>"]
        );
        assert_eq!(
            stack(&["Courier", "Times"], Platform::Windows),
            [
                "Courier",
                "Courier New",
                "Times",
                "Times New Roman",
                "<Serif>"
            ]
        );
    }

    #[test]
    fn a_value_is_the_families_the_collection_has() {
        use fontique::{Blob, CollectionOptions};
        use std::sync::Arc;

        let mut collection = Collection::new(CollectionOptions {
            shared: false,
            system_fonts: false,
        });
        let mut register =
            |bytes: &'static [u8]| collection.register_fonts(Blob::new(Arc::new(bytes)), None)[0].0;
        let ahem = register(include_bytes!("../../../resources/test_fonts/Ahem.ttf"));
        let lato = register(include_bytes!(
            "../../../resources/test_fonts/Lato-Medium.ttf"
        ));
        collection.set_generic_families(fontique::GenericFamily::Serif, std::iter::once(ahem));
        let mut map = FontFallbackMap::default();
        let value = [
            FontFamily::Named("No such family".into()),
            FontFamily::Named("Lato".into()),
        ];
        map.resolve(&mut collection, &value);
        assert_eq!(map.ids(&value), [lato, ahem]);
        // Calling resolve again hits the cache without looking up names again.
        let first_lookups = map.take_looked_up();
        assert!(first_lookups > 0);
        map.resolve(&mut collection, &value);
        assert_eq!(map.take_looked_up(), 0);
        map.resolve(&mut collection, &value[..1]);
        assert_eq!(map.ids(&value[..1]), [ahem]);
    }
}
