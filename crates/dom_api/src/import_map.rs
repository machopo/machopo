//! WHATWG HTML §8.1.6.5 Import Maps (Blink's `ImportMap` and
//! `ModulatorImplBase::{MergeExistingAndNewImportMaps,ResolveModuleSpecifier}`):
//! parsing `<script type="importmap">` JSON, normalizing and sorting `imports`,
//! `scopes`, and `integrity` in descending UTF-16 code unit order, merging
//! multiple import maps against a `Window`'s `resolved_module_set`, and
//! resolving module specifiers and integrity metadata.
//!
//! Engine-agnostic: JSON parsing uses `serde_json` with a small custom
//! `Deserialize` visitor that preserves ECMAScript `OwnPropertyKeys` iteration
//! order and last-key-wins duplicate semantics so normalized key collisions
//! match `JSON.parse`.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::fmt;

use dom::{Cx, ImportMap, ResolvedSpecifier, ScopeMap, SpecifierMap, Window};
use elise::Gc;
use serde::de::{Deserialize, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use url::Url;

/// A fatal error from parsing an import map string: JSON syntax errors report
/// `SyntaxError`, while invalid top-level or nested structure reports
/// `TypeError` (HTML's "parse an import map string").
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportMapError {
    Syntax(String),
    Type(String),
}

/// A parsed and normalized import map before merging into a `Window`'s
/// existing map.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ParsedImportMap {
    pub imports: SpecifierMap,
    pub scopes: ScopeMap,
    pub integrity: HashMap<Box<str>, Box<str>>,
}

/// HTML's "import map parse result": either a normalized import map or a fatal
/// error to rethrow at the window, plus any non-fatal console warnings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportMapParseResult {
    pub import_map: Option<ParsedImportMap>,
    pub error: Option<ImportMapError>,
    pub warnings: Vec<String>,
}

/// Compares two strings in UTF-16 code unit order (HTML's "code unit less
/// than"). ASCII strings compare identically in UTF-8 and UTF-16; non-ASCII
/// strings can differ between U+E000..=U+FFFF and supplementary plane code
/// points (U+10000..=U+10FFFF), whose UTF-16 lead surrogates (0xD800..=0xDBFF)
/// sort before 0xE000.
#[must_use]
pub fn cmp_utf16_code_units(a: &str, b: &str) -> Ordering {
    if a.is_ascii() && b.is_ascii() {
        return a.cmp(b);
    }
    a.encode_utf16().cmp(b.encode_utf16())
}

/// WHATWG URL Standard's special schemes (used by HTML's "resolve an imports
/// match" to restrict prefix matching of URL-like specifiers to special URLs).
fn is_special_url(url: &Url) -> bool {
    matches!(
        url.scheme(),
        "ftp" | "file" | "http" | "https" | "ws" | "wss"
    )
}

/// HTML's "resolve a URL-like module specifier": a specifier starting with
/// `/`, `./`, or `../` resolves against `base_url`; any other specifier must
/// parse as an absolute URL without a base.
#[must_use]
pub fn resolve_url_like(base_url: &Url, specifier: &str) -> Option<Url> {
    if ["/", "./", "../"]
        .iter()
        .any(|prefix| specifier.starts_with(prefix))
    {
        return base_url.join(specifier).ok();
    }
    Url::parse(specifier).ok()
}

/// Whether `rule_key` matches `target` under HTML's exact-or-slash-prefix rule.
fn prefix_matches(rule_key: &str, target: &str) -> bool {
    rule_key == target || (rule_key.ends_with('/') && target.starts_with(rule_key))
}

/// HTML's "parse an import map string" given `input` and `base_url`.
#[must_use]
pub fn parse_import_map_string(input: &str, base_url: &Url) -> ImportMapParseResult {
    let parsed = match serde_json::from_str::<OrderedJsonValue>(input) {
        Ok(value) => value,
        Err(error) => {
            return ImportMapParseResult {
                import_map: None,
                error: Some(ImportMapError::Syntax(format!(
                    "Failed to parse import map: {error}"
                ))),
                warnings: Vec::new(),
            };
        }
    };

    let OrderedJsonValue::Object(top_entries) = parsed else {
        return ImportMapParseResult {
            import_map: None,
            error: Some(ImportMapError::Type(
                "Failed to parse import map: top-level value needs to be a JSON object.".to_owned(),
            )),
            warnings: Vec::new(),
        };
    };

    let mut imports_raw: Option<OrderedJsonValue> = None;
    let mut scopes_raw: Option<OrderedJsonValue> = None;
    let mut integrity_raw: Option<OrderedJsonValue> = None;
    let mut unknown_keys: Vec<String> = Vec::new();

    for (key, value) in top_entries {
        match key.as_str() {
            "imports" => imports_raw = Some(value),
            "scopes" => scopes_raw = Some(value),
            "integrity" => integrity_raw = Some(value),
            _ => unknown_keys.push(key),
        }
    }

    let mut warnings = Vec::new();

    let imports = match imports_raw {
        None => Vec::new(),
        Some(OrderedJsonValue::Object(entries)) => {
            sort_and_normalize_specifier_map(entries, base_url, &mut warnings)
        }
        Some(_) => {
            return ImportMapParseResult {
                import_map: None,
                error: Some(ImportMapError::Type(
                    "Failed to parse import map: the value for the \"imports\" top-level key needs to be a JSON object."
                        .to_owned(),
                )),
                warnings,
            };
        }
    };

    let scopes = match scopes_raw {
        None => Vec::new(),
        Some(OrderedJsonValue::Object(entries)) => {
            match sort_and_normalize_scopes(entries, base_url, &mut warnings) {
                Ok(scopes) => scopes,
                Err(error) => {
                    return ImportMapParseResult {
                        import_map: None,
                        error: Some(error),
                        warnings,
                    };
                }
            }
        }
        Some(_) => {
            return ImportMapParseResult {
                import_map: None,
                error: Some(ImportMapError::Type(
                    "Failed to parse import map: the value for the \"scopes\" top-level key needs to be a JSON object."
                        .to_owned(),
                )),
                warnings,
            };
        }
    };

    let integrity = match integrity_raw {
        None => HashMap::new(),
        Some(OrderedJsonValue::Object(entries)) => {
            normalize_integrity_map(entries, base_url, &mut warnings)
        }
        Some(_) => {
            return ImportMapParseResult {
                import_map: None,
                error: Some(ImportMapError::Type(
                    "Failed to parse import map: the value for the \"integrity\" top-level key needs to be a JSON object."
                        .to_owned(),
                )),
                warnings,
            };
        }
    };

    for key in unknown_keys {
        warnings.push(format!(
            "An invalid top-level key \"{key}\" was present in the import map."
        ));
    }

    ImportMapParseResult {
        import_map: Some(ParsedImportMap {
            imports,
            scopes,
            integrity,
        }),
        error: None,
        warnings,
    }
}

