//! `@import` (CSS Cascade 5 § 2; Blink's `StyleRuleImport`): what it
//! imports, on which conditions, and the sheet it imported, which hangs on
//! the rule. Building a [`RuleSet`](crate::rule_set::RuleSet) puts the
//! imported rules where the `@import` is.
//!
//! The rest of the prelude follows Blink: `layer`, `supports()` and
//! `scope()` in that order, each at most once, then the media queries. A
//! `layer()` or a `scope()` that doesn't parse is taken for a media query,
//! which matches nothing; a `supports()` that doesn't, drops the rule.

use std::collections::HashMap;
use std::sync::{Arc, Weak};

use cssparser::{ParseError, Parser};
use selectors::SelectorList;

use crate::UrlContext;
use crate::media::MediaQueryList;
use crate::selector::Impl;
use crate::stylesheet::{
    CssRule, LayerName, StyleSheetContents, parse_layer_name, parse_scope_prelude,
    write_scope_boundaries,
};

/// An `@import`: never changed in place, as no rule is. One whose sheet
/// came, or whose `media` script set, is another rule with the same
/// [`prelude`](Self::prelude).
pub struct ImportRule {
    /// What never changes: its `Arc` is which `@import` it is, whatever its
    /// media and sheet have become.
    pub prelude: Arc<ImportPrelude>,
    pub media: Arc<MediaQueryList>,
    pub sheet: ImportedSheet,
}

/// What an `@import` was written with, its media left out.
pub struct ImportPrelude {
    /// As written, not resolved (`CSSImportRule.href`).
    pub href: Arc<str>,
    pub layer: Option<ImportLayer>,
    pub supports: Option<ImportSupports>,
    pub scope: Option<ImportScope>,
}

/// The cascade layer an `@import` puts its sheet in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportLayer {
    /// `layer`: one of its own.
    Anonymous,
    /// `layer(<layer-name>)`.
    Named(LayerName),
}

/// An `@import`'s `supports()`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportSupports {
    /// What is in its parentheses, as written.
    pub text: Box<str>,
    /// Whether it holds: worked out as it is parsed (it never changes).
    pub holds: bool,
}

/// An `@import`'s `scope()`: as an `@scope`'s prelude, no
/// `<scope-start>` for the parent of the outermost sheet's element.
pub struct ImportScope {
    pub start: Option<Arc<SelectorList<Impl>>>,
    pub end: Option<Arc<SelectorList<Impl>>>,
}

/// The sheet of an `@import`.
#[derive(Clone)]
pub enum ImportedSheet {
    /// None, and none to come: its `supports()` doesn't hold, and then it
    /// mustn't be fetched.
    Refused,
    /// None yet.
    Pending,
    /// None, and none to come, though nothing failed: it would import a sheet
    /// it is itself in, or is [`MAX_IMPORT_DEPTH`] deep already. Its layer
    /// is there all the same.
    Skipped,
    /// It didn't load: a sheet with no rules, which script may put some in
    /// (as Blink has it).
    Failed(Arc<StyleSheetContents>),
    Loaded(Arc<StyleSheetContents>),
}

impl ImportedSheet {
    /// One that didn't load.
    pub fn failed() -> Self {
        Self::Failed(Arc::new(StyleSheetContents::parse("", None)))
    }

    /// Its contents, if there is a sheet.
    pub fn contents(&self) -> Option<&Arc<StyleSheetContents>> {
        match self {
            Self::Failed(contents) | Self::Loaded(contents) => Some(contents),
            Self::Refused | Self::Pending | Self::Skipped => None,
        }
    }
}

/// How many `@import`s deep a sheet may be: those of one this deep aren't
/// fetched. A server can have each sheet import another for as long as it
/// likes, and what walks them recurses.
pub const MAX_IMPORT_DEPTH: usize = 128;

impl ImportRule {
    /// One just parsed: no sheet yet.
    pub(crate) fn new(prelude: Arc<ImportPrelude>, media: MediaQueryList) -> Self {
        let refused = prelude
            .supports
            .as_ref()
            .is_some_and(|supports| !supports.holds);
        Self {
            prelude,
            media: Arc::new(media),
            sheet: if refused {
                ImportedSheet::Refused
            } else {
                ImportedSheet::Pending
            },
        }
    }

    /// The sheet it imported; `None` until it came, or if none will.
    pub fn contents(&self) -> Option<&Arc<StyleSheetContents>> {
        match &self.sheet {
            ImportedSheet::Loaded(contents) | ImportedSheet::Failed(contents) => Some(contents),
            ImportedSheet::Refused | ImportedSheet::Pending | ImportedSheet::Skipped => None,
        }
    }

    /// The rules of the sheet it imported, whatever its conditions: none
    /// until it came.
    pub fn rules(&self) -> &[CssRule] {
        self.contents().map_or(&[], |contents| contents.rules())
    }

    /// It with `sheet` as its sheet.
    pub(crate) fn with_sheet(&self, sheet: ImportedSheet) -> Self {
        Self {
            prelude: self.prelude.clone(),
            media: self.media.clone(),
            sheet,
        }
    }

    /// It with `contents` as those of the sheet it has: script changed them,
    /// or a sheet that one imports came.
    pub fn with_contents(&self, contents: Arc<StyleSheetContents>) -> Self {
        self.with_sheet(match self.sheet {
            ImportedSheet::Failed(_) => ImportedSheet::Failed(contents),
            _ => ImportedSheet::Loaded(contents),
        })
    }

    /// `CSSImportRule.layerName`: `""` for an anonymous layer, `None`
    /// (`null`) for no layer.
    pub fn layer_name(&self) -> Option<String> {
        self.prelude.layer.as_ref().map(|layer| match layer {
            ImportLayer::Anonymous => String::new(),
            ImportLayer::Named(name) => name.to_css_string(),
        })
    }

    /// `cssText`, as Blink's `CSSImportRule::cssText` writes it, and its
    /// `scope()`, which that leaves out: parsed again, it is the same rule.
    pub fn css_text(&self) -> String {
        let mut out = String::from("@import url(");
        let _ = cssparser::serialize_string(&self.prelude.href, &mut out);
        out.push(')');
        match &self.prelude.layer {
            None => {}
            Some(ImportLayer::Anonymous) => out.push_str(" layer"),
            Some(ImportLayer::Named(name)) => {
                out.push_str(" layer(");
                name.write_css(&mut out);
                out.push(')');
            }
        }
        if let Some(supports) = &self.prelude.supports {
            out.push_str(" supports(");
            out.push_str(&supports.text);
            out.push(')');
        }
        if let Some(scope) = &self.prelude.scope {
            out.push_str(" scope(");
            let mut boundaries = String::new();
            write_scope_boundaries(
                scope.start.as_deref(),
                scope.end.as_deref(),
                &mut boundaries,
            );
            out.push_str(boundaries.trim_start());
            out.push(')');
        }
        if !self.media.is_empty() {
            out.push(' ');
            out.push_str(&self.media.to_css());
        }
        out.push(';');
        out
    }
}

