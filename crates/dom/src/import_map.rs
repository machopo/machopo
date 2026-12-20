//! A `Window`'s import map and resolved module set (HTML §8.1.6.5; Blink's
//! `ImportMap` and `ModulatorImplBase::resolved_module_set_`).
//!
//! Stored lazily on `Window` as a `LocalExternal<RefCell<Option<Box<ImportMap>>>>`
//! so documents without import maps or module resolutions allocate nothing.
//! JSON parsing, normalization, merging, and specifier resolution live in
//! `dom_api::import_map` to keep `dom` free of JSON parser dependencies.

use std::collections::{HashMap, HashSet};

use elise::Gc;
use url::Url;

use crate::{Cx, NodeRef, Window};

/// A normalized module specifier map sorted descending by UTF-16 code units of
/// each key. `None` represents a `null` entry that explicitly blocks
/// resolution.
pub type SpecifierMap = Vec<(Box<str>, Option<Url>)>;

/// A normalized scopes map `(scope_prefix, specifier_map)` sorted descending by
/// UTF-16 code units of `scope_prefix`.
pub type ScopeMap = Vec<(Box<str>, SpecifierMap)>;

/// HTML's specifier resolution record stored in a `Window`'s resolved module
/// set so subsequent import maps cannot override specifiers that have already
/// resolved.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ResolvedSpecifier {
    pub serialized_base_url: Option<Box<str>>,
    pub specifier: Box<str>,
}

/// A `Window`'s import map state (HTML §8.1.6.5).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ImportMap {
    pub imports: SpecifierMap,
    pub scopes: ScopeMap,
    pub integrity: HashMap<Box<str>, Box<str>>,
    pub resolved_module_set: HashSet<ResolvedSpecifier>,
}

impl ImportMap {
    /// HTML's "resolve a module integrity metadata" for `url` (serialized).
    #[must_use]
    pub fn resolve_integrity(&self, url: &str) -> Option<&str> {
        self.integrity.get(url).map(Box::as_ref)
    }

    /// Whether the map contains no `imports`, `scopes`, or `integrity` rules.
    #[must_use]
    pub fn is_empty_rules(&self) -> bool {
        self.imports.is_empty() && self.scopes.is_empty() && self.integrity.is_empty()
    }
}

impl<'gc> Cx<'_, 'gc> {
    /// Reads `window`'s import map without allocating if none has been created
    /// yet.
    pub fn with_window_import_map<R>(
        &self,
        window: Gc<'gc, Window>,
        f: impl FnOnce(Option<&ImportMap>) -> R,
    ) -> R {
        let borrow = window.import_map.borrow();
        f(borrow.as_deref())
    }

    /// Mutates `window`'s import map, allocating an empty one lazily on first
    /// use.
    pub fn with_window_import_map_mut<R>(
        &self,
        window: Gc<'gc, Window>,
        f: impl FnOnce(&mut ImportMap) -> R,
    ) -> R {
        let mut borrow = window.import_map.borrow_mut();
        let map = borrow.get_or_insert_with(|| Box::new(ImportMap::default()));
        f(map)
    }

    /// Resolves Subresource Integrity metadata for `url` from `document`'s
    /// window's import map, without allocating when the window has no import
    /// map.
    pub fn resolve_document_import_map_integrity(
        &self,
        document: NodeRef<'gc>,
        url: &str,
    ) -> Option<String> {
        let window = self.window_of(document)?;
        self.with_window_import_map(window, |map| {
            map.and_then(|map| map.resolve_integrity(url))
                .map(str::to_owned)
        })
    }
}
