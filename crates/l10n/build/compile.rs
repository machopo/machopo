//! The languages' sentences checked and compiled, and a function for each
//! generated: what the build script does but for the files. The tests run it
//! on languages with something wrong.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use message_format::compiler::{CatalogBuilder, FunctionManifest, ResourceInput};
use message_format_resource_toml::parse_resource_toml;

/// The language the others are translated from, shown where one of them
/// lacks a sentence.
const SOURCE: &str = "en-US";

/// [`SOURCE`] with other letters, and longer ([`pseudo`]).
const PSEUDO: &str = "en-XA";

/// What a folder's language is looked up as, where that isn't its name. Who
/// reads `zh-HK` is given `zh-Hant`, then `zh`, as CLDR has them, never a
/// neighbour as `zh-TW`: so a folder with a region stands for all of the
/// language, or script, that has none of its own.
const LOOKED_UP_AS: [(&str, &str); 3] = [("en-US", "en"), ("zh-CN", "zh"), ("zh-TW", "zh-Hant")];

/// What sentences may call and enclose. Without this, one that isn't there
/// would be found only as the sentence is shown.
const FUNCTIONS: &str = r#"
[functions.integer]
format = true
select = true
[functions.integer.options.useGrouping]
value = "literal"
[functions.key]
format = true
"#;

/// What a sentence may enclose: what is drawn as a key ([`key`]).
const KEY: [&str; 2] = ["{#key}", "{/key}"];

/// The variables that are numbers; the others are text.
const NUMBERS: [&str; 4] = ["count", "days", "length", "limit"];

/// The files of what ends up in a document (web pages, and the pages in place
/// of those that can't be shown), whose functions give the words alone
/// (`UiStrings::plain`).
const IN_DOCUMENTS: [&str; 2] = ["errors", "page"];

/// A language's files, by name.
pub type Files = BTreeMap<String, String>;
/// The languages, by tag.
pub type Locales = BTreeMap<String, Files>;

pub struct Output {
    /// `strings.rs`.
    pub code: String,
    /// Each language's sentences, compiled: `zh-TW` is `zh-TW.mf2`, which the
    /// code includes.
    pub catalogs: Vec<(String, Vec<u8>)>,
    /// What isn't right, but shows: a sentence in English, one without its
    /// site.
    pub warnings: Vec<String>,
}

/// What a sentence of [`SOURCE`] is, for a translation to agree with.
struct Sentence {
    text: String,
    variables: Vec<String>,
    /// Whether it says what is on a key, and so is delivered in parts.
    key: bool,
}

/// A language's sentences, by file and name.
type Sentences = BTreeMap<(String, String), Sentence>;

pub fn compile(locales: &Locales) -> Result<Output, String> {
    let files = locales
        .get(SOURCE)
        .ok_or_else(|| format!("no language {SOURCE}"))?;
    let (source, english) = read(SOURCE, files, str::to_owned)?;
    let names = function_names(&english)?;

    let mut warnings = Vec::new();
    let mut catalogs = vec![catalog(SOURCE, source)?];
    for (locale, files) in locales.iter().filter(|(locale, _)| *locale != SOURCE) {
        let (builder, sentences) = read(locale, files, str::to_owned)?;
        compare(locale, &sentences, &english, &mut warnings)?;
        catalogs.push(catalog(locale, builder)?);
    }
    catalogs.push(catalog(PSEUDO, read(PSEUDO, files, pseudo)?.0)?);

    Ok(Output {
        code: code(&catalogs, &english, &names),
        catalogs,
        warnings,
    })
}

/// `files` read, each sentence as `change` makes it.
fn read(
    locale: &str,
    files: &Files,
    change: fn(&str) -> String,
) -> Result<(CatalogBuilder, Sentences), String> {
    let mut builder = CatalogBuilder::new();
    let functions = FunctionManifest::parse(FUNCTIONS).map_err(|error| error.to_string())?;
    builder.set_function_manifest(functions);
    let mut sentences = Sentences::new();
    for (file, text) in files {
        let path = format!("locales/{locale}/{file}");
        let error = |error: &dyn std::fmt::Display| format!("{path}: {error}");
        let group = file
            .strip_suffix(".toml")
            .ok_or_else(|| error(&"not a .toml file"))?;
        let mut input: ResourceInput = parse_resource_toml(&path, text).map_err(|e| error(&e))?;
        for message in &mut input.resources {
            if message.source.trim().is_empty() {
                return Err(error(&format_args!("`{}` is empty", message.id)));
            }
            message.source = change(&message.source);
            let sentence = Sentence {
                text: message.source.clone(),
                variables: Vec::new(),
                key: key(&message.source)
                    .map_err(|e| error(&format_args!("`{}` {e}", message.id)))?,
            };
            sentences.insert((group.to_owned(), message.id.clone()), sentence);
        }
        // Its error says which file and where.
        builder
            .add_resource_input(input)
            .map_err(|error| error.to_string())?;
    }
    let mut variables: BTreeMap<&str, Vec<&str>> = builder.message_arguments().collect();
    for ((_, id), sentence) in &mut sentences {
        let variables = variables.remove(id.as_str()).unwrap_or_default();
        sentence.variables = variables.into_iter().map(str::to_owned).collect();
    }
    Ok((builder, sentences))
}