/// An `@import`'s prelude (Blink's `CSSParserImpl::ConsumeImportRule`); an
/// error, which drops the rule, if it has no URL or its `supports()`
/// doesn't parse.
pub(crate) fn parse_import_prelude<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<(ImportPrelude, MediaQueryList), ParseError<'i, ()>> {
    let href = Arc::from(&*input.expect_url_or_string()?);

    let layer = if input
        .try_parse(|input| input.expect_ident_matching("layer"))
        .is_ok()
    {
        Some(ImportLayer::Anonymous)
    } else {
        input
            .try_parse(|input| {
                input.expect_function_matching("layer")?;
                input.parse_nested_block(parse_layer_name)
            })
            .ok()
            .map(ImportLayer::Named)
    };

    let supports = if input
        .try_parse(|input| input.expect_function_matching("supports"))
        .is_ok()
    {
        Some(input.parse_nested_block(|input| {
            input.skip_whitespace();
            let start = input.position();
            let holds = crate::css_namespace::parse_import_supports(input)?;
            Ok(ImportSupports {
                text: input.slice_from(start).trim_end().into(),
                holds,
            })
        })?)
    } else {
        None
    };

    let scope = input
        .try_parse(|input| {
            input.expect_function_matching("scope")?;
            input.parse_nested_block(|input| {
                // Its rules are scoped but not nested, so its start isn't
                // relative to anything.
                parse_scope_prelude(input, false, selectors::parser::ParseRelative::No)
                    .map_err(|()| input.new_custom_error::<(), ()>(()))
            })
        })
        .ok()
        .map(|(start, end)| ImportScope {
            start: start.map(Arc::new),
            end: end.map(Arc::new),
        });

    let media = MediaQueryList::parse_from(input);
    Ok((
        ImportPrelude {
            href,
            layer,
            supports,
            scope,
        },
        media,
    ))
}

/// The `@import`s among a sheet's `rules`, each with its index: only `@layer`
/// statements are before the last of them, so the rest isn't looked at.
pub fn imports_of(rules: &[CssRule]) -> impl Iterator<Item = (usize, &Arc<ImportRule>)> {
    rules
        .iter()
        .enumerate()
        .take_while(|(_, rule)| matches!(rule, CssRule::LayerStatement(_) | CssRule::Import(_)))
        .filter_map(|(at, rule)| Some((at, rule.as_import()?)))
}

/// Whether a `<style>`'s `text` may have an `@import`: one with none for
/// sure needn't be parsed to know that nothing is to be fetched for it.
pub fn may_have_imports(text: &str) -> bool {
    text.match_indices('@').any(|(at, _)| {
        let mut name = text[at..].bytes().skip(1);
        for letter in *b"import" {
            match name.next() {
                // An escape may stand for the letter; or the text goes on in
                // another node.
                Some(b'\\') | None => return true,
                Some(byte) if byte.eq_ignore_ascii_case(&letter) => {}
                Some(_) => return false,
            }
        }
        true
    })
}

/// Which `@import` of a sheet, or at any depth of those it imported, one is:
/// the preludes of those on the way to it, the sheet's own first, its last.
/// Its own alone doesn't tell: what a sheet imported twice, which may be of
/// the same contents ([`ImportedSheets`]), itself imports is at both places,
/// and may be fetched for one and not the other
/// ([`PendingImport::skipped`]).
#[derive(Clone)]
pub struct ImportPlace(Arc<[Arc<ImportPrelude>]>);

impl ImportPlace {
    /// The one at `way`, which isn't empty.
    pub fn new(way: &[Arc<ImportPrelude>]) -> Self {
        assert!(!way.is_empty(), "an @import's place");
        Self(way.into())
    }

    /// What the `@import` there was written with.
    pub fn prelude(&self) -> &Arc<ImportPrelude> {
        self.0.last().expect("a place isn't empty")
    }

    fn addresses(&self) -> impl Iterator<Item = *const ImportPrelude> {
        self.0.iter().map(Arc::as_ptr)
    }
}

/// Which `@import`s they are counts, not what those say.
impl PartialEq for ImportPlace {
    fn eq(&self, other: &Self) -> bool {
        self.addresses().eq(other.addresses())
    }
}

impl Eq for ImportPlace {}

impl std::hash::Hash for ImportPlace {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        for address in self.addresses() {
            address.hash(state);
        }
    }
}

impl std::fmt::Debug for ImportPlace {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list()
            .entries(self.0.iter().map(|prelude| &prelude.href))
            .finish()
    }
}

/// What a document's sheets became as the sheets they import were put in
/// them: those of the same contents, the outermost ones or those on the way
/// to an `@import`, are of the same contents after it too, however long
/// after each other the same sheet is put in them, so that what they say is
/// kept, and indexed ([`RuleSet`](crate::rule_set::RuleSet)), once.
#[derive(Default)]
pub struct ImportedSheets {
    made: HashMap<Put, MadeContents>,
    /// The count past which those that are gone are let go of.
    prune_at: usize,
    /// What the `@import`s that failed with nothing fetched have.
    unfetched: Option<ImportedSheet>,
}

/// A sheet put in contents: the address of those, the `@import`'s place in
/// them, and which sheet: of what kind, and its contents' address.
#[derive(PartialEq, Eq, Hash)]
struct Put {
    before: usize,
    place: ImportPlace,
    kind: std::mem::Discriminant<ImportedSheet>,
    sheet: usize,
}

/// What contents became as a sheet was [`Put`] in them.
struct MadeContents {
    /// Those before: kept, so that no others come to be at their address,
    /// and so that whoever has them to give (a text's) still does.
    _before: Arc<StyleSheetContents>,
    /// Weakly: while they are there, so is the sheet put in them, at its
    /// address.
    after: Weak<StyleSheetContents>,
}

impl ImportedSheets {
    /// `contents` with `sheet` as that of the `@import` at `place`
    /// ([`StyleSheetContents::with_import`]).
    pub fn put(
        &mut self,
        contents: &Arc<StyleSheetContents>,
        place: &ImportPlace,
        sheet: &ImportedSheet,
    ) -> Option<Arc<StyleSheetContents>> {
        let put = Put {
            before: Arc::as_ptr(contents).addr(),
            place: place.clone(),
            kind: std::mem::discriminant(sheet),
            sheet: sheet
                .contents()
                .map_or(0, |contents| Arc::as_ptr(contents).addr()),
        };
        if let Some(after) = self.made.get(&put).and_then(|made| made.after.upgrade()) {
            return Some(after);
        }
        let after = Arc::new(self.contents_with(contents, &place.0, sheet)?);
        if self.made.len() >= self.prune_at {
            self.made.retain(|_, made| made.after.strong_count() > 0);
            self.prune_at = self.made.len().saturating_mul(2).max(16);
        }
        let made = MadeContents {
            _before: contents.clone(),
            after: Arc::downgrade(&after),
        };
        self.made.insert(put, made);
        Some(after)
    }