/// HTML's "normalize a specifier key" given `specifier_key` and `base_url`.
fn normalize_specifier_key(specifier_key: &str, base_url: &Url) -> String {
    resolve_url_like(base_url, specifier_key).map_or_else(|| specifier_key.to_owned(), String::from)
}

/// HTML's "sort and normalize a module specifier map".
fn sort_and_normalize_specifier_map(
    entries: Vec<(String, OrderedJsonValue)>,
    base_url: &Url,
    warnings: &mut Vec<String>,
) -> SpecifierMap {
    let mut normalized: HashMap<Box<str>, Option<Url>> = HashMap::with_capacity(entries.len());

    for (specifier_key, value) in entries {
        if specifier_key.is_empty() {
            warnings.push("Specifier key cannot be an empty string.".to_owned());
            continue;
        }
        let normalized_key = normalize_specifier_key(&specifier_key, base_url).into_boxed_str();
        let OrderedJsonValue::String(raw_address) = value else {
            warnings.push(format!(
                "Invalid address for the specifier key \"{specifier_key}\": addresses need to be strings."
            ));
            normalized.insert(normalized_key, None);
            continue;
        };
        let Some(address_url) = resolve_url_like(base_url, &raw_address) else {
            warnings.push(format!(
                "Invalid address \"{raw_address}\" for the specifier key \"{specifier_key}\"."
            ));
            normalized.insert(normalized_key, None);
            continue;
        };
        if normalized_key.ends_with('/') && !address_url.as_str().ends_with('/') {
            warnings.push(format!(
                "Invalid address \"{raw_address}\" for package specifier key \"{specifier_key}\": package addresses need to end with \"/\"."
            ));
            normalized.insert(normalized_key, None);
            continue;
        }
        normalized.insert(normalized_key, Some(address_url));
    }

    let mut sorted: SpecifierMap = normalized.into_iter().collect();
    sort_specifier_map_descending(&mut sorted);
    sorted
}

/// HTML's "sort and normalize scopes".
fn sort_and_normalize_scopes(
    entries: Vec<(String, OrderedJsonValue)>,
    base_url: &Url,
    warnings: &mut Vec<String>,
) -> Result<ScopeMap, ImportMapError> {
    let mut normalized: HashMap<Box<str>, SpecifierMap> = HashMap::with_capacity(entries.len());

    for (scope_prefix, potential_map) in entries {
        // Check value type before parsing the scope URL, per HTML §8.1.6.5.
        let OrderedJsonValue::Object(map_entries) = potential_map else {
            return Err(ImportMapError::Type(format!(
                "Failed to parse import map: the value of the scope with prefix \"{scope_prefix}\" needs to be a JSON object."
            )));
        };
        let Ok(scope_url) = base_url.join(&scope_prefix) else {
            warnings.push(format!(
                "Scope prefix \"{scope_prefix}\" was not parseable."
            ));
            continue;
        };
        let normalized_prefix = String::from(scope_url).into_boxed_str();
        let specifier_map = sort_and_normalize_specifier_map(map_entries, base_url, warnings);
        normalized.insert(normalized_prefix, specifier_map);
    }

    let mut sorted: ScopeMap = normalized.into_iter().collect();
    sort_scope_map_descending(&mut sorted);
    Ok(sorted)
}

/// HTML's "normalize a module integrity map".
fn normalize_integrity_map(
    entries: Vec<(String, OrderedJsonValue)>,
    base_url: &Url,
    warnings: &mut Vec<String>,
) -> HashMap<Box<str>, Box<str>> {
    let mut normalized: HashMap<Box<str>, Box<str>> = HashMap::with_capacity(entries.len());

    for (key, value) in entries {
        let Some(resolved_url) = resolve_url_like(base_url, &key) else {
            warnings.push(format!(
                "Failed to resolve integrity key \"{key}\" as a URL."
            ));
            continue;
        };
        let OrderedJsonValue::String(integrity) = value else {
            warnings.push(format!(
                "Invalid integrity value for \"{key}\": integrity values need to be strings."
            ));
            continue;
        };
        normalized.insert(
            String::from(resolved_url).into_boxed_str(),
            integrity.into_boxed_str(),
        );
    }

    normalized
}