/// `locale` compiled. The errors say which file, and where in it.
fn catalog(locale: &str, builder: CatalogBuilder) -> Result<(String, Vec<u8>), String> {
    match builder.compile().into_result() {
        Ok(catalog) => Ok((locale.to_owned(), catalog.bytes)),
        Err(errors) => {
            let errors: Vec<String> = errors.iter().map(ToString::to_string).collect();
            Err(errors.join("\n"))
        }
    }
}

/// Whether `text` encloses anything as a [`KEY`]. The compiler leaves it to
/// who draws the markup what one not closed is, or closed before it begins:
/// here it is an error.
fn key(text: &str) -> Result<bool, String> {
    let mut tags = Vec::new();
    for placeholder in text.split('{') {
        if placeholder.trim_start().starts_with(['#', '/']) {
            let end = placeholder.find('}').unwrap_or(placeholder.len());
            tags.push(format!("{{{}}}", placeholder.split_at(end).0));
        }
    }
    if tags.chunks(2).any(|pair| pair != KEY) {
        let tags = tags.concat();
        let [open, close] = KEY;
        return Err(format!("has {tags}, not {open} and then {close}"));
    }
    Ok(!tags.is_empty())
}

/// Whether `locale` has nothing that `english` hasn't; what it lacks goes to
/// `warnings`.
fn compare(
    locale: &str,
    sentences: &Sentences,
    english: &Sentences,
    warnings: &mut Vec<String>,
) -> Result<(), String> {
    let mut errors = Vec::new();
    for ((group, id), sentence) in sentences {
        let path = format!("locales/{locale}/{group}.toml");
        let Some(original) = english.get(&(group.clone(), id.clone())) else {
            errors.push(format!(
                "{path}: `{id}` isn't in locales/{SOURCE}/{group}.toml"
            ));
            continue;
        };
        for name in &sentence.variables {
            if !original.variables.contains(name) {
                errors.push(format!("{path}: `{id}` has no ${name}"));
            }
        }
        // What draws it takes the one or the other.
        if sentence.key != original.key {
            let has = if original.key { "no" } else { "a" };
            errors.push(format!(
                "{path}: `{id}` has {has} {{#key}}, unlike {SOURCE}'s"
            ));
        }
        for name in &original.variables {
            if !sentence.variables.contains(name) {
                warnings.push(format!("{path}: `{id}` doesn't say ${name}"));
            }
        }
    }
    if !errors.is_empty() {
        return Err(errors.join("\n"));
    }
    let mut missing: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for (group, id) in english.keys().filter(|key| !sentences.contains_key(key)) {
        missing.entry(group).or_default().push(id);
    }
    for (group, ids) in missing {
        let ids = ids.join(", ");
        warnings.push(format!(
            "locales/{locale}/{group}.toml: not translated: {ids}"
        ));
    }
    Ok(())
}

/// The function each sentence is, by its name: `new_tab` for `new-tab`.
fn function_names(english: &Sentences) -> Result<BTreeMap<&str, String>, String> {
    let mut names = BTreeMap::new();
    for (group, id) in english.keys() {
        let words = id.split('-').all(|word| {
            !word.is_empty()
                && word
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        });
        if !words || id.starts_with(|c: char| c.is_ascii_digit()) {
            return Err(format!(
                "locales/{SOURCE}/{group}.toml: `{id}` isn't lowercase words with - between them"
            ));
        }
        names.insert(id.as_str(), id.replace('-', "_"));
    }
    Ok(names)
}