    /// It recurses no deeper than `place` is long: `MAX_IMPORT_DEPTH`.
    fn contents_with(
        &mut self,
        contents: &StyleSheetContents,
        place: &[Arc<ImportPrelude>],
        sheet: &ImportedSheet,
    ) -> Option<StyleSheetContents> {
        let (first, rest) = place.split_first()?;
        let (index, import) =
            imports_of(contents.rules()).find(|(_, import)| Arc::ptr_eq(&import.prelude, first))?;
        let import = if !rest.is_empty() {
            let imported = self.put(import.contents()?, &ImportPlace::new(rest), sheet)?;
            import.with_contents(imported)
        } else if matches!(import.sheet, ImportedSheet::Refused) {
            return None;
        } else {
            import.with_sheet(sheet.clone())
        };
        Some(contents.with_import_rule(index, import))
    }

    /// The sheet of an `@import` that failed with nothing fetched, the same
    /// for all of them.
    pub fn unfetched(&mut self) -> ImportedSheet {
        self.unfetched
            .get_or_insert_with(ImportedSheet::failed)
            .clone()
    }
}

/// An `@import` whose sheet is still to come, as
/// [`StyleSheetContents::pending_imports`] finds it.
pub struct PendingImport {
    /// Which it is.
    pub place: ImportPlace,
    /// Its URL, resolved against its sheet's; `None` if it doesn't resolve.
    pub url: Option<url::Url>,
    /// What its sheet was parsed against.
    pub context: Option<UrlContext>,
    /// Its media, and those of the `@import`s its sheet came by: it applies
    /// only where all of them match.
    pub media: Vec<Arc<MediaQueryList>>,
    /// Whether it is never to be fetched ([`ImportedSheet::Skipped`]).
    pub skipped: bool,
}

/// A sheet the walk of `pending_imports` is in: its contents, and the URL
/// it was asked for at, which a redirect may have taken elsewhere.
struct ImportingSheet<'a> {
    contents: &'a StyleSheetContents,
    asked: Option<url::Url>,
}

impl ImportingSheet<'_> {
    /// Whether it is the sheet at `url`, by where it was asked for or where
    /// it was in the end (Blink's `StyleRuleImport::RequestStyleSheet`).
    fn is_at(&self, url: &url::Url) -> bool {
        use url::Position::AfterQuery;
        let same = |other: &url::Url| other[..AfterQuery] == url[..AfterQuery];
        self.asked.as_ref().is_some_and(same) || self.contents.base_url().is_some_and(same)
    }
}

impl StyleSheetContents {
    /// Its `@import`s whose sheets are still to come, and those of the
    /// sheets it imported, at any depth. `asked` is the URL it was asked for
    /// at itself; none for a `<style>`'s, which is at its document's base
    /// URL.
    pub fn pending_imports(&self, asked: Option<url::Url>) -> Vec<PendingImport> {
        let mut found = Vec::new();
        let mut within = vec![ImportingSheet {
            contents: self,
            asked,
        }];
        find_pending(&mut within, &mut Vec::new(), &mut Vec::new(), &mut found);
        found
    }

    /// These contents with `sheet` as the sheet of the `@import` at `place`;
    /// `None` if it isn't there any more, or its `supports()` doesn't hold.
    pub fn with_import(&self, place: &ImportPlace, sheet: &ImportedSheet) -> Option<Self> {
        ImportedSheets::default().contents_with(self, &place.0, sheet)
    }

    /// Whether the sheet of an `@import` of its, at any depth, is still to
    /// come.
    pub fn has_pending_imports(&self) -> bool {
        imports_of(self.rules()).any(|(_, import)| match &import.sheet {
            ImportedSheet::Pending => true,
            _ => import
                .contents()
                .is_some_and(|contents| contents.has_pending_imports()),
        })
    }

    /// Whether a sheet it imports, at any depth, didn't load.
    pub fn import_failed(&self) -> bool {
        imports_of(self.rules()).any(|(_, import)| match &import.sheet {
            ImportedSheet::Failed(_) => true,
            ImportedSheet::Loaded(contents) => contents.import_failed(),
            ImportedSheet::Refused | ImportedSheet::Pending | ImportedSheet::Skipped => false,
        })
    }

    /// Whether the `@import` at `place` is there and its sheet still to come.
    pub fn is_import_pending(&self, place: &ImportPlace) -> bool {
        let mut rules = self.rules();
        let mut sheet = None;
        for prelude in &*place.0 {
            let import =
                imports_of(rules).find(|(_, import)| Arc::ptr_eq(&import.prelude, prelude));
            let Some((_, import)) = import else {
                return false;
            };
            rules = import.rules();
            sheet = Some(&import.sheet);
        }
        matches!(sheet, Some(ImportedSheet::Pending))
    }
}

/// `pending_imports`, of the last sheet of `within`, the `@import`s it came
/// by being at `way` and having `media`. It recurses no deeper than
/// `MAX_IMPORT_DEPTH`.
fn find_pending<'a>(
    within: &mut Vec<ImportingSheet<'a>>,
    way: &mut Vec<Arc<ImportPrelude>>,
    media: &mut Vec<Arc<MediaQueryList>>,
    found: &mut Vec<PendingImport>,
) {
    let Some(sheet) = within.last().map(|sheet| sheet.contents) else {
        return;
    };
    for (_, import) in imports_of(sheet.rules()) {
        let url = || {
            sheet
                .base_url()
                .and_then(|base| base.join(&import.prelude.href).ok())
        };
        match &import.sheet {
            ImportedSheet::Refused | ImportedSheet::Skipped => {}
            ImportedSheet::Pending => {
                let url = url();
                let skipped = within.len() > MAX_IMPORT_DEPTH
                    || url
                        .as_ref()
                        .is_some_and(|url| within.iter().any(|sheet| sheet.is_at(url)));
                way.push(import.prelude.clone());
                media.push(import.media.clone());
                found.push(PendingImport {
                    place: ImportPlace::new(way),
                    url,
                    context: sheet.url_context().cloned(),
                    media: media.clone(),
                    skipped,
                });
                media.pop();
                way.pop();
            }
            ImportedSheet::Loaded(contents) | ImportedSheet::Failed(contents) => {
                if within.len() > MAX_IMPORT_DEPTH {
                    continue;
                }
                within.push(ImportingSheet {
                    contents,
                    asked: url(),
                });
                way.push(import.prelude.clone());
                media.push(import.media.clone());
                find_pending(within, way, media, found);
                media.pop();
                way.pop();
                within.pop();
            }
        }
    }
}