fn sort_specifier_map_descending(map: &mut SpecifierMap) {
    map.sort_by(|(a, _), (b, _)| cmp_utf16_code_units(b, a));
}

fn sort_scope_map_descending(map: &mut ScopeMap) {
    map.sort_by(|(a, _), (b, _)| cmp_utf16_code_units(b, a));
}

/// HTML's "merge existing and new import maps" (whatwg/html#10528): merges
/// `new_map` into `existing` in place, returning console warnings for rules
/// ignored because they conflict with `existing.resolved_module_set` or
/// already-registered keys. Earlier registrations always win.
pub fn merge_existing_and_new_import_maps(
    existing: &mut ImportMap,
    new_map: ParsedImportMap,
) -> Vec<String> {
    let mut warnings = Vec::new();

    // 1. Merge `scopes`.
    let mut added_scope = false;
    for (scope_prefix, mut scope_imports) in new_map.scopes {
        // Filter out rules in `scope_imports` that would affect an already-
        // resolved specifier whose base URL falls under `scope_prefix`.
        scope_imports.retain(|(specifier, _)| {
            let conflicts = existing.resolved_module_set.iter().any(|record| {
                record
                    .serialized_base_url
                    .as_deref()
                    .is_some_and(|base| prefix_matches(&scope_prefix, base))
                    && prefix_matches(specifier, &record.specifier)
            });
            if conflicts {
                warnings.push(format!(
                    "An import map rule for \"{specifier}\" in scope \"{scope_prefix}\" was ignored because a matching module specifier was already resolved."
                ));
            }
            !conflicts
        });

        if let Some((_, old_scope_imports)) = existing
            .scopes
            .iter_mut()
            .find(|(prefix, _)| *prefix == scope_prefix)
        {
            let mut added_entry = false;
            for (specifier, url) in scope_imports {
                if old_scope_imports.iter().any(|(key, _)| *key == specifier) {
                    warnings.push(format!(
                        "An import map rule for \"{specifier}\" in scope \"{scope_prefix}\" was ignored because a rule with the same key already exists."
                    ));
                } else {
                    old_scope_imports.push((specifier, url));
                    added_entry = true;
                }
            }
            if added_entry {
                sort_specifier_map_descending(old_scope_imports);
            }
        } else {
            existing.scopes.push((scope_prefix, scope_imports));
            added_scope = true;
        }
    }
    if added_scope {
        sort_scope_map_descending(&mut existing.scopes);
    }

    // 2. Merge `integrity`.
    for (url, integrity) in new_map.integrity {
        match existing.integrity.entry(url) {
            Entry::Occupied(occupied) => {
                warnings.push(format!(
                    "An import map integrity entry for \"{}\" was ignored because an entry for this URL already exists.",
                    occupied.key()
                ));
            }
            Entry::Vacant(vacant) => {
                vacant.insert(integrity);
            }
        }
    }

    // 3. Merge top-level `imports`.
    let mut added_import = false;
    for (specifier, url) in new_map.imports {
        let conflicts = existing
            .resolved_module_set
            .iter()
            .any(|record| prefix_matches(&specifier, &record.specifier));
        if conflicts {
            warnings.push(format!(
                "An import map rule for \"{specifier}\" was ignored because a matching module specifier was already resolved."
            ));
            continue;
        }
        if existing.imports.iter().any(|(key, _)| *key == specifier) {
            warnings.push(format!(
                "An import map rule for \"{specifier}\" was ignored because a rule with the same key already exists."
            ));
            continue;
        }
        existing.imports.push((specifier, url));
        added_import = true;
    }
    if added_import {
        sort_specifier_map_descending(&mut existing.imports);
    }

    warnings
}

/// HTML's "resolve an imports match" on a single descending-sorted specifier
/// map.
///
/// Returns:
/// - `None` if no entry in `specifier_map` matches (caller should fall back to
///   outer scopes, top-level `imports`, or `as_url`).
/// - `Some(Ok(url))` if matched and resolved.
/// - `Some(Err(message))` if matched a `null` entry or a prefix entry whose
///   joined URL failed or backtracked above its prefix (fatal `TypeError`, no
///   fallback).
fn resolve_imports_match(
    normalized_specifier: &str,
    as_url: Option<&Url>,
    specifier_map: &SpecifierMap,
) -> Option<Result<Url, String>> {
    let allow_prefix = as_url.is_none_or(is_special_url);

    for (specifier_key, resolution_result) in specifier_map {
        if specifier_key.as_ref() == normalized_specifier {
            return Some(match resolution_result {
                Some(url) => Ok(url.clone()),
                None => Err(format!(
                    "Failed to resolve module specifier \"{normalized_specifier}\". The specifier was mapped to null."
                )),
            });
        }
        if specifier_key.ends_with('/')
            && normalized_specifier.starts_with(specifier_key.as_ref())
            && allow_prefix
        {
            let Some(resolution_url) = resolution_result else {
                return Some(Err(format!(
                    "Failed to resolve module specifier \"{normalized_specifier}\". The prefix \"{specifier_key}\" was mapped to null."
                )));
            };
            let after_prefix = &normalized_specifier[specifier_key.len()..];
            let Ok(url) = resolution_url.join(after_prefix) else {
                return Some(Err(format!(
                    "Failed to resolve module specifier \"{normalized_specifier}\"."
                )));
            };
            if !url.as_str().starts_with(resolution_url.as_str()) {
                return Some(Err(format!(
                    "Failed to resolve module specifier \"{normalized_specifier}\". Resolved URL backtracked above its prefix."
                )));
            }
            return Some(Ok(url));
        }
    }

    None
}