/// `strings.rs`, which `src/lib.rs` includes.
fn code(
    catalogs: &[(String, Vec<u8>)],
    english: &Sentences,
    names: &BTreeMap<&str, String>,
) -> String {
    let looked_up_as = |locale: &str| {
        let mut names = LOOKED_UP_AS.iter();
        let name = names.find(|(folder, _)| *folder == locale);
        name.map_or(locale.to_owned(), |(_, name)| (*name).to_owned())
    };
    let mut out = format!(
        "const SOURCE: &str = {:?};\n\nconst CATALOGS: &[(&str, &[u8])] = &[\n",
        looked_up_as(SOURCE)
    );
    for (locale, _) in catalogs {
        if locale == PSEUDO {
            out.push_str("    #[cfg(debug_assertions)]\n");
        }
        let _ = writeln!(
            out,
            "    ({:?}, include_bytes!(\"{locale}.mf2\")),",
            looked_up_as(locale)
        );
    }
    out.push_str("];\n\n");
    let locales = catalogs.iter().map(|(locale, _)| locale.as_str());
    let locales: Vec<&str> = locales.filter(|locale| *locale != PSEUDO).collect();
    let _ = writeln!(
        out,
        "/// The languages there are translations to, and English (Chromium's\n\
         /// `l10n_util::GetLocalesWithStrings`).\n\
         pub const LOCALES_WITH_STRINGS: &[&str] = &{locales:?};\n"
    );

    let mut structs = String::new();
    let mut functions = String::new();
    let mut every = String::new();
    for ((group, id), sentence) in english {
        let name = &names[id.as_str()];
        let variables = &sentence.variables;
        let (parameter, field) = match variables.as_slice() {
            [] => (String::new(), ""),
            [one] => (format!(", {one}: {}", kind(one, "&str")), ""),
            _ => {
                let title = type_name(id);
                let text = variables.iter().any(|name| !is_number(name));
                let (declared, used) = if text { ("<'a>", "<'_>") } else { ("", "") };
                let _ = writeln!(
                    structs,
                    "/// What [`UiStrings::{name}`] is filled with.\n\
                     #[derive(Debug, Clone, Copy)]\n\
                     pub struct {title}{declared} {{"
                );
                for name in variables {
                    let _ = writeln!(structs, "    pub {name}: {},", kind(name, "&'a str"));
                }
                structs.push_str("}\n\n");
                (format!(", values: {title}{used}"), "values.")
            }
        };
        let (result, call) = if sentence.key {
            ("Vec<Part>", "parts")
        } else if IN_DOCUMENTS.contains(&group.as_str()) {
            ("String", "plain")
        } else {
            ("String", "text")
        };
        let values: Vec<String> = variables
            .iter()
            .map(|name| format!("({name:?}, Value::from({field}{name}))"))
            .collect();
        for line in sentence.text.trim().lines() {
            let _ = writeln!(functions, "    ///     {line}");
        }
        let _ = writeln!(
            functions,
            "    pub fn {name}(&mut self{parameter}) -> {result} {{\n        \
             self.{call}({id:?}, &[{}])\n    }}\n",
            values.join(", ")
        );
        let variables: Vec<(&String, bool)> = variables
            .iter()
            .map(|name| (name, is_number(name)))
            .collect();
        let _ = writeln!(every, "    ({id:?}, &{variables:?}),");
    }
    let _ = write!(
        out,
        "{structs}/// A function for each sentence of `locales/{SOURCE}/`, below what it says.\n\
         impl UiStrings {{\n{}}}\n\n\
         /// Every sentence, and its variables: whether each is a number.\n\
         #[cfg(test)]\n\
         const SENTENCES: &[(&str, &[(&str, bool)])] = &[\n{every}];\n",
        functions.strip_suffix('\n').unwrap_or(&functions)
    );
    out
}

fn is_number(variable: &str) -> bool {
    NUMBERS.contains(&variable)
}

fn kind(variable: &str, text: &'static str) -> &'static str {
    if is_number(variable) { "u64" } else { text }
}

/// `OpenApplicationAllowed` of `open-application-allowed`.
fn type_name(id: &str) -> String {
    let word = |word: &str| {
        let mut letters = word.chars();
        let first = letters.next().map(|c| c.to_ascii_uppercase());
        first.into_iter().chain(letters).collect::<String>()
    };
    id.split('-').map(word).collect()
}

/// `sentence` as nobody writes it, for what isn't in `locales/` to be told
/// from what is, and what has no room for a longer language to be seen: every
/// letter with an accent, and a third more of them (Chromium's `en-XA`).
/// Not what is filled in, nor the syntax.
fn pseudo(sentence: &str) -> String {
    // A sentence with declarations has its text within `{{` and `}}`.
    let text_depth = if sentence.trim_start().starts_with('.') {
        2
    } else {
        0
    };
    let mut out = String::new();
    let mut depth = 0_usize;
    let mut letters = 0_usize;
    let mut characters = sentence.chars();
    while let Some(c) = characters.next() {
        match c {
            '\\' => {
                out.push(c);
                out.extend(characters.next());
                continue;
            }
            '{' => depth = depth.saturating_add(1),
            '}' => {
                if depth == text_depth {
                    out.push_str(&"~".repeat(letters.div_ceil(3)));
                    letters = 0;
                }
                depth = depth.saturating_sub(1);
            }
            _ if depth == text_depth => {
                letters = letters.saturating_add(1);
                out.push(accented(c));
                continue;
            }
            _ => {}
        }
        out.push(c);
    }
    if text_depth == 0 {
        out.push_str(&"~".repeat(letters.div_ceil(3)));
    }
    out
}

fn accented(c: char) -> char {
    const PLAIN: &str = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ";
    const ACCENTED: &str = "áƀçđéƒĝĥíĵķĺḿñöþɋŕšţúṽŵẋýžÅƁÇĐÉƑĜĤÎĴĶĻṀÑÖÞɊŔŠŢÛṼŴẊÝŽ";
    let mut pairs = PLAIN.chars().zip(ACCENTED.chars());
    pairs
        .find(|(plain, _)| *plain == c)
        .map_or(c, |(_, accented)| accented)
}