/// Whether a sheet of `rules` may take `rule` at `index` (no more than
/// their count), as Blink's `StyleSheetContents::WrapperInsertRule` has it:
/// the `@import`s stay together, with nothing but `@layer` statements
/// before them; with no `@import` yet, one goes only at the start.
pub(crate) fn can_insert(rules: &[CssRule], index: usize, rule: &CssRule) -> bool {
    let is_import = |rule: &CssRule| matches!(rule, CssRule::Import(_));
    let is_statement = |rule: &CssRule| matches!(rule, CssRule::LayerStatement(_));
    let imports = rules
        .iter()
        .position(|rule| !is_statement(rule))
        .filter(|&at| is_import(&rules[at]));
    let Some(first) = imports else {
        return index == 0 || !is_import(rule);
    };
    // Just past the last.
    let end = rules
        .iter()
        .enumerate()
        .skip(first)
        .find(|(_, rule)| !is_import(rule))
        .map_or(rules.len(), |(at, _)| at);
    if index < first || (index == first && is_statement(rule)) {
        is_statement(rule)
    } else if index < end || (index == end && is_import(rule)) {
        is_import(rule)
    } else {
        !is_import(rule)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inspector::{SourceRuleKind, rules_for_inspector};
    use crate::media::MediaEnvironment;
    use crate::rule_set::{CascadeLayerMap, RuleSet, UNLAYERED_LAYER};
    use crate::{ImportRules, InsertRuleError};

    fn sheet(css: &str) -> StyleSheetContents {
        StyleSheetContents::parse(css, None)
    }

    fn texts(contents: &StyleSheetContents) -> Vec<String> {
        contents.rules().iter().map(CssRule::css_text).collect()
    }

    fn place<const N: usize>(way: [&Arc<ImportPrelude>; N]) -> ImportPlace {
        ImportPlace::new(&way.map(Arc::clone))
    }

    /// The one rule of `css`, an `@import`.
    fn import(css: &str) -> Arc<ImportRule> {
        let contents = sheet(css);
        assert_eq!(contents.rules().len(), 1, "{css}");
        contents.rules()[0].as_import().expect("an @import").clone()
    }

    /// The sheet of `css`, those of `imported` as its `@import`s', in order.
    fn load<const N: usize>(css: &str, imported: [StyleSheetContents; N]) -> StyleSheetContents {
        let mut contents = sheet(css);
        let preludes: Vec<_> = imports_of(contents.rules())
            .map(|(_, import)| import.prelude.clone())
            .collect();
        assert_eq!(preludes.len(), N, "{css}");
        for (prelude, imported) in preludes.iter().zip(imported) {
            contents = contents
                .with_import(&place([prelude]), &loaded(imported))
                .expect("the @import is there");
        }
        contents
    }

    /// The sheet of `css` at `url`, those of `imported` as its `@import`s'.
    fn at<const N: usize>(
        url: &str,
        css: &str,
        imported: [ImportedSheet; N],
    ) -> StyleSheetContents {
        let context = UrlContext::new(url.parse().unwrap(), url);
        let mut contents = StyleSheetContents::parse(css, Some(context));
        let preludes: Vec<_> = imports_of(contents.rules())
            .map(|(_, import)| import.prelude.clone())
            .collect();
        for (prelude, imported) in preludes.iter().zip(imported) {
            contents = contents
                .with_import(&place([prelude]), &imported)
                .expect("the @import is there");
        }
        contents
    }

    fn loaded(contents: StyleSheetContents) -> ImportedSheet {
        ImportedSheet::Loaded(Arc::new(contents))
    }

    /// Those of `contents` still to come: each one's URL, `skipped` for one
    /// never to be fetched.
    fn pending(contents: &StyleSheetContents, asked: Option<&str>) -> Vec<String> {
        contents
            .pending_imports(asked.map(|asked| asked.parse().unwrap()))
            .into_iter()
            .map(|import| match (import.skipped, import.url) {
                (true, _) => "skipped".to_owned(),
                (false, None) => "no URL".to_owned(),
                (false, Some(url)) => url.to_string(),
            })
            .collect()
    }

    /// What is still to come at any depth, each `@import`'s URL against its
    /// own sheet's, with that sheet's context and the media of every
    /// `@import` it is under.
    #[test]
    fn what_is_still_to_come_is_found_at_any_depth() {
        let inner = at(
            "https://b.test/x/",
            "@import 'c.css' print; @import 'd.css';",
            [],
        );
        let outer = at(
            "https://a.test/dir/a.css",
            "@import '../b.css' screen; @import 'http://['; @import 'no.css' supports(no: no);
             @import 'e.css' (width > 1px); @import 'f.css';",
            [loaded(inner)],
        );
        assert_eq!(
            pending(&outer, None),
            [
                "https://b.test/x/c.css",
                "https://b.test/x/d.css",
                "no URL",
                "https://a.test/dir/e.css",
                "https://a.test/dir/f.css",
            ]
        );
        let imports = outer.pending_imports(None);
        let told: Vec<(Vec<String>, &str)> = imports
            .iter()
            .map(|import| {
                (
                    import.media.iter().map(|media| media.to_css()).collect(),
                    &*import.context.as_ref().unwrap().referrer,
                )
            })
            .collect();
        let strings = |media: &[&str]| media.iter().map(|&media| media.into()).collect();
        assert_eq!(
            told[0],
            (strings(&["screen", "print"]), "https://b.test/x/")
        );
        assert_eq!(told[1], (strings(&["screen", ""]), "https://b.test/x/"));
        assert_eq!(
            told[3],
            (strings(&["(width > 1px)"]), "https://a.test/dir/a.css")
        );
        assert!(outer.has_pending_imports() && !outer.import_failed());
        assert!(outer.is_import_pending(&imports[0].place), "nested");
        assert!(outer.is_import_pending(&imports[4].place));
        let nested = imports[0].place.prelude();
        assert_eq!(&*nested.href, "c.css");
        assert!(!outer.is_import_pending(&place([nested])), "not its own");
        let under = place([imports[4].place.prelude(), nested]);
        assert!(!outer.is_import_pending(&under), "nothing there yet");
        let first = outer.rules()[0].as_import().unwrap();
        assert!(!outer.is_import_pending(&place([&first.prelude])), "came");

        // Settled, each its way: none is to come, and what failed is told
        // from what was never asked for.
        let settle = |sheets: [ImportedSheet; 2]| {
            let mut contents = at("https://a.test/", "@import 'a'; @import 'b';", []);
            for (import, sheet) in contents.pending_imports(None).iter().zip(sheets) {
                contents = contents.with_import(&import.place, &sheet).unwrap();
                assert!(!contents.is_import_pending(&import.place));
            }
            contents
        };
        let skipped = settle([loaded(sheet("")), ImportedSheet::Skipped]);
        assert!(!skipped.has_pending_imports() && !skipped.import_failed());
        let failed = settle([ImportedSheet::failed(), loaded(sheet(""))]);
        assert!(!failed.has_pending_imports() && failed.import_failed());
        let around = at("https://a.test/", "@import 'c';", [loaded(failed)]);
        assert!(!around.has_pending_imports() && around.import_failed());
        let nested = at("https://a.test/a", "@import 'b';", []);
        let around = at("https://a.test/", "@import 'a';", [loaded(nested)]);
        assert!(around.has_pending_imports(), "only the nested one's");
    }

    /// One that would import a sheet it is itself in isn't fetched: by the
    /// URL that was asked for, or the one it was at after a redirect, its
    /// fragment aside. A sheet twice on the way to different ones is.
    #[test]
    fn a_sheet_isnt_imported_into_itself() {
        // Asked for at `b.css`, it came from `moved.css`.
        let inner = at(
            "https://a.test/moved.css",
            "@import 'moved.css'; @import 'b.css#x'; @import 'a.css'; @import 'a.css?1';
             @import 'c.css'; @import '';",
            [],
        );
        let outer = at(
            "https://a.test/",
            "@import 'b.css'; @import 'c.css'; @import ''; @import 'a.css';",
            [loaded(inner)],
        );
        assert_eq!(
            pending(&outer, Some("https://a.test/a.css")),
            [
                "skipped",
                "skipped",
                "skipped",
                "https://a.test/a.css?1",
                "https://a.test/c.css",
                "skipped",
                "https://a.test/c.css",
                "skipped",
                "skipped",
            ]
        );
        // Not in it any more: `b.css` is only beside this one.
        let beside = at(
            "https://a.test/a.css",
            "@import 'b.css'; @import 'c.css';",
            [
                loaded(at("https://a.test/b.css", "", [])),
                loaded(at("https://a.test/c.css", "@import 'b.css';", [])),
            ],
        );
        assert_eq!(pending(&beside, None), ["https://a.test/b.css"]);
    }

    /// The `@import`s of a sheet as deep as one may be aren't fetched.
    #[test]
    fn a_sheet_may_be_so_deep() {
        let nested = |depth: usize| {
            let mut contents = at("https://a.test/last.css", "@import 'more.css';", []);
            for level in 0..depth {
                let url = format!("https://a.test/{level}.css");
                contents = at(&url, "@import 'x.css';", [loaded(contents)]);
            }
            contents
        };
        assert_eq!(
            pending(&nested(MAX_IMPORT_DEPTH - 1), None),
            ["https://a.test/more.css"]
        );
        assert_eq!(pending(&nested(MAX_IMPORT_DEPTH), None), ["skipped"]);
    }

    /// One that failed has a sheet of no rules, which still failed once
    /// script put one in; one never fetched has none, but is there.
    #[test]
    fn what_didnt_load_has_no_rules() {
        let css = "@import 'a.css' layer(a); @layer b; p { color: red }";
        let contents = at("https://a.test/", css, [ImportedSheet::failed()]);
        let import = contents.rules()[0].as_import().unwrap();
        assert_eq!(import.contents().unwrap().rules().len(), 0);
        let edited = import.with_contents(Arc::new(sheet("p {}")));
        assert_eq!(edited.rules().len(), 1);
        assert!(matches!(edited.sheet, ImportedSheet::Failed(_)));

        let contents = at("https://a.test/", css, [ImportedSheet::Skipped]);
        assert!(
            contents.rules()[0]
                .as_import()
                .unwrap()
                .contents()
                .is_none()
        );
        assert_eq!(texts(&contents).len(), 3);
    }

    #[test]
    fn a_text_with_no_import_is_told_from_one_that_may_have_some() {
        for text in [
            "@import 'a.css';",
            "p {} @IMPORT url(a)",
            "@\\69mport 'a.css';",
            "@im\\70ort 'a.css';",
            "a@b @media {} @imp",
            "@",
            "/* @import */",
        ] {
            assert!(may_have_imports(text), "{text}");
        }
        for text in [
            "",
            "p { color: red }",
            "import 'a.css'; @media print {}",
            "@imp ort",
            "@ import",
            "@\u{e9}import",
        ] {
            assert!(!may_have_imports(text), "{text}");
        }
    }

    /// Each condition, alone and together, as CSSOM gives it; written out
    /// and parsed again, it is the same.
    #[test]
    fn conditions_are_read_and_written() {
        // As written, `layerName`, `supportsText`, `media`, `cssText`.
        type Case = (
            &'static str,
            Option<&'static str>,
            Option<&'static str>,
            &'static str,
            &'static str,
        );
        let cases: &[Case] = &[
            (
                "@import 'a.css';",
                None,
                None,
                "",
                r#"@import url("a.css");"#,
            ),
            (
                "@import url(a.css);",
                None,
                None,
                "",
                r#"@import url("a.css");"#,
            ),
            (
                "@IMPORT URL('a\"b');",
                None,
                None,
                "",
                r#"@import url("a\"b");"#,
            ),
            ("@import '';", None, None, "", r#"@import url("");"#),
            (
                "@import 'a' screen, print;",
                None,
                None,
                "screen, print",
                r#"@import url("a") screen, print;"#,
            ),
            (
                "@import 'a' layer;",
                Some(""),
                None,
                "",
                r#"@import url("a") layer;"#,
            ),
            (
                "@import 'a' LAYER( x.y );",
                Some("x.y"),
                None,
                "",
                r#"@import url("a") layer(x.y);"#,
            ),
            (
                "@import 'a' layer screen;",
                Some(""),
                None,
                "screen",
                r#"@import url("a") layer screen;"#,
            ),
            (
                "@import 'a' supports( display:block );",
                None,
                Some("display:block"),
                "",
                r#"@import url("a") supports(display:block);"#,
            ),
            (
                "@import 'a' supports(display: block !important);",
                None,
                Some("display: block !important"),
                "",
                r#"@import url("a") supports(display: block !important);"#,
            ),
            (
                "@import 'a' supports((display: flex) or (foo: bar));",
                None,
                Some("(display: flex) or (foo: bar)"),
                "",
                r#"@import url("a") supports((display: flex) or (foo: bar));"#,
            ),
            (
                "@import 'a' scope();",
                None,
                None,
                "",
                r#"@import url("a") scope();"#,
            ),
            (
                "@import 'a' scope((.a));",
                None,
                None,
                "",
                r#"@import url("a") scope((.a));"#,
            ),
            (
                "@import 'a' scope(to (.b));",
                None,
                None,
                "",
                r#"@import url("a") scope(to (.b));"#,
            ),
            (
                "@import 'a' layer(x) supports(color: red) scope( (.a) to (.b) ) (width > 1px);",
                Some("x"),
                Some("color: red"),
                "(width > 1px)",
                r#"@import url("a") layer(x) supports(color: red) scope((.a) to (.b)) (width > 1px);"#,
            ),
            // `layer` in another condition is no layer.
            (
                "@import 'a' supports((font-family: layer));",
                None,
                Some("(font-family: layer)"),
                "",
                r#"@import url("a") supports((font-family: layer));"#,
            ),
            (
                "@import 'a' supports((selector(:is(.a, layer(foo)))));",
                None,
                Some("(selector(:is(.a, layer(foo))))"),
                "",
                r#"@import url("a") supports((selector(:is(.a, layer(foo)))));"#,
            ),
            (
                "@import 'a' screen and (foo: layer(bar));",
                None,
                None,
                "screen and (foo: layer(bar))",
                r#"@import url("a") screen and (foo: layer(bar));"#,
            ),
            (
                "@import 'a' layer() supports((display: grid)) screen;",
                None,
                None,
                "not all",
                r#"@import url("a") not all;"#,
            ),
            // One that isn't what it should be, or where it should be, is a
            // media query machopo doesn't know, with all that follows.
            (
                "@import 'a' layer() screen;",
                None,
                None,
                "not all",
                r#"@import url("a") not all;"#,
            ),
            (
                "@import 'a' layer(x y), print;",
                None,
                None,
                "layer(x y), print",
                r#"@import url("a") layer(x y), print;"#,
            ),
            (
                "@import 'a' scope(.a);",
                None,
                None,
                "scope(.a)",
                r#"@import url("a") scope(.a);"#,
            ),
            (
                "@import 'a' supports(color: red) layer(x);",
                None,
                Some("color: red"),
                "layer(x)",
                r#"@import url("a") supports(color: red) layer(x);"#,
            ),
        ];
        for &(css, layer, supports, media, text) in cases {
            let rule = import(css);
            assert_eq!(rule.layer_name().as_deref(), layer, "{css}");
            let supports_text = rule
                .prelude
                .supports
                .as_ref()
                .map(|supports| &*supports.text);
            assert_eq!(supports_text, supports, "{css}");
            assert_eq!(rule.media.to_css(), media, "{css}");
            assert_eq!(rule.css_text(), text, "{css}");
            assert_eq!(import(text).css_text(), text, "{css}");
        }
        assert_eq!(
            &*import("@import url( 'x y.css' );").prelude.href,
            "x y.css"
        );
    }

    /// `supports()` settles whether there is anything to wait for.
    #[test]
    fn one_whose_supports_does_not_hold_has_no_sheet_to_come() {
        for (condition, holds) in [
            ("display: block", true),
            ("(display: block)", true),
            ("(display: flex) and (foo: bar)", false),
            ("not (display: flex)", false),
            ("selector(p > a)", true),
            ("font-tech(color-colrv1)", false),
        ] {
            let rule = import(&format!("@import 'a' supports({condition});"));
            assert_eq!(
                rule.prelude.supports.as_ref().unwrap().holds,
                holds,
                "{condition}"
            );
            assert_eq!(
                matches!(rule.sheet, ImportedSheet::Refused),
                !holds,
                "{condition}"
            );
            assert_eq!(
                matches!(rule.sheet, ImportedSheet::Pending),
                holds,
                "{condition}"
            );
        }
        assert!(matches!(
            import("@import 'a';").sheet,
            ImportedSheet::Pending
        ));
        let refused = sheet("@import 'a' supports(not (color: red));");
        let prelude = &refused.rules()[0].as_import().unwrap().prelude;
        assert!(
            refused
                .with_import(&place([prelude]), &loaded(sheet("p {}")))
                .is_none()
        );
    }

    #[test]
    fn what_is_no_import_is_dropped() {
        for css in [
            "@import;",
            "@import a.css;",
            "@import supports(display: flex);",
            "@import 'a' supports();",
            "@import 'a' supports(foo: bar);",
            "@import 'a' supports((display: flex) garbage);",
            "@import 'a' {}",
            "@import 'a' screen { .a {} }",
        ] {
            assert_eq!(sheet(css).rules().len(), 0, "{css}");
        }
    }

    /// Only `@layer` statements may be before the first, and nothing
    /// between two; a rule dropped is none.
    #[test]
    fn imports_come_first() {
        let kinds = |css: &str| -> String {
            sheet(css)
                .rules()
                .iter()
                .map(|rule| match rule {
                    CssRule::Import(_) => 'i',
                    CssRule::LayerStatement(_) => 'l',
                    _ => 'r',
                })
                .collect()
        };
        assert_eq!(
            kinds("@charset 'utf-8'; @layer a; @layer b; @import 'a'; @import 'b';"),
            "llii"
        );
        assert_eq!(kinds("@import 'a'; @layer a; @import 'b';"), "il");
        assert_eq!(kinds("p {} @import 'a';"), "r");
        assert_eq!(kinds("@layer a {} @import 'a';"), "r");
        assert_eq!(kinds("@import 'a'; p {} @import 'b';"), "ir");
        assert_eq!(kinds("::unknown {} @unknown; @import; @import 'a';"), "i");
        // Not in a group rule, a style rule or a scope.
        for css in [
            "@media all { @import 'a'; }",
            "@layer x { @import 'a'; }",
            "p { @import 'a'; }",
            "@scope { @import 'a'; }",
        ] {
            let contents = sheet(css);
            assert_eq!(contents.rules()[0].child_rules().unwrap().len(), 0, "{css}");
        }
        // Nor in a constructed sheet, whose other rules stay.
        let constructed = StyleSheetContents::parse_constructed("@import 'a'; p {}", None);
        assert_eq!(texts(&constructed), ["p { }"]);
    }

    /// `insertRule` as Blink's: by where the `@import`s are.
    #[test]
    fn insert_rule_keeps_imports_together() {
        let try_insert = |css: &str, rule: &str, index: usize| {
            sheet(css)
                .insert_rule(rule, index)
                .map(|sheet| texts(&sheet)[index].clone())
        };
        let hierarchy = Err(InsertRuleError::HierarchyRequest);
        let with_layers = "@layer a; @layer b; @import 'a'; @import 'b'; p {} q {}";
        let (style, layer, import) = ("x { }", "@layer z;", r#"@import url("z");"#);
        for (index, takes_style, takes_layer, takes_import) in [
            (0, false, true, false),
            (1, false, true, false),
            (2, false, true, true),
            (3, false, false, true),
            (4, true, true, true),
            (5, true, true, false),
            (6, true, true, false),
        ] {
            for (rule, takes) in [
                (style, takes_style),
                (layer, takes_layer),
                (import, takes_import),
            ] {
                let expected = if takes {
                    Ok(rule.to_owned())
                } else {
                    hierarchy.clone()
                };
                assert_eq!(
                    try_insert(with_layers, rule, index),
                    expected,
                    "{rule} at {index}"
                );
            }
        }
        // With no `@import`, any rule but one goes anywhere, and that only
        // at the start, `@layer` statements there or not.
        for css in ["p {} q {}", "@layer a; @layer b;"] {
            for index in 0..=2 {
                assert_eq!(try_insert(css, style, index), Ok(style.to_owned()));
                let expected = if index == 0 {
                    Ok(import.to_owned())
                } else {
                    hierarchy.clone()
                };
                assert_eq!(try_insert(css, import, index), expected, "{css} at {index}");
            }
        }
        assert_eq!(try_insert("", import, 0), Ok(import.to_owned()));
        assert_eq!(try_insert("", import, 1), Err(InsertRuleError::IndexSize));

        // A constructed sheet takes none, before and after an edit.
        let constructed = StyleSheetContents::parse_constructed("p {}", None);
        let edited = constructed.insert_rule("q {}", 0).unwrap();
        for contents in [&constructed, &edited] {
            assert_eq!(
                contents.insert_rule(import, 0).err(),
                Some(InsertRuleError::Syntax)
            );
        }
        // An edited one of an element still does.
        let edited = sheet("p {}").insert_rule("q {}", 0).unwrap();
        assert!(edited.insert_rule(import, 0).is_ok());
    }

    /// DevTools' places are the parser's rules, one for one.
    #[test]
    fn the_inspector_finds_them_where_they_are() {
        let css = "@layer a ;\n@import  url(a.css)  screen ;\np { top: 0 }";
        let rules = rules_for_inspector(css, ImportRules::Allow);
        let found: Vec<_> = rules
            .iter()
            .map(|rule| (rule.kind, &css[rule.prelude.clone()]))
            .collect();
        assert_eq!(
            found,
            [
                (SourceRuleKind::LayerStatement, "a"),
                (SourceRuleKind::Import, "url(a.css)  screen"),
                (SourceRuleKind::Style, "p"),
            ]
        );
        assert!(rules[1].block.is_empty());
        let constructed = rules_for_inspector(css, ImportRules::Ignore);
        assert_eq!(constructed.len(), 2);
    }

    /// What was parsed from one text stays told as such as its `@import`s'
    /// sheets come and script edits it; the same text parsed again isn't.
    #[test]
    fn contents_know_what_they_were_parsed_from() {
        let css = "@import 'a'; p {}";
        let parsed = sheet(css);
        assert!(!Arc::ptr_eq(parsed.source(), sheet(css).source()));
        let imported = Arc::new(sheet("q {}"));
        let prelude = &parsed.rules()[0].as_import().unwrap().prelude;
        let came = parsed
            .with_import(&place([prelude]), &ImportedSheet::Loaded(imported.clone()))
            .unwrap();
        assert!(Arc::ptr_eq(came.source(), parsed.source()));
        assert!(!Arc::ptr_eq(came.source(), imported.source()));
        let edited = came.insert_rule("r {}", 1).unwrap();
        assert!(Arc::ptr_eq(edited.source(), parsed.source()));
        let without = edited.delete_rule(0).unwrap();
        assert!(Arc::ptr_eq(without.source(), parsed.source()));
    }

    /// The sheet of an `@import` at any depth comes in its place; the other
    /// rules, and what the rule was written with, are the same.
    #[test]
    fn a_sheet_comes_to_its_import() {
        let outer = load(
            "@import 'a'; @import 'b'; p {}",
            [sheet("@import 'c'; q {}"), sheet("r {}")],
        );
        let inner = imports_of(outer.rules()).next().unwrap().1.clone();
        let nested = imports_of(inner.rules()).next().unwrap().1.clone();
        assert!(nested.contents().is_none());

        let came = Arc::new(sheet("s {}"));
        let at = place([&inner.prelude, &nested.prelude]);
        let new = outer
            .with_import(&at, &ImportedSheet::Loaded(came.clone()))
            .unwrap();
        let new_inner = new.rules()[0].as_import().unwrap();
        let new_nested = new_inner.rules()[0].as_import().unwrap();
        assert!(Arc::ptr_eq(new_nested.contents().unwrap(), &came));
        assert!(Arc::ptr_eq(&new_nested.prelude, &nested.prelude));
        assert!(Arc::ptr_eq(&new_inner.prelude, &inner.prelude));
        assert!(Arc::ptr_eq(&new_inner.media, &inner.media));
        for index in [1, 2] {
            assert!(new.rules()[index].same(&outer.rules()[index]), "{index}");
        }
        assert!(!new.rules()[0].same(&outer.rules()[0]));
        assert!(new_inner.rules()[1].same(&inner.rules()[1]));
        // One after an `@layer` statement.
        let after = load("@layer z; @import 'a';", [sheet("p {}")]);
        assert_eq!(after.rules()[1].as_import().unwrap().rules().len(), 1);
        // One that isn't there (any more).
        let other = import("@import 'c';").prelude.clone();
        for at in [
            place([&other]),
            place([&inner.prelude, &other]),
            place([&nested.prelude]),
            place([&nested.prelude, &inner.prelude]),
            place([&inner.prelude, &nested.prelude, &other]),
        ] {
            let sheet = ImportedSheet::Loaded(came.clone());
            assert!(new.with_import(&at, &sheet).is_none(), "{at:?}");
        }

        // Its media are another rule's with the same sheet.
        let print = new.rules()[0].with_media(MediaQueryList::parse("print"));
        let print = print.as_import().unwrap();
        assert_eq!(print.media.to_css(), "print");
        assert!(Arc::ptr_eq(&print.prelude, &inner.prelude));
        assert!(Arc::ptr_eq(
            print.contents().unwrap(),
            new_inner.contents().unwrap()
        ));
    }

    /// What sheets of the same contents import comes to all of them alike:
    /// they, and those on the way in sheets of others', are of the same
    /// contents still. What a sheet imports is at each place it is itself
    /// imported at, settled for each.
    #[test]
    fn sheets_of_the_same_contents_stay_so() {
        let a = Arc::new(sheet("@import 'c'; a {}"));
        let with_a = |css: &str| {
            let mut contents = sheet(css);
            for import in contents.pending_imports(None) {
                let a = ImportedSheet::Loaded(a.clone());
                contents = contents.with_import(&import.place, &a).unwrap();
            }
            Arc::new(contents)
        };
        let twice = with_a("@import 'a'; @import 'a' print; p {}");
        let once = with_a("@import 'a'; q {}");
        let of = |contents: &StyleSheetContents, index: usize| {
            let import = contents.rules()[index].as_import().unwrap();
            import.contents().unwrap().clone()
        };
        let places: Vec<ImportPlace> = twice
            .pending_imports(None)
            .into_iter()
            .map(|import| import.place)
            .collect();
        assert_eq!(places.len(), 2);
        assert!(Arc::ptr_eq(places[0].prelude(), places[1].prelude()));
        assert_ne!(places[0], places[1]);

        let mut sheets = ImportedSheets::default();
        let c = loaded(sheet("c {}"));
        let first = sheets.put(&twice, &places[0], &c).unwrap();
        assert!(Arc::ptr_eq(
            &first,
            &sheets.put(&twice, &places[0], &c).unwrap()
        ));
        let other = sheets
            .put(&twice, &places[0], &loaded(sheet("c {}")))
            .unwrap();
        assert!(!Arc::ptr_eq(&first, &other), "another sheet");
        let c_failed = ImportedSheet::Failed(c.contents().unwrap().clone());
        let failed = sheets.put(&twice, &places[0], &c_failed).unwrap();
        assert!(!Arc::ptr_eq(&first, &failed) && failed.import_failed());
        assert!(!first.is_import_pending(&places[0]));
        assert!(first.is_import_pending(&places[1]), "each its own");
        assert!(Arc::ptr_eq(&of(&first, 1), &a));
        let both = sheets.put(&first, &places[1], &c).unwrap();
        assert!(!both.has_pending_imports());
        assert!(Arc::ptr_eq(&of(&both, 0), &of(&both, 1)));

        let place = once.pending_imports(None).remove(0).place;
        let once = sheets.put(&once, &place, &c).unwrap();
        assert!(Arc::ptr_eq(&of(&once, 0), &of(&both, 0)));
        assert_eq!(
            of(&once, 0).rules()[0].as_import().unwrap().rules().len(),
            1
        );
        assert!(sheets.put(&once, &places[0], &c).is_none(), "another's");
    }

    #[test]
    fn sheets_that_are_gone_are_let_go_of() {
        let mut sheets = ImportedSheets::default();
        let c = loaded(sheet("c {}"));
        let imports = Arc::new(sheet("@import 'c'"));
        let place = imports.pending_imports(None).remove(0).place;
        let kept = sheets.put(&imports, &place, &c).unwrap();
        for _ in 0..1000 {
            let imports = Arc::new(sheet("@import 'c'"));
            let place = imports.pending_imports(None).remove(0).place;
            let gone = Arc::downgrade(&sheets.put(&imports, &place, &c).unwrap());
            assert!(gone.upgrade().is_none(), "what they became isn't kept");
        }
        assert!(sheets.made.len() <= 16, "{}", sheets.made.len());
        let again = sheets.put(&imports, &place, &c).unwrap();
        assert!(Arc::ptr_eq(&kept, &again));
        // Those before are, while that is there.
        let before = Arc::downgrade(&imports);
        drop(imports);
        assert!(before.upgrade().is_some());
    }

    fn selectors(set: &RuleSet) -> Vec<String> {
        (0..set.rules().len())
            .map(|rule| cssparser::ToCss::to_css_string(set.rule_selectors(rule)))
            .collect()
    }

    fn set_of(contents: &StyleSheetContents, width: f32) -> RuleSet {
        let mut set = RuleSet::default();
        set.add_rules(
            contents.rules(),
            &MediaEnvironment::new(width, 600.0, 1.0),
            7,
        );
        set
    }

    /// The rules imported are where their `@import` is, as the outermost
    /// sheet's, if its conditions hold; its media are asked again when the
    /// environment changes.
    #[test]
    fn imported_rules_cascade_where_their_import_is() {
        let nested = load("@import 'n'; .a {}", [sheet(".n {}")]);
        let contents = load(
            "@import 'a'; @import 'b' (width > 500px); .z {}",
            [
                nested,
                sheet(
                    ".b {} @keyframes k {} @font-face { font-family: f; src: url(f) } @property --p { syntax: '*'; inherits: false }",
                ),
            ],
        );
        let wide = set_of(&contents, 800.0);
        assert_eq!(selectors(&wide), [".n", ".a", ".b", ".z"]);
        assert!(wide.rules().iter().all(|rule| rule.sheet == 7));
        assert_eq!(wide.keyframes_for("k").len(), 1);
        assert_eq!(wide.font_faces().len(), 1);
        assert_eq!(wide.properties().len(), 1);

        let narrow = set_of(&contents, 300.0);
        assert_eq!(selectors(&narrow), [".n", ".a", ".z"]);
        assert!(narrow.did_media_query_results_change(&MediaEnvironment::new(800.0, 600.0, 1.0)));
        // One with no media has none to ask.
        let plain = load("@import 'a';", [sheet(".a {}")]);
        assert!(!set_of(&plain, 300.0).depends_on_media());
        assert_eq!(
            selectors(&set_of(&sheet("@import 'a'; .z {}"), 300.0)),
            [".z"]
        );
    }

    /// An `@import`'s layer is in order though its sheet hasn't come, unless
    /// its conditions don't hold.
    #[test]
    fn imported_rules_are_in_their_imports_layer() {
        let css = "@import 'a' layer(a); @import 'b' layer; @import 'c' layer(c) print; \
                   @layer c { .c {} } @layer a { .a {} } .z {}";
        let order = |contents: &StyleSheetContents| -> Vec<(String, u16)> {
            let set = set_of(contents, 800.0);
            let map = CascadeLayerMap::build([set.layers()]);
            let map = map.map_for(0);
            selectors(&set)
                .into_iter()
                .zip(set.rules())
                .map(|(text, rule)| {
                    (
                        text,
                        CascadeLayerMap::map_layer(map.as_deref(), rule.local_layer),
                    )
                })
                .collect()
        };
        // a, the one with no name, c.
        assert_eq!(
            order(&sheet(css)),
            [
                (".c".to_owned(), 3),
                (".a".to_owned(), 1),
                (".z".to_owned(), UNLAYERED_LAYER)
            ]
        );
        let loaded = load(
            css,
            [
                load(
                    "@import 'n' layer(c); .ia {} @layer c { .iac {} }",
                    [sheet(".n {}")],
                ),
                sheet(".ib {}"),
                sheet(".ic {}"),
            ],
        );
        assert_eq!(
            order(&loaded),
            [
                // Its own `c`, `a.c`, before what is right in `a`: so too the
                // one of an `@import` in it.
                (".n".to_owned(), 1),
                (".ia".to_owned(), 2),
                (".iac".to_owned(), 1),
                (".ib".to_owned(), 3),
                (".c".to_owned(), 4),
                (".a".to_owned(), 2),
                (".z".to_owned(), UNLAYERED_LAYER),
            ]
        );
    }

    /// An `@import`'s `scope()` is around its sheet's rules, and around the
    /// scopes of those it imports: the outermost sheet's.
    #[test]
    fn imported_rules_are_in_their_imports_scopes() {
        let inner = load(
            "@import 'b' scope((.b) to (.l)); .in-a {}",
            [sheet(".in-b {} @scope (.c) { .in-c {} }")],
        );
        let contents = load("@import 'a' scope(); .z {}", [inner]);
        let set = set_of(&contents, 800.0);
        assert_eq!(selectors(&set), [".in-b", ".in-c", ".in-a", ".z"]);
        // From the innermost out.
        let scopes = |rule: usize| -> Vec<(u32, Option<String>, Option<String>)> {
            let text = |list: &Option<Arc<SelectorList<Impl>>>| {
                list.as_ref()
                    .map(|list| cssparser::ToCss::to_css_string(&**list))
            };
            let mut at = set.rule_scope_id(rule);
            let mut found = Vec::new();
            while at != 0 {
                let scope = set.scope_node(at);
                found.push((scope.sheet, text(&scope.start), text(&scope.end)));
                at = scope.parent;
            }
            found
        };
        let a = (7, None, None);
        let b = (7, Some(".b".to_owned()), Some(".l".to_owned()));
        let c = (7, Some(".c".to_owned()), None);
        assert_eq!(scopes(0), [b.clone(), a.clone()]);
        assert_eq!(scopes(1), [c, b, a.clone()]);
        assert_eq!(scopes(2), [a]);
        assert_eq!(scopes(3), []);
    }

    #[test]
    fn font_metric_media_are_found_in_them() {
        let uses = |contents: &StyleSheetContents| {
            crate::stylesheet::rules_use_font_metric_media(contents.rules())
        };
        assert!(uses(&sheet("@import 'a' (width > 1ch);")));
        let plain = "@import 'a' (width > 1px);";
        assert!(!uses(&sheet(plain)));
        assert!(uses(&load(plain, [sheet("@media (width > 1ch) {}")])));
    }
}