/// Resolves `specifier` against `base_url` using `import_map` (if any),
/// following HTML's "resolve a module specifier". When `record_resolved` is
/// `true` and resolution succeeds, records the resolution in
/// `import_map.resolved_module_set`.
pub fn resolve_specifier_with_map(
    import_map: Option<&mut ImportMap>,
    base_url: &Url,
    specifier: &str,
    record_resolved: bool,
) -> Result<Url, String> {
    let as_url = resolve_url_like(base_url, specifier);
    let normalized_specifier = as_url.as_ref().map_or(specifier, Url::as_str);
    let base_str = base_url.as_str();

    let mut resolved = None;
    if let Some(map) = import_map.as_deref() {
        for (scope_prefix, scope_imports) in &map.scopes {
            if prefix_matches(scope_prefix, base_str)
                && let Some(outcome) =
                    resolve_imports_match(normalized_specifier, as_url.as_ref(), scope_imports)
            {
                resolved = Some(outcome);
                break;
            }
        }
        if resolved.is_none() {
            resolved = resolve_imports_match(normalized_specifier, as_url.as_ref(), &map.imports);
        }
    }

    let url = match resolved {
        Some(Ok(url)) => url,
        Some(Err(message)) => return Err(message),
        None => match as_url.as_ref() {
            Some(url) => url.clone(),
            None => {
                return Err(format!(
                    "Failed to resolve module specifier \"{specifier}\". Relative references must start with either \"/\", \"./\", or \"../\"."
                ));
            }
        },
    };

    if record_resolved && let Some(map) = import_map {
        map.resolved_module_set.insert(ResolvedSpecifier {
            serialized_base_url: Some(base_str.into()),
            specifier: normalized_specifier.into(),
        });
    }

    Ok(url)
}

/// HTML's "resolve a module specifier" in `window`'s realm, updating
/// `window`'s `resolved_module_set` on success (allocating `window`'s
/// `ImportMap` lazily only if resolution succeeds or an import map already
/// exists).
pub fn resolve_specifier_for_window<'gc>(
    cx: &Cx<'_, 'gc>,
    window: Gc<'gc, Window>,
    base_url: &Url,
    specifier: &str,
) -> Result<Url, String> {
    let has_map = cx.with_window_import_map(window, |map| map.is_some());
    if !has_map {
        // Fast path when no import map has been registered or resolved yet:
        // fail without allocating `ImportMap`, and allocate only on success so
        // `resolved_module_set` records the resolved specifier for any later
        // import maps.
        let url = resolve_specifier_with_map(None, base_url, specifier, false)?;
        cx.with_window_import_map_mut(window, |map| {
            map.resolved_module_set.insert(ResolvedSpecifier {
                serialized_base_url: Some(base_url.as_str().into()),
                specifier: url.as_str().into(),
            });
        });
        return Ok(url);
    }

    cx.with_window_import_map_mut(window, |map| {
        resolve_specifier_with_map(Some(map), base_url, specifier, true)
    })
}

/// Parses an ECMAScript canonical array index (`"0"`..=`"4294967294"` with no
/// leading zeros) per ECMA-262 §6.1.7.
fn ecmascript_array_index(key: &str) -> Option<u32> {
    if key == "0" {
        return Some(0);
    }
    let bytes = key.as_bytes();
    if bytes.is_empty() || bytes[0] == b'0' || !bytes.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let value: u32 = key.parse().ok()?;
    (value < u32::MAX).then_some(value)
}

/// Minimal JSON value parsed by `serde_json` that keeps object entries in
/// ECMAScript `OwnPropertyKeys` order (array indices ascending, then remaining
/// keys in first-insertion order, with duplicate keys overwriting in place).
#[derive(Debug)]
enum OrderedJsonValue {
    Other,
    String(String),
    Object(Vec<(String, OrderedJsonValue)>),
}

impl<'de> Deserialize<'de> for OrderedJsonValue {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ValueVisitor;

        impl<'de> Visitor<'de> for ValueVisitor {
            type Value = OrderedJsonValue;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("any valid JSON value")
            }

            fn visit_bool<E>(self, _: bool) -> Result<Self::Value, E> {
                Ok(OrderedJsonValue::Other)
            }

            fn visit_i64<E>(self, _: i64) -> Result<Self::Value, E> {
                Ok(OrderedJsonValue::Other)
            }

            fn visit_u64<E>(self, _: u64) -> Result<Self::Value, E> {
                Ok(OrderedJsonValue::Other)
            }

            fn visit_f64<E>(self, _: f64) -> Result<Self::Value, E> {
                Ok(OrderedJsonValue::Other)
            }

            fn visit_str<E>(self, value: &str) -> Result<Self::Value, E> {
                Ok(OrderedJsonValue::String(value.to_owned()))
            }

            fn visit_string<E>(self, value: String) -> Result<Self::Value, E> {
                Ok(OrderedJsonValue::String(value))
            }

            fn visit_unit<E>(self) -> Result<Self::Value, E> {
                Ok(OrderedJsonValue::Other)
            }

            fn visit_none<E>(self) -> Result<Self::Value, E> {
                Ok(OrderedJsonValue::Other)
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(OrderedJsonValue::Other)
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut entries: Vec<(String, OrderedJsonValue)> = Vec::new();
                let mut indices: HashMap<String, usize> = HashMap::new();
                while let Some((key, value)) = map.next_entry::<String, OrderedJsonValue>()? {
                    if let Some(&slot) = indices.get(&key) {
                        entries[slot].1 = value;
                    } else {
                        let slot = entries.len();
                        indices.insert(key.clone(), slot);
                        entries.push((key, value));
                    }
                }
                // Reorder into ECMAScript `OwnPropertyKeys` order: canonical
                // array indices ascending, then remaining string keys in
                // first-insertion order.
                if entries
                    .iter()
                    .any(|(key, _)| ecmascript_array_index(key).is_some())
                {
                    let mut array_indexed: Vec<(u32, String, OrderedJsonValue)> = Vec::new();
                    let mut regular: Vec<(String, OrderedJsonValue)> =
                        Vec::with_capacity(entries.len());
                    for (key, value) in entries {
                        if let Some(index) = ecmascript_array_index(&key) {
                            array_indexed.push((index, key, value));
                        } else {
                            regular.push((key, value));
                        }
                    }
                    array_indexed.sort_by_key(|(index, _, _)| *index);
                    let mut ordered =
                        Vec::with_capacity(array_indexed.len().saturating_add(regular.len()));
                    ordered.extend(
                        array_indexed
                            .into_iter()
                            .map(|(_, key, value)| (key, value)),
                    );
                    ordered.extend(regular);
                    return Ok(OrderedJsonValue::Object(ordered));
                }
                Ok(OrderedJsonValue::Object(entries))
            }
        }

        deserializer.deserialize_any(ValueVisitor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    fn parse_ok(json: &str, base_url: &str) -> (ParsedImportMap, Vec<String>) {
        let result = parse_import_map_string(json, &base(base_url));
        assert!(
            result.error.is_none(),
            "unexpected error: {:?}",
            result.error
        );
        (result.import_map.unwrap(), result.warnings)
    }

    #[test]
    fn parse_errors_distinguish_syntax_and_type_errors() {
        let b = base("https://example.test/app/index.html");

        assert!(matches!(
            parse_import_map_string("{invalid", &b).error,
            Some(ImportMapError::Syntax(_))
        ));
        assert!(matches!(
            parse_import_map_string("   ", &b).error,
            Some(ImportMapError::Syntax(_))
        ));
        assert!(matches!(
            parse_import_map_string("{\"imports\": [1, 2,]}", &b).error,
            Some(ImportMapError::Syntax(_))
        ));

        for non_object in ["null", "true", "42", "\"str\"", "[]"] {
            assert!(
                matches!(
                    parse_import_map_string(non_object, &b).error,
                    Some(ImportMapError::Type(_))
                ),
                "{non_object}"
            );
        }

        for bad_section in [
            "{\"imports\": null}",
            "{\"imports\": []}",
            "{\"imports\": \"x\"}",
            "{\"scopes\": null}",
            "{\"scopes\": []}",
            "{\"scopes\": 123}",
            "{\"scopes\": {\"/a/\": null}}",
            "{\"scopes\": {\"/a/\": []}}",
            "{\"scopes\": {\"/a/\": \"./x.js\"}}",
            // Value type check runs even if the scope prefix URL is unparseable.
            "{\"scopes\": {\"http://[::1\": \"not-an-object\"}}",
            "{\"integrity\": null}",
            "{\"integrity\": []}",
            "{\"integrity\": \"sha256-abc\"}",
        ] {
            assert!(
                matches!(
                    parse_import_map_string(bad_section, &b).error,
                    Some(ImportMapError::Type(_))
                ),
                "{bad_section}"
            );
        }
    }

    #[test]
    fn parse_warnings_for_unknown_keys_and_invalid_entries() {
        let (map, warnings) = parse_ok(
            r#"{
                "imports": {
                    "": "./empty.js",
                    "non-string": 123,
                    "explicit-null": null,
                    "bad-addr": "not-a-url",
                    "bad-prefix/": "./no-slash.js",
                    "https://example.test": "https://example.test/index.js",
                    "good": "./good.js",
                    "pkg/": "./pkg/"
                },
                "scopes": {
                    "http://[::1": { "a": "./a.js" },
                    "sub/": { "good": "./sub-good.js" }
                },
                "integrity": {
                    "bare": "sha256-abc",
                    "./good.js": 42,
                    "./ok.js": "sha384-xyz"
                },
                "unknown": { "x": 1 }
            }"#,
            "https://example.test/app/index.html",
        );

        // Unknown top-level key, empty key, non-string, explicit null, bad
        // address, bad prefix trailing slash, origin-only normalized key
        // ending with `/` paired with non-slash address, bad scope prefix,
        // bare integrity key, non-string integrity value.
        assert_eq!(warnings.len(), 10, "warnings: {warnings:#?}");

        // Valid entries survive; invalid value entries become explicit `None`
        // (blocking resolution).
        let lookup = |k: &str| {
            map.imports
                .iter()
                .find(|(key, _)| key.as_ref() == k)
                .map(|(_, url)| url.as_ref().map(Url::as_str))
        };
        assert_eq!(lookup(""), None);
        assert_eq!(lookup("non-string"), Some(None));
        assert_eq!(lookup("explicit-null"), Some(None));
        assert_eq!(lookup("bad-addr"), Some(None));
        assert_eq!(lookup("bad-prefix/"), Some(None));
        assert_eq!(lookup("https://example.test/"), Some(None));
        assert_eq!(
            lookup("good"),
            Some(Some("https://example.test/app/good.js"))
        );
        assert_eq!(lookup("pkg/"), Some(Some("https://example.test/app/pkg/")));

        // Scope prefix uses standard URL parsing (`"sub/"` resolves relative to base).
        assert_eq!(map.scopes.len(), 1);
        assert_eq!(map.scopes[0].0.as_ref(), "https://example.test/app/sub/");

        // Integrity map uses URL-like resolution (bare keys dropped).
        assert_eq!(map.integrity.len(), 1);
        assert_eq!(
            map.integrity
                .get("https://example.test/app/ok.js")
                .map(Box::as_ref),
            Some("sha384-xyz")
        );
    }

    #[test]
    fn json_key_order_handles_duplicate_and_normalized_collisions() {
        // Normalized collision: `"./a.js"` and `"/a.js"` both normalize to
        // `https://example.test/a.js`; later key wins.
        let (map, _) = parse_ok(
            r#"{
                "imports": {
                    "./a.js": "./first.js",
                    "/a.js": "./second.js"
                }
            }"#,
            "https://example.test/",
        );
        assert_eq!(map.imports.len(), 1);
        assert_eq!(
            map.imports[0].1.as_ref().map(Url::as_str),
            Some("https://example.test/second.js")
        );

        // Reverse order: `"./a.js"` appears second, so it wins over `"/a.js"`.
        let (map2, _) = parse_ok(
            r#"{
                "imports": {
                    "/a.js": "./first.js",
                    "./a.js": "./second.js"
                }
            }"#,
            "https://example.test/",
        );
        assert_eq!(
            map2.imports[0].1.as_ref().map(Url::as_str),
            Some("https://example.test/second.js")
        );

        // Duplicate identical key: later value wins in place (preserving
        // first-insertion position per JSON.parse / OwnPropertyKeys).
        let (map3, _) = parse_ok(
            r#"{
                "imports": {
                    "/a.js": "./first.js",
                    "./a.js": "./middle.js",
                    "/a.js": "./updated-first.js"
                }
            }"#,
            "https://example.test/",
        );
        // Because `"/a.js"` was first inserted BEFORE `"./a.js"`, in JS
        // `Object.keys` is `["/a.js", "./a.js"]`, so `"./a.js"` is visited
        // second and wins!
        assert_eq!(
            map3.imports[0].1.as_ref().map(Url::as_str),
            Some("https://example.test/middle.js")
        );

        // ECMAScript OwnPropertyKeys: canonical array indices come before
        // regular string keys (in ascending numeric order).
        let (map4, _) = parse_ok(
            r#"{
                "imports": {
                    "https://example.test/1": "./from-url.js",
                    "1": "./from-index.js"
                }
            }"#,
            "https://example.test/",
        );
        // Bare `"1"` doesn't collide with URL, check `scopes` where relative
        // `"1"` resolves to `https://example.test/1` and collides!
        let _ = map4;
        let (scope_map, _) = parse_ok(
            r#"{
                "scopes": {
                    "https://example.test/1": { "a": "./url-key.js" },
                    "1": { "a": "./index-key.js" }
                }
            }"#,
            "https://example.test/",
        );
        // `"1"` is an array index so OwnPropertyKeys visits `"1"` BEFORE
        // `"https://example.test/1"`; therefore `"https://example.test/1"`
        // overwrites `"1"`!
        assert_eq!(scope_map.scopes.len(), 1);
        assert_eq!(
            scope_map.scopes[0].1[0].1.as_ref().map(Url::as_str),
            Some("https://example.test/url-key.js")
        );
    }

    #[test]
    fn utf16_code_unit_descending_order_differs_from_utf8_for_supplementary_plane() {
        // U+E000 (BMP private use: UTF-16 [0xE000]) vs U+1F600 (emoji: UTF-16
        // [0xD83D, 0xDE00]). In UTF-8/Unicode scalar order U+E000 < U+1F600,
        // but in UTF-16 code unit order 0xD83D < 0xE000 so U+1F600 < U+E000.
        assert_eq!(
            cmp_utf16_code_units("\u{1F600}", "\u{E000}"),
            Ordering::Less
        );
        assert_eq!(
            cmp_utf16_code_units("\u{E000}", "\u{1F600}"),
            Ordering::Greater
        );

        let (map, _) = parse_ok(
            "{\"imports\": {\"\\uD83D\\uDE00\": \"./emoji.js\", \"\\uE000\": \"./pua.js\"}}",
            "https://example.test/",
        );
        let keys: Vec<&str> = map.imports.iter().map(|(k, _)| k.as_ref()).collect();
        // Descending UTF-16 order puts U+E000 before U+1F600.
        assert_eq!(keys, vec!["\u{E000}", "\u{1F600}"]);
    }

    #[test]
    fn resolve_bare_prefix_scopes_null_and_backtracking() {
        let (parsed, _) = parse_ok(
            r#"{
                "imports": {
                    "lodash": "/vendor/lodash.js",
                    "pkg/": "/vendor/pkg/",
                    "pkg/deep/": "/vendor/deep/",
                    "blocked": null,
                    "blocked-dir/": null,
                    "blocked-in-v2": "/fallback-should-not-win.js",
                    "https://cdn.test/a.js": "/local/a.js",
                    "data:text/javascript,x": "/local/data-exact.js",
                    "foo:/": "/local/non-special/"
                },
                "scopes": {
                    "/app": {
                        "lodash": "/exact-no-slash.js"
                    },
                    "/app/": {
                        "lodash": "/app/lodash.js"
                    },
                    "/app/v2/": {
                        "lodash": "/app/v2/lodash.js",
                        "blocked-in-v2": null
                    }
                }
            }"#,
            "https://example.test/",
        );
        let mut map = ImportMap::default();
        assert!(merge_existing_and_new_import_maps(&mut map, parsed).is_empty());

        let root = base("https://example.test/index.html");
        let app = base("https://example.test/app/main.js");
        let app_v2 = base("https://example.test/app/v2/main.js");

        // Top-level exact match and longest prefix match.
        assert_eq!(
            resolve_specifier_with_map(Some(&mut map), &root, "lodash", true)
                .unwrap()
                .as_str(),
            "https://example.test/vendor/lodash.js"
        );
        assert_eq!(
            resolve_specifier_with_map(Some(&mut map), &root, "pkg/util.js", true)
                .unwrap()
                .as_str(),
            "https://example.test/vendor/pkg/util.js"
        );
        assert_eq!(
            resolve_specifier_with_map(Some(&mut map), &root, "pkg/deep/x.js", true)
                .unwrap()
                .as_str(),
            "https://example.test/vendor/deep/x.js"
        );
        // Backtracking above prefix fails even when URL join succeeds.
        assert!(
            resolve_specifier_with_map(Some(&mut map), &root, "pkg/../secret.js", true).is_err()
        );
        assert!(
            resolve_specifier_with_map(Some(&mut map), &root, "pkg//evil.test/x.js", true).is_err()
        );
        // Internal `..` staying inside prefix succeeds.
        assert_eq!(
            resolve_specifier_with_map(Some(&mut map), &root, "pkg/a/../b.js", true)
                .unwrap()
                .as_str(),
            "https://example.test/vendor/pkg/b.js"
        );

        // Most specific scope wins; unmatched specifier in inner scope falls
        // back to outer scope / top-level imports.
        assert_eq!(
            resolve_specifier_with_map(Some(&mut map), &app, "lodash", true)
                .unwrap()
                .as_str(),
            "https://example.test/app/lodash.js"
        );
        assert_eq!(
            resolve_specifier_with_map(Some(&mut map), &app_v2, "lodash", true)
                .unwrap()
                .as_str(),
            "https://example.test/app/v2/lodash.js"
        );
        assert_eq!(
            resolve_specifier_with_map(Some(&mut map), &app_v2, "pkg/x.js", true)
                .unwrap()
                .as_str(),
            "https://example.test/vendor/pkg/x.js"
        );

        // Null entries block explicitly (no fallback).
        assert!(resolve_specifier_with_map(Some(&mut map), &root, "blocked", true).is_err());
        assert!(
            resolve_specifier_with_map(Some(&mut map), &root, "blocked-dir/a.js", true).is_err()
        );
        assert!(
            resolve_specifier_with_map(Some(&mut map), &app_v2, "blocked-in-v2", true).is_err()
        );

        // URL-like remapping works; non-special URLs allow exact match but NOT
        // prefix match.
        assert_eq!(
            resolve_specifier_with_map(Some(&mut map), &root, "https://cdn.test/a.js", true)
                .unwrap()
                .as_str(),
            "https://example.test/local/a.js"
        );
        assert_eq!(
            resolve_specifier_with_map(Some(&mut map), &root, "data:text/javascript,x", true)
                .unwrap()
                .as_str(),
            "https://example.test/local/data-exact.js"
        );
        // Non-special URL `"foo:/bar"` must NOT prefix-match `"foo:/"`; it
        // falls back to `as_url` (`foo:/bar`).
        assert_eq!(
            resolve_specifier_with_map(Some(&mut map), &root, "foo:/bar", true)
                .unwrap()
                .as_str(),
            "foo:/bar"
        );

        // Unmapped bare specifier fails; unmapped relative URLs (`./`, `../`)
        // resolve normally, and a scope without trailing `/` only matches
        // exact base URL (not `/app2/`).
        assert!(resolve_specifier_with_map(Some(&mut map), &root, "unknown", true).is_err());
        assert_eq!(
            resolve_specifier_with_map(Some(&mut map), &root, "./plain.js", true)
                .unwrap()
                .as_str(),
            "https://example.test/plain.js"
        );
        assert_eq!(
            resolve_specifier_with_map(Some(&mut map), &app, "../up.js", true)
                .unwrap()
                .as_str(),
            "https://example.test/up.js"
        );
        assert_eq!(
            resolve_specifier_with_map(
                Some(&mut map),
                &base("https://example.test/app2/main.js"),
                "lodash",
                true
            )
            .unwrap()
            .as_str(),
            "https://example.test/vendor/lodash.js"
        );
        assert_eq!(
            resolve_specifier_with_map(
                Some(&mut map),
                &base("https://example.test/app"),
                "lodash",
                true
            )
            .unwrap()
            .as_str(),
            "https://example.test/exact-no-slash.js"
        );
    }

    #[test]
    fn multiple_import_maps_merge_preserves_earlier_and_resolved_modules() {
        let mut map = ImportMap::default();
        let page = base("https://example.test/app/index.html");

        // Resolve `./preexisting.js` BEFORE any import map exists.
        assert_eq!(
            resolve_specifier_with_map(Some(&mut map), &page, "./preexisting.js", true)
                .unwrap()
                .as_str(),
            "https://example.test/app/preexisting.js"
        );

        // First import map registers `"a"`, scope `"/app/"`, integrity, and
        // tries to hijack already-resolved `./preexisting.js` (must be ignored).
        let (first, _) = parse_ok(
            r#"{
                "imports": {
                    "a": "/v1/a.js",
                    "./preexisting.js": "/hijacked.js",
                    "/app/": "/hijacked-dir/"
                },
                "scopes": {
                    "/app/": {
                        "scoped": "/v1/scoped.js",
                        "./preexisting.js": "/hijacked-scoped.js"
                    }
                },
                "integrity": {
                    "/v1/a.js": "sha256-first"
                }
            }"#,
            "https://example.test/app/index.html",
        );
        let w1 = merge_existing_and_new_import_maps(&mut map, first);
        // `./preexisting.js` (top-level), `/app/` prefix (top-level), and
        // `./preexisting.js` (in `/app/` scope) all conflict with the already-
        // resolved `https://example.test/app/preexisting.js`.
        assert_eq!(w1.len(), 3, "w1: {w1:#?}");

        // `./preexisting.js` still resolves to itself.
        assert_eq!(
            resolve_specifier_with_map(Some(&mut map), &page, "./preexisting.js", true)
                .unwrap()
                .as_str(),
            "https://example.test/app/preexisting.js"
        );

        // Second import map tries to override `"a"`, `"scoped"`, and integrity,
        // while adding new `"b"`, new scope entry `"scoped2"`, and new integrity.
        let (second, _) = parse_ok(
            r#"{
                "imports": {
                    "a": "/v2/a.js",
                    "b": "/v2/b.js"
                },
                "scopes": {
                    "/app/": {
                        "scoped": "/v2/scoped.js",
                        "scoped2": "/v2/scoped2.js"
                    },
                    "/other/": {
                        "a": "/other/a.js"
                    }
                },
                "integrity": {
                    "/v1/a.js": "sha256-second",
                    "/v2/b.js": "sha384-b"
                }
            }"#,
            "https://example.test/app/index.html",
        );
        let w2 = merge_existing_and_new_import_maps(&mut map, second);
        assert_eq!(w2.len(), 3, "w2: {w2:#?}");

        // Earlier keys win; new keys take effect.
        assert_eq!(
            resolve_specifier_with_map(Some(&mut map), &page, "a", true)
                .unwrap()
                .as_str(),
            "https://example.test/v1/a.js"
        );
        assert_eq!(
            resolve_specifier_with_map(Some(&mut map), &page, "b", true)
                .unwrap()
                .as_str(),
            "https://example.test/v2/b.js"
        );
        assert_eq!(
            resolve_specifier_with_map(Some(&mut map), &page, "scoped", true)
                .unwrap()
                .as_str(),
            "https://example.test/v1/scoped.js"
        );
        assert_eq!(
            resolve_specifier_with_map(Some(&mut map), &page, "scoped2", true)
                .unwrap()
                .as_str(),
            "https://example.test/v2/scoped2.js"
        );
        assert_eq!(
            resolve_specifier_with_map(
                Some(&mut map),
                &base("https://example.test/other/x.js"),
                "a",
                true
            )
            .unwrap()
            .as_str(),
            "https://example.test/other/a.js"
        );
        assert_eq!(
            map.resolve_integrity("https://example.test/v1/a.js"),
            Some("sha256-first")
        );
        assert_eq!(
            map.resolve_integrity("https://example.test/v2/b.js"),
            Some("sha384-b")
        );
    }

    #[test]
    fn window_import_map_is_lazy_and_survives_window_reuse() {
        let mut dom = dom::Dom::new();
        let (doc1, doc2, win) = dom.mutate(|cx| {
            let doc1 = cx.create_document(true);
            let win = cx.create_window(doc1);
            let doc2 = cx.create_document(true);
            (
                cx.root(doc1),
                cx.root(doc2),
                elise::Persistent::new(cx.gc, win),
            )
        });

        let root_url = base("https://example.test/");

        // Initially unallocated; failed bare resolution does not allocate.
        dom.mutate(|cx| {
            let win = win.get(cx.gc);
            assert!(cx.with_window_import_map(win, |m| m.is_none()));
            assert!(resolve_specifier_for_window(cx, win, &root_url, "missing").is_err());
            assert!(cx.with_window_import_map(win, |m| m.is_none()));
            assert_eq!(
                cx.resolve_document_import_map_integrity(
                    doc1.get(cx.gc),
                    "https://example.test/a.js"
                ),
                None
            );
        });

        // Register import map on `win`, then reuse `win` for `doc2` (initial
        // about:blank navigation reuse): map and integrity survive.
        let (parsed, _) = parse_ok(
            r#"{"imports": {"x": "/x.js"}, "integrity": {"/x.js": "sha256-xxx"}}"#,
            "https://example.test/",
        );
        dom.mutate(|cx| {
            let win = win.get(cx.gc);
            cx.with_window_import_map_mut(win, |map| {
                merge_existing_and_new_import_maps(map, parsed);
            });
            cx.reuse_window(win, doc2.get(cx.gc));
            assert_eq!(
                resolve_specifier_for_window(cx, win, &root_url, "x")
                    .unwrap()
                    .as_str(),
                "https://example.test/x.js"
            );
            assert_eq!(
                cx.resolve_document_import_map_integrity(
                    doc2.get(cx.gc),
                    "https://example.test/x.js"
                )
                .as_deref(),
                Some("sha256-xxx")
            );
        });
    }
}
