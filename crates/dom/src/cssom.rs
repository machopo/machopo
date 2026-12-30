//! CSSOM's objects besides the sheets (`style_sheet`): a sheet's rules'
//! objects (Blink's `CSSRule` and its kinds: one type here, the kind its
//! rule's), their lists (`CSSRuleList`), media lists (`MediaList`), a tree
//! scope's sheets (`StyleSheetList`); and the sheets of `<style>`s and
//! `<link>`s (Blink's `StyleElement::sheet_`, `LinkStyle::sheet_`), which
//! their elements keep.
//!
//! A sheet's rules are `css::StyleSheetContents`, never changed in place:
//! an edit (`insertRule`, a rule's `selectorText`, `style` or `media`)
//! makes new contents, sharing the rules it didn't touch (Blink copies a
//! shared `StyleSheetContents` before changing it). A rule in a group rule
//! changed makes its group rule new too, and so on up to the sheet's
//! contents: each object on the way takes its new rule. A rule's objects
//! are made when script first asks for one of its parent's (the sheet's,
//! or its group rule's: every one of them then), kept at their rules'
//! positions (Blink's `child_rule_cssom_wrappers_`), so `cssRules[0]` is
//! the same object each time; inserting or deleting one moves the later
//! ones along. One taken out keeps its rule, with no parent and no sheet.
//!
//! An `@import`'s object keeps the object of the sheet it imported
//! (`styleSheet`, made when script first asks), which keeps it
//! (`ownerRule`). Their contents hang on the rule (`css::ImportRule`), so an
//! edit of that sheet makes its `@import` new too, and so on up to the
//! outermost sheet's contents, which are all style looks at.
//!
//! An element keeps the sheet made for it last; the sheet keeps the
//! element (`ownerNode`) while it is its sheet. It is made when style or
//! script first needs it (`owner_sheet`): a `<style>`'s from its child
//! text, against its document's URL; a `<link>`'s as the host loaded it
//! (`set_link_sheet`). Once a `<style>`'s children changed (every change
//! of its text is one), or the element is taken out of its document or is
//! no longer of a sheet, it is no longer its sheet, and the next ask makes
//! a new one (HTML's "update a style block": Blink makes a new
//! `CSSStyleSheet`), a `<link>`'s of the contents it loaded. A change of its `media` attribute is the same
//! sheet's new media. The `<style>`s of a document with the same text
//! share their contents (Blink's `StyleEngine::text_to_sheet_cache_`),
//! weakly: the shadow trees of a component each have one, whose rules
//! style indexes once.

use std::cell::Cell;
use std::collections::HashMap;
use std::sync::{Arc, Weak};

use css::media::MediaQueryList;
use css::{CssRule as Rule, StyleSheetContents};
use elise::{External, Gc, GcObject, HeapVector, JsEdge, Member};

use crate::{
    CssStyleDeclaration, CssStyleSheet, Cx, Node, NodeKind, NodeRef, QualifiedName, names, sites,
};

/// Where a sheet came from: constructed by script; an `@import`; an
/// element's, a `<style>`'s child text or a `<link>`'s loaded contents
/// (`CssStyleSheet::loaded`).
pub(crate) enum SheetSource {
    Constructed,
    Imported,
    Inline,
    Loaded,
}

/// The contents of a document's `<style>`s by their text, weakly (a text
/// is the page's: SipHash), and the count past which the gone ones are
/// let go of.
#[derive(Default)]
pub(crate) struct SheetTextCache {
    texts: HashMap<Box<str>, Weak<StyleSheetContents>>,
    prune_at: usize,
}

/// A rule's object: its rule now (an edit replaces it; in a `Cell`, taken
/// and put back), its sheet and its group rule (none: taken out, or a
/// sheet's own), its rules' objects and `cssRules` (a group rule's, a
/// `@keyframes`'), its `style` (a style rule's, a keyframe's), `media` (a
/// media rule's, an `@import`'s) and `styleSheet` (an `@import`'s).
#[derive(GcObject)]
pub struct CssRule {
    rule: External<Cell<Option<Rule>>>,
    sheet: Member<CssStyleSheet>,
    parent: Member<CssRule>,
    children: Member<HeapVector<CssRule>>,
    list: Member<CssRuleList>,
    style: Member<CssStyleDeclaration>,
    media: Member<MediaList>,
    imported: Member<CssStyleSheet>,
    wrapper: JsEdge,
}

/// A `cssRules`: a sheet's or a rule's.
#[derive(GcObject)]
pub struct CssRuleList {
    sheet: Member<CssStyleSheet>,
    rule: Member<CssRule>,
    wrapper: JsEdge,
}

/// A `media`: a sheet's, or a media rule's or an `@import`'s.
#[derive(GcObject)]
pub struct MediaList {
    sheet: Member<CssStyleSheet>,
    rule: Member<CssRule>,
    wrapper: JsEdge,
}

/// A `styleSheets`: a document's or a shadow root's.
#[derive(GcObject)]
pub struct StyleSheetList {
    scope: Member<Node>,
    wrapper: JsEdge,
}

/// What kind of rule a rule's object is (its interface).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleKind {
    Style,
    NestedDeclarations,
    Import,
    Media,
    Supports,
    Container,
    Scope,
    LayerBlock,
    LayerStatement,
    Keyframes,
    Keyframe,
    FontFace,
    Property,
}

/// Whose rules: a sheet's, or a rule's (a group rule's, a `@keyframes`').
#[derive(Clone, Copy)]
pub enum RuleParent<'gc> {
    Sheet(Gc<'gc, CssStyleSheet>),
    Rule(Gc<'gc, CssRule>),
}

/// A parent's rules after an edit `css` made: a sheet's contents, a
/// rule's rule.
pub enum Rules {
    Sheet(StyleSheetContents),
    Rule(Rule),
}

/// Whose `media` a media list is.
#[derive(Clone, Copy)]
pub enum MediaOwner<'gc> {
    Sheet(Gc<'gc, CssStyleSheet>),
    Rule(Gc<'gc, CssRule>),
}

/// A `<style>`'s (the bits a script's "already started" and
/// "non-blocking" take: a `<style>` is no script): its document's policies
/// refused its text (`style_block_updated`); its document's parser isn't
/// done with its text (`style_parsing_started`). Either way it has no
/// sheet, and no `load`.
const STYLE_BLOCKED: u32 = crate::ALREADY_STARTED;
const STYLE_PARSING: u32 = crate::NON_BLOCKING;

impl<'gc> Cx<'_, 'gc> {
    // --- Which elements have a sheet.

    /// Whether `node` is a `<style>`, HTML's or SVG's.
    pub fn is_style_element(&self, node: NodeRef<'gc>) -> bool {
        self.qualified_name(node).is_some_and(|name| {
            name.local() == names::local::STYLE
                && (name.namespace() == names::HTML_NAMESPACE
                    || name.namespace() == names::SVG_NAMESPACE)
        })
    }

    /// Whether `node` is an HTML `<link>`.
    pub fn is_link_element(&self, node: NodeRef<'gc>) -> bool {
        self.qualified_name(node) == Some(QualifiedName::html(names::local::LINK))
    }

    /// Whether `node` is a prolog `<?xml-stylesheet ...?>` processing
    /// instruction in an XML document (direct child of `Document` appearing
    /// before any root `Element`, per W3C Associating Style Sheets 1.0 §2).
    pub fn is_xml_stylesheet_pi(&self, node: NodeRef<'gc>) -> bool {
        if self.kind(node) != NodeKind::ProcessingInstruction {
            return false;
        }
        let Some(parent) = self.parent(node) else {
            return false;
        };
        if self.kind(parent) != NodeKind::Document || self.is_html_document(parent) {
            return false;
        }
        if !self
            .target(node)
            .is_some_and(|t| &*t.to_str() == "xml-stylesheet")
        {
            return false;
        }
        // Only PIs before the document element associate stylesheets.
        let mut prev = self.previous_sibling(node);
        while let Some(sib) = prev {
            if self.kind(sib) == NodeKind::Element {
                return false;
            }
            prev = self.previous_sibling(sib);
        }
        true
    }

    /// Parsed pseudo-attributes of a prolog `<?xml-stylesheet?>` PI if valid
    /// and targeting CSS.
    fn xml_stylesheet_pi(&self, node: NodeRef<'gc>) -> Option<XmlStylesheetPi> {
        if !self.is_xml_stylesheet_pi(node) {
            return None;
        }
        let data = self.data(node)?;
        parse_xml_stylesheet_pi(&data.to_str())
    }

    /// Whether `node` is an external stylesheet owner (`<link>` or a prolog
    /// `<?xml-stylesheet?>` processing instruction).
    pub fn is_external_stylesheet_owner(&self, node: NodeRef<'gc>) -> bool {
        self.is_link_element(node) || self.is_xml_stylesheet_pi(node)
    }

    /// Whether `node`'s `type` is CSS's: none, empty, or `text/css`
    /// (HTML ASCII case-insensitive match without trimming whitespace).
    fn is_css_type(&self, node: NodeRef<'gc>) -> bool {
        self.get_attribute(node, "type").is_none_or(|kind| {
            let kind = kind.to_str();
            kind.is_empty() || kind.eq_ignore_ascii_case("text/css")
        })
    }

    /// Whether `rel` (a `<link>`'s) has `keyword`, ASCII case-insensitively.
    fn link_rel_has(&self, node: NodeRef<'gc>, keyword: &str) -> bool {
        self.get_attribute(node, "rel").is_some_and(|rel| {
            rel.to_str()
                .split_ascii_whitespace()
                .any(|token| token.eq_ignore_ascii_case(keyword))
        })
    }

    /// The `href` of `node` if it is a `<link>` or prolog `<?xml-stylesheet?>`
    /// whose sheet is loaded: `rel` has `stylesheet` (an alternate one too,
    /// loaded but applied only if of the preferred set, as in Chrome), its
    /// `type` is CSS's, it isn't `disabled`, and `href` isn't empty.
    pub fn stylesheet_link_href(&self, node: NodeRef<'gc>) -> Option<String> {
        if self.kind(node) == NodeKind::ProcessingInstruction {
            return self.xml_stylesheet_pi(node).map(|pi| pi.href);
        }
        if !self.is_link_element(node)
            || !self.link_rel_has(node, "stylesheet")
            || !self.is_css_type(node)
            || self.get_attribute(node, "disabled").is_some()
        {
            return None;
        }
        self.get_attribute(node, "href")
            .map(|href| href.to_str().into_owned())
            .filter(|href| !href.trim().is_empty())
    }

    /// Whether `node` is an alternate stylesheet (`<link rel="alternate ...">`
    /// or `<?xml-stylesheet alternate="yes" ...?>`).
    pub fn is_alternate_stylesheet(&self, node: NodeRef<'gc>) -> bool {
        if self.kind(node) == NodeKind::ProcessingInstruction {
            return self.xml_stylesheet_pi(node).is_some_and(|pi| pi.alternate);
        }
        self.is_link_element(node) && self.link_rel_has(node, "alternate")
    }

    /// The stylesheet `title` of `<link>` or `<?xml-stylesheet?>` (none if
    /// absent or empty).
    pub fn stylesheet_title(&self, node: NodeRef<'gc>) -> Option<String> {
        if self.kind(node) == NodeKind::ProcessingInstruction {
            return self.xml_stylesheet_pi(node).and_then(|pi| pi.title);
        }
        self.get_attribute(node, "title")
            .map(|title| title.to_str().into_owned())
            .filter(|title| !title.is_empty())
    }

    /// The stylesheet `media` query string of `<link>` or `<?xml-stylesheet?>`.
    pub fn stylesheet_media(&self, node: NodeRef<'gc>) -> Option<String> {
        if self.kind(node) == NodeKind::ProcessingInstruction {
            return self
                .xml_stylesheet_pi(node)
                .map(|pi| pi.media)
                .filter(|media| !media.is_empty());
        }
        self.get_attribute(node, "media")
            .map(|media| media.to_str().into_owned())
    }

    /// Whether `node` has a sheet, or will once loaded: a `<style>` of
    /// CSS's `type`, a `<link>` of a sheet (`stylesheet_link_href`).
    pub fn owns_sheet(&self, node: NodeRef<'gc>) -> bool {
        (self.is_style_element(node) && self.is_css_type(node))
            || self.stylesheet_link_href(node).is_some()
    }

    // --- An element's sheet.

    /// `element`, a `<script>` or a `<style>` the parser made, has its start
    /// tag end on `line` of its document's markup, where its text starts
    /// (DevTools' `CSS` tells where a sheet's text is from it; a violation
    /// of its document's policies by its text, where that is).
    pub fn set_text_parser_line(&self, element: NodeRef<'gc>, line: u32) {
        self.element_data(element).parser_line.set(line);
    }

    /// `element`, which loads something (`<link>`, `<img>`, `<script>`,
    /// `<iframe>`), was made by its document's parser at `line` (1-based):
    /// where DevTools says the parser asked for its load (Blink's
    /// `FetchInitiatorInfo::position`).
    pub fn set_parser_load_line(&self, element: NodeRef<'gc>, line: u32) {
        self.element_data(element).load_line.set(line);
    }

    /// The line the parser made `element` at (`set_parser_load_line`),
    /// taken: its load's, once.
    pub fn take_parser_load_line(&self, element: NodeRef<'gc>) -> Option<u32> {
        let data = element
            .data
            .get(self.gc)?
            .downcast::<crate::style::ElementData>()?;
        Some(data.load_line.replace(0)).filter(|&line| line != 0)
    }

    /// The line `element`'s start tag ends on in its document's markup, if
    /// the parser made it (`set_text_parser_line`).
    pub fn text_parser_line(&self, element: NodeRef<'gc>) -> Option<u32> {
        let data = element
            .data
            .get(self.gc)?
            .downcast::<crate::style::ElementData>()?;
        Some(data.parser_line.get()).filter(|&line| line != 0)
    }

    /// `link`'s sheet loaded: `contents`, asked for at `href`, origin-clean
    /// or not (another origin's, not by CORS, isn't: script can't read its
    /// rules). The sheet it had before is no longer its; its tree scope's
    /// sheets are collected again, and what it imports is to be asked for.
    pub fn set_link_sheet(
        &self,
        link: NodeRef<'gc>,
        contents: Arc<StyleSheetContents>,
        href: &str,
        origin_clean: bool,
    ) {
        let imports = contents.has_pending_imports();
        if self.kind(link) == NodeKind::ProcessingInstruction {
            self.detach_pi_sheet(link);
            let sheet = self.new_style_sheet(
                self.document_of(link),
                contents,
                &self.owner_media(link),
                SheetSource::Loaded,
                Some(href),
                origin_clean,
            );
            sheet.owner.set(self.gc, Some(link));
            let doc = self.document_of(link);
            let data = self.ensure_document_data(doc);
            let list = match data.pi_sheets.get(self.gc) {
                Some(list) => list,
                None => {
                    let list = elise::HeapVector::new(self.gc, 1);
                    data.pi_sheets.set(self.gc, Some(list));
                    list
                }
            };
            list.push(self.gc, sheet);
            self.owner_sheet_changed(link);
            if imports {
                self.sheet_may_load(link);
            }
            return;
        }
        let data = self.element_data(link);
        if let Some(old) = data.sheet.get(self.gc) {
            old.owner.set(self.gc, None);
        }
        let sheet = self.new_style_sheet(
            self.document_of(link),
            contents,
            &self.owner_media(link),
            SheetSource::Loaded,
            Some(href),
            origin_clean,
        );
        self.own_sheet(link, sheet);
        self.owner_sheet_changed(link);
        self.set_imports_loading(link, false);
        if imports {
            self.sheet_may_load(link);
        }
    }

    fn pi_sheet(&self, pi: NodeRef<'gc>) -> Option<Gc<'gc, CssStyleSheet>> {
        let doc = self.document_of(pi);
        let list = self.document_data(doc)?.pi_sheets.get(self.gc)?;
        (0..list.len()).find_map(|i| {
            let sheet = list.get(self.gc, i)?;
            sheet
                .owner
                .get(self.gc)
                .is_some_and(|owner| Gc::ptr_eq(owner, pi))
                .then_some(sheet)
        })
    }

    fn detach_pi_sheet(&self, pi: NodeRef<'gc>) {
        let doc = self.document_of(pi);
        let Some(list) = self
            .document_data(doc)
            .and_then(|data| data.pi_sheets.get(self.gc))
        else {
            return;
        };
        let mut i = 0;
        while i < list.len() {
            if let Some(sheet) = list.get(self.gc, i)
                && sheet
                    .owner
                    .get(self.gc)
                    .is_some_and(|owner| Gc::ptr_eq(owner, pi))
            {
                sheet.owner.set(self.gc, None);
                list.remove(self.gc, i);
            } else {
                i = i.saturating_add(1);
            }
        }
    }

    /// `owner`'s `media` attribute or `<?xml-stylesheet media="..."?>` (none:
    /// the empty string).
    fn owner_media(&self, owner: NodeRef<'gc>) -> String {
        self.stylesheet_media(owner).unwrap_or_default()
    }

    /// `owner`'s sheet (LinkStyle's `sheet`): none if it isn't connected or
    /// of a sheet, or is a `<link>` / `<?xml-stylesheet?>` not loaded; the one
    /// it has if that is still its, else a new one.
    pub fn owner_sheet(&self, owner: NodeRef<'gc>) -> Option<Gc<'gc, CssStyleSheet>> {
        if self.kind(owner) == NodeKind::ProcessingInstruction {
            let current = self.pi_sheet(owner);
            if !self.is_connected(owner) || !self.owns_sheet(owner) {
                self.detach_pi_sheet(owner);
                return None;
            }
            return current;
        }
        let current = self
            .existing_element_data(owner)
            .and_then(|data| data.sheet.get(self.gc));
        if !self.is_connected(owner) || !self.owns_sheet(owner) {
            if let Some(sheet) = current {
                sheet.owner.set(self.gc, None);
            }
            return None;
        }
        if !self.is_style_element(owner) {
            // A `<link>`'s: as loaded; a new one of those contents once it
            // was taken out or wasn't of a sheet.
            let current = current?;
            if current.owner.get(self.gc).is_some() {
                return Some(current);
            }
            let loaded = self
                .sheet_loaded_contents(current)
                .expect("a <link>'s sheet is loaded");
            let sheet = self.new_style_sheet(
                self.document_of(owner),
                loaded.clone(),
                &self.owner_media(owner),
                SheetSource::Loaded,
                self.style_sheet_href(current),
                current.origin_clean.get(),
            );
            return Some(self.own_sheet(owner, sheet));
        }
        if owner.flags.get() & (STYLE_BLOCKED | STYLE_PARSING) != 0 {
            if let Some(sheet) = current {
                sheet.owner.set(self.gc, None);
            }
            return None;
        }
        match current {
            Some(current) if current.owner.get(self.gc).is_some() => Some(current),
            _ => Some(self.new_style_sheet_of(owner)),
        }
    }

    // --- A `<style>`'s text and its document's policies.

    /// `style`, a `<style>` its document's parser just made: it has no
    /// sheet, its document's policies aren't asked of it and nothing it
    /// imports is fetched till the parser is done with its text
    /// (`style_parsed`), as what it put in so far isn't all of it (Blink's
    /// `StyleElement::created_by_parser_`). Whether it waits.
    pub fn style_parsing_started(&self, style: NodeRef<'gc>) -> bool {
        if !self.is_style_element(style) {
            return false;
        }
        self.set_flag(style, STYLE_PARSING, true);
        true
    }

    /// `node`, an element its document's parser is done with: if a
    /// `<style>` that waited for it (`style_parsing_started`), asked of its
    /// document's policies now, and its sheet its tree scope's if it has
    /// one (HTML's "update a style block" as the parser pops it). Whether
    /// it was one.
    pub fn style_parsed(&self, node: NodeRef<'gc>) -> bool {
        if !self.is_style_element(node) || !self.flag(node, STYLE_PARSING) {
            return false;
        }
        self.set_flag(node, STYLE_PARSING, false);
        if self.is_connected(node) {
            self.style_block_updated(node);
            self.owner_sheet_changed(node);
        }
        true
    }

    /// HTML's "update a style block" for `style`: a `<style>` connected, its
    /// text or `type` changed while it is, or its parser done with it. Its
    /// text of CSS's type is asked of its document's policies
    /// (`csp_allows_inline`); refused, it has no sheet and an `error` event
    /// is queued at it (Blink's `StyleElement::CreateSheet`, then
    /// `NotifyLoadedSheetAndAllCriticalSubresources`; HTML has no event on
    /// this path, WPT's tests and Chrome do), each time. Before the text is
    /// shared with another `<style>`'s: what the policies refuse is never
    /// parsed. One with no `@import` has loaded; one that may have some is
    /// looked at as its host sends its sheets' requests, which is when it is
    /// parsed.
    #[cold]
    pub(crate) fn style_block_updated(&self, style: NodeRef<'gc>) {
        if self.flag(style, STYLE_PARSING) || !self.is_connected(style) {
            return;
        }
        let blocked = self.has_content_security_policies(self.document_of(style))
            && self.is_css_type(style)
            && !self.csp_allows_inline(
                style,
                site::csp::InlineType::Style,
                &self.child_text_content(style).to_str(),
                false,
            );
        self.set_flag(style, STYLE_BLOCKED, blocked);
        self.set_imports_loading(style, false);
        if blocked {
            self.queue_element_task(style, names::event::ERROR);
        } else if !self.is_css_type(style) || self.window_of(self.document_of(style)).is_none() {
            // Nothing to load, and no event.
        } else if self.element_data(style).load_due.get() || self.child_text_may_import(style) {
            self.set_imports_loading(style, true);
            self.sheet_may_load(style);
        } else {
            self.style_loaded(style);
        }
    }

    /// Whether `style`'s child text may have an `@import`
    /// (`css::may_have_imports`), its text nodes looked at in place. Asked at
    /// the first change of a `<style>`; at those after it, till its `load`
    /// fires, its host looks once for all of them: text that script puts in
    /// piece by piece would be read all over again at each.
    fn child_text_may_import(&self, style: NodeRef<'gc>) -> bool {
        let mut child = self.first_child(style);
        while let Some(at) = child {
            if self.kind(at) == NodeKind::Text
                && let Some(data) = self.text_data(at)
                && css::may_have_imports(&data.borrow().to_str())
            {
                return true;
            }
            child = self.next_sibling(at);
        }
        false
    }

    /// Whether `owner` is a `<style>` whose sheet, not made yet, will have
    /// no `@import`: it needn't be made, its text parsed, before style is to
    /// be computed, by when it may have changed again.
    pub(crate) fn style_waits_with_no_import(&self, owner: NodeRef<'gc>) -> bool {
        self.is_style_element(owner)
            && self.is_css_type(owner)
            && owner.flags.get() & (STYLE_BLOCKED | STYLE_PARSING) == 0
            && self
                .existing_element_data(owner)
                .and_then(|data| data.sheet.get(self.gc))
                .is_none_or(|sheet| sheet.owner.get(self.gc).is_none())
            && !self.child_text_may_import(owner)
    }

    /// `style`, a `<style>`, has its sheet with nothing more to load: its
    /// `load` is to fire, in one task with those of the other `<style>`s of
    /// its document that came since that was queued, once for each however
    /// often its text changed meanwhile (Blink posts a task for each). Not
    /// looked at here whether anyone listens: script often adds its listener
    /// once the `<style>` is in.
    pub(crate) fn style_loaded(&self, style: NodeRef<'gc>) {
        let document = self.document_of(style);
        let Some(window) = self.window_of(document) else {
            return;
        };
        if self.element_data(style).load_due.replace(true) {
            return;
        }
        let data = self.ensure_document_data(document);
        let list = match data.loaded_styles.get(self.gc) {
            Some(list) => list,
            None => {
                let list = HeapVector::new(self.gc, 1);
                data.loaded_styles.set(self.gc, Some(list));
                list
            }
        };
        if list.is_empty() {
            self.push_element_task(
                window,
                document,
                names::event::LOAD,
                crate::window::STYLE_LOADS,
                0,
            );
        }
        list.push(self.gc, style);
    }

    /// The `<style>`s of `document` whose `load` is to fire
    /// (`ElementTaskKind::StyleLoads`), taken: none if no listener was ever
    /// added that could hear one. SVG's get none (as in Blink).
    pub fn take_loaded_styles(&self, document: NodeRef<'gc>) -> Vec<NodeRef<'gc>> {
        let Some(list) = self
            .document_data(document)
            .and_then(|data| data.loaded_styles.get(self.gc))
        else {
            return Vec::new();
        };
        let mut styles: Vec<NodeRef<'gc>> = (0..list.len())
            .filter_map(|index| list.get(self.gc, index))
            .collect();
        list.clear(self.gc);
        for style in &styles {
            self.element_data(*style).load_due.set(false);
        }
        if !self.has_seen(crate::form::STYLE_LOAD_LISTENERS_SEEN) {
            return Vec::new();
        }
        styles.retain(|style| {
            self.qualified_name(*style) == Some(QualifiedName::html(names::local::STYLE))
        });
        styles
    }

    /// A `<style>`'s sheet of its child text: its first, or one after its
    /// last was no longer its.
    #[cold]
    fn new_style_sheet_of(&self, owner: NodeRef<'gc>) -> Gc<'gc, CssStyleSheet> {
        let document = self.document_of(owner);
        let text = self.child_text_content(owner);
        let sheet = self.new_style_sheet(
            document,
            self.style_text_contents(document, &text.to_str()),
            &self.owner_media(owner),
            SheetSource::Inline,
            None,
            true,
        );
        self.own_sheet(owner, sheet)
    }

    /// `sheet` is `owner`'s now.
    fn own_sheet(
        &self,
        owner: NodeRef<'gc>,
        sheet: Gc<'gc, CssStyleSheet>,
    ) -> Gc<'gc, CssStyleSheet> {
        sheet.owner.set(self.gc, Some(owner));
        self.element_data(owner).sheet.set(self.gc, Some(sheet));
        sheet
    }

    /// The contents of a `<style>` of `document` with `text`: those of one
    /// with that text already, if they are of its base URL now (and its
    /// URL, which DevTools names as asking for their `url()`s); else
    /// parsed against it.
    fn style_text_contents(&self, document: NodeRef<'gc>, text: &str) -> Arc<StyleSheetContents> {
        let url = self.document_base_url(document);
        let referrer = self
            .document_url(document)
            .map(|url| url.to_str().into_owned())
            .or_else(|| url.as_ref().map(url::Url::to_string))
            .map(|url| url.split('#').next().unwrap_or_default().to_owned());
        let data = self.ensure_document_data(document);
        let mut cache = data.sheet_texts.get().take().unwrap_or_default();
        let cached = cache
            .texts
            .get(text)
            .and_then(Weak::upgrade)
            .filter(|contents| {
                contents.base_url() == url.as_ref()
                    && contents.url_context().map(|context| &*context.referrer)
                        == referrer.as_deref()
            });
        let contents = cached.unwrap_or_else(|| {
            let context =
                url.map(|url| css::UrlContext::new(url, referrer.as_deref().unwrap_or("")));
            let contents = Arc::new(StyleSheetContents::parse(text, context));
            if cache.texts.len() >= cache.prune_at {
                cache
                    .texts
                    .retain(|_, contents| contents.strong_count() > 0);
                cache.prune_at = cache.texts.len().saturating_mul(2).max(16);
            }
            cache.texts.insert(text.into(), Arc::downgrade(&contents));
            contents
        });
        data.sheet_texts.get().set(Some(cache));
        contents
    }

    /// `owner` (an element of a sheet) taken out of its document: its sheet
    /// no longer its, a new one made if it is put back.
    pub(crate) fn sheet_owner_removed(&self, owner: NodeRef<'gc>) {
        if self.kind(owner) == NodeKind::ProcessingInstruction {
            self.detach_pi_sheet(owner);
            return;
        }
        if let Some(sheet) = self
            .existing_element_data(owner)
            .and_then(|data| data.sheet.get(self.gc))
        {
            sheet.owner.set(self.gc, None);
        }
    }

    /// `owner`'s children changed: a `<style>`'s sheet is no longer its,
    /// whatever its text is now (Blink's `StyleElement::ChildrenChanged`
    /// makes a new one). Every change of its text comes here (a child's
    /// data, a child put in or taken out, while connected; one not
    /// connected has none).
    #[cold]
    pub(crate) fn style_children_changed(&self, owner: NodeRef<'gc>) {
        if self.is_style_element(owner) {
            self.sheet_owner_removed(owner);
            self.style_block_updated(owner);
        }
    }

    /// `owner`'s `media` attribute is `media` now: its sheet's media, if it
    /// has one (Blink's `HTMLStyleElement::ParseAttribute`).
    pub(crate) fn sheet_owner_media_changed(&self, owner: NodeRef<'gc>, media: &str) {
        if let Some(sheet) = self
            .existing_element_data(owner)
            .and_then(|data| data.sheet.get(self.gc))
            .filter(|sheet| sheet.owner.get(self.gc).is_some())
        {
            self.set_style_sheet_media(sheet, media, Arc::new(MediaQueryList::parse(media)));
        }
    }

    /// `sheet`'s element (`ownerNode`), while it is its sheet: one with an
    /// owner is its sheet now (each place that makes another its, or none,
    /// takes the owner from the one before), unless it is no longer of a
    /// sheet, which `owner_sheet` finds.
    pub fn style_sheet_owner(&self, sheet: Gc<'gc, CssStyleSheet>) -> Option<NodeRef<'gc>> {
        let owner = sheet.owner.get(self.gc)?;
        self.owner_sheet(owner).map(|_| owner)
    }

    /// A `<link>`'s sheet's URL as it asked for it (`href`); none for any
    /// other.
    pub fn style_sheet_href(&self, sheet: Gc<'gc, CssStyleSheet>) -> Option<&'gc str> {
        sheet.into_ref().href.get().as_deref()
    }

    /// `sheet`'s `title`: its element's or `<?xml-stylesheet?>` PI's, while it
    /// is its sheet, if not empty.
    pub fn style_sheet_title(&self, sheet: Gc<'gc, CssStyleSheet>) -> Option<String> {
        let owner = self.style_sheet_owner(sheet)?;
        self.stylesheet_title(owner)
    }

    /// Whether `sheet` is a constructed one (CSSOM's constructed flag).
    pub fn style_sheet_is_constructed(&self, sheet: Gc<'gc, CssStyleSheet>) -> bool {
        matches!(sheet.into_ref().source.get(), SheetSource::Constructed)
    }

    /// Whether script may read `sheet`'s rules (CSSOM's origin-clean flag).
    pub fn style_sheet_origin_clean(&self, sheet: Gc<'gc, CssStyleSheet>) -> bool {
        sheet.origin_clean.get()
    }

    /// The sheets of the elements of `scope`'s tree (a document's or a
    /// shadow root's, not those in shadow trees in it), in tree order
    /// (`styleSheets`' items).
    pub fn owner_sheets_in(&self, scope: NodeRef<'gc>) -> Vec<Gc<'gc, CssStyleSheet>> {
        let mut sheets = Vec::new();
        let mut node = self.first_child(scope);
        while let Some(at) = node {
            if matches!(
                self.kind(at),
                NodeKind::Element | NodeKind::ProcessingInstruction
            ) && let Some(sheet) = self.owner_sheet(at)
            {
                sheets.push(sheet);
            }
            node = self.next_in_scope(at, scope);
        }
        sheets
    }

    /// The node after `node` in tree order, within `root`'s subtree.
    fn next_in_scope(&self, node: NodeRef<'gc>, root: NodeRef<'gc>) -> Option<NodeRef<'gc>> {
        if let Some(child) = self.first_child(node) {
            return Some(child);
        }
        let mut at = node;
        loop {
            if Gc::ptr_eq(at, root) {
                return None;
            }
            if let Some(next) = self.next_sibling(at) {
                return Some(next);
            }
            at = self.parent(at)?;
        }
    }

    // --- Rules.

    /// `rule`'s rule now.
    pub fn css_rule(&self, rule: Gc<'gc, CssRule>) -> Rule {
        let cell = rule.into_ref().rule.get();
        let taken = cell.take().expect("a rule's object has its rule");
        let copy = taken.clone();
        cell.set(Some(taken));
        copy
    }

    /// Where `parent`'s rules' objects are (none until asked for).
    fn rule_objects_member(&self, parent: RuleParent<'gc>) -> &'gc Member<HeapVector<CssRule>> {
        match parent {
            RuleParent::Sheet(sheet) => &sheet.into_ref().rules,
            RuleParent::Rule(rule) => &rule.into_ref().children,
        }
    }

    /// The rules `parent` has now.
    fn rules_of(&self, parent: RuleParent<'gc>) -> Vec<Rule> {
        match parent {
            RuleParent::Sheet(sheet) => self.style_sheet_contents(sheet).rules().to_vec(),
            RuleParent::Rule(rule) => self
                .css_rule(rule)
                .child_rules()
                .map(<[Rule]>::to_vec)
                .unwrap_or_default(),
        }
    }

    /// `parent`'s rules' objects, made (every one) at the first ask.
    fn rule_objects(&self, parent: RuleParent<'gc>) -> Gc<'gc, HeapVector<CssRule>> {
        let member = self.rule_objects_member(parent);
        if let Some(objects) = member.get(self.gc) {
            return objects;
        }
        let rules = self.rules_of(parent);
        let objects = HeapVector::new(self.gc, rules.len());
        for rule in rules {
            objects.push(self.gc, self.new_rule_object(parent, rule));
        }
        member.set(self.gc, Some(objects));
        objects
    }

    fn new_rule_object(&self, parent: RuleParent<'gc>, rule: Rule) -> Gc<'gc, CssRule> {
        let (sheet, parent) = match parent {
            RuleParent::Sheet(sheet) => (Some(sheet), None),
            RuleParent::Rule(parent) => (parent.sheet.get(self.gc), Some(parent)),
        };
        self.gc.alloc_in(
            &sites::OTHER,
            CssRuleInit {
                rule: External::new(Cell::new(Some(rule))),
                sheet,
                parent,
                children: None,
                list: None,
                style: None,
                media: None,
                imported: None,
                wrapper: (),
            },
        )
    }

    /// The object of `parent`'s rule at `index`, the same each time; none
    /// past the end.
    pub fn rule_at(&self, parent: RuleParent<'gc>, index: usize) -> Option<Gc<'gc, CssRule>> {
        // One a rule, in step with them.
        self.rule_objects(parent).get(self.gc, index)
    }

    /// How many rules `parent` has.
    pub fn rule_count(&self, parent: RuleParent<'gc>) -> usize {
        match parent {
            RuleParent::Sheet(sheet) => self.style_sheet_contents(sheet).rules().len(),
            RuleParent::Rule(rule) => self.css_rule(rule).child_rules().map_or(0, <[Rule]>::len),
        }
    }

    /// `parent`'s `cssRules`, the same each time.
    pub fn css_rule_list(&self, parent: RuleParent<'gc>) -> Gc<'gc, CssRuleList> {
        let member = match parent {
            RuleParent::Sheet(sheet) => &sheet.into_ref().rule_list,
            RuleParent::Rule(rule) => &rule.into_ref().list,
        };
        if let Some(list) = member.get(self.gc) {
            return list;
        }
        let (sheet, rule) = match parent {
            RuleParent::Sheet(sheet) => (Some(sheet), None),
            RuleParent::Rule(rule) => (None, Some(rule)),
        };
        let list = self.gc.alloc_in(
            &sites::OTHER,
            CssRuleListInit {
                sheet,
                rule,
                wrapper: (),
            },
        );
        member.set(self.gc, Some(list));
        list
    }

    /// Whose rules `list` shows.
    pub fn rule_list_parent(&self, list: Gc<'gc, CssRuleList>) -> RuleParent<'gc> {
        match (list.sheet.get(self.gc), list.rule.get(self.gc)) {
            (Some(sheet), _) => RuleParent::Sheet(sheet),
            (None, Some(rule)) => RuleParent::Rule(rule),
            (None, None) => unreachable!("a list is a sheet's or a rule's"),
        }
    }

    /// `parent`'s rules are `new` now, with a rule put in at `index`
    /// (CSSOM's "insert a CSS rule"): its object made if the others' are,
    /// and an `@import`'s sheet to be asked for.
    pub fn css_rule_inserted(&self, parent: RuleParent<'gc>, new: Rules, index: usize) {
        self.set_rules(parent, new);
        if let RuleParent::Sheet(sheet) = parent
            && self
                .style_sheet_contents(sheet)
                .rules()
                .get(index)
                .and_then(Rule::as_import)
                .is_some_and(|import| matches!(import.sheet, css::ImportedSheet::Pending))
            && let Some(owner) = self.outermost_owner(sheet)
        {
            self.sheet_may_load(owner);
        }
        let Some(objects) = self.rule_objects_member(parent).get(self.gc) else {
            return;
        };
        let rule = self.rules_of(parent).swap_remove(index);
        let made = self.new_rule_object(parent, rule);
        // The later ones moved along one, from the end.
        let len = objects.len();
        let Some(last) = len.checked_sub(1).filter(|&last| index <= last) else {
            objects.push(self.gc, made);
            return;
        };
        objects.push(
            self.gc,
            objects.get(self.gc, last).expect("below the length"),
        );
        for at in (index..last).rev() {
            let moved = objects.get(self.gc, at).expect("below the length");
            // `at` < `last` < `len`.
            objects.set(self.gc, at.saturating_add(1), moved);
        }
        objects.set(self.gc, index, made);
    }

    /// `parent`'s rules are `new` now, its rule at `index` taken out
    /// (CSSOM's "remove a CSS rule"): its object, if made, with no parent
    /// or sheet from then on.
    pub fn css_rule_deleted(&self, parent: RuleParent<'gc>, new: Rules, index: usize) {
        self.set_rules(parent, new);
        if let Some(objects) = self.rule_objects_member(parent).get(self.gc)
            && index < objects.len()
        {
            let removed = objects.remove(self.gc, index);
            self.rule_taken_out(removed);
        }
    }

    /// `rule` (an object) is no longer in its parent: it and the rules in
    /// it have no sheet. An `@import` keeps the one it imported, whose
    /// object takes its document and its URL from the sheet `rule` was in:
    /// made now, while it still is.
    fn rule_taken_out(&self, rule: Gc<'gc, CssRule>) {
        self.imported_sheet(rule);
        rule.parent.set(self.gc, None);
        self.rule_sheet_gone(rule);
    }

    fn rule_sheet_gone(&self, rule: Gc<'gc, CssRule>) {
        rule.sheet.set(self.gc, None);
        if let Some(children) = rule.children.get(self.gc) {
            for at in 0..children.len() {
                if let Some(child) = children.get(self.gc, at) {
                    self.rule_sheet_gone(child);
                }
            }
        }
    }

    /// `sheet`'s rules replaced whole (`replaceSync`): its rules' objects
    /// taken out, made again for the new rules when asked for.
    pub(crate) fn sheet_rules_replaced(&self, sheet: Gc<'gc, CssStyleSheet>) {
        if let Some(objects) = sheet.rules.get(self.gc) {
            for at in 0..objects.len() {
                if let Some(rule) = objects.get(self.gc, at) {
                    self.rule_taken_out(rule);
                }
            }
            sheet.rules.set(self.gc, None);
        }
    }

    /// `parent`'s rules are `new` now: a sheet's contents, or a rule's.
    fn set_rules(&self, parent: RuleParent<'gc>, new: Rules) {
        match (parent, new) {
            (RuleParent::Sheet(sheet), Rules::Sheet(contents)) => {
                self.set_style_sheet_rules(sheet, Arc::new(contents));
            }
            (RuleParent::Rule(rule), Rules::Rule(new)) => self.set_css_rule(rule, new),
            _ => unreachable!("a sheet's rules are contents, a rule's a rule"),
        }
    }

    /// `rule`'s kind.
    pub fn css_rule_kind(&self, rule: Gc<'gc, CssRule>) -> RuleKind {
        match self.css_rule(rule) {
            Rule::Style(_) => RuleKind::Style,
            Rule::NestedDeclarations(_) => RuleKind::NestedDeclarations,
            Rule::Import(_) => RuleKind::Import,
            Rule::Media(_) => RuleKind::Media,
            Rule::Supports(_) => RuleKind::Supports,
            Rule::Container(_) => RuleKind::Container,
            Rule::Scope(_) => RuleKind::Scope,
            Rule::LayerBlock(_) => RuleKind::LayerBlock,
            Rule::LayerStatement(_) => RuleKind::LayerStatement,
            Rule::Keyframes(_) => RuleKind::Keyframes,
            Rule::Keyframe(_) => RuleKind::Keyframe,
            Rule::FontFace(_) => RuleKind::FontFace,
            Rule::Property(_) => RuleKind::Property,
        }
    }

    /// `rule`'s rule is `new` now (an edit's, which `css` made): its group
    /// rule's too, up to its sheet's contents, which style sees at the
    /// next recalc. One taken out changes alone.
    pub fn set_css_rule(&self, rule: Gc<'gc, CssRule>, new: Rule) {
        let old = self.replace_rule_object(rule, new.clone());
        if let Some(parent) = rule.parent.get(self.gc) {
            if let Some(replaced) = self.css_rule(parent).replace_rule(&old, new) {
                self.set_css_rule(parent, replaced);
            }
        } else if let Some(sheet) = rule.sheet.get(self.gc)
            && let Some(contents) = self.style_sheet_contents(sheet).replace_rule(&old, new)
        {
            self.set_style_sheet_rules(sheet, Arc::new(contents));
        }
    }

    /// `rule`'s rule is `new` now in its object alone; the one it had.
    fn replace_rule_object(&self, rule: Gc<'gc, CssRule>, new: Rule) -> Rule {
        rule.into_ref()
            .rule
            .get()
            .replace(Some(new))
            .expect("a rule's object has its rule")
    }

    // --- Imported sheets.

    /// The element whose sheet `sheet` is, or, at any depth, is imported by:
    /// none if an `@import` on the way was taken out, or the outermost sheet
    /// is no element's any more.
    fn outermost_owner(&self, mut sheet: Gc<'gc, CssStyleSheet>) -> Option<NodeRef<'gc>> {
        while let Some(rule) = sheet.owner_rule.get(self.gc) {
            sheet = rule.sheet.get(self.gc)?;
        }
        self.style_sheet_owner(sheet)
    }

    /// `rule`'s `styleSheet`, the same each time: `None` if it isn't an
    /// `@import`, or its sheet hasn't come or won't.
    pub fn imported_sheet(&self, rule: Gc<'gc, CssRule>) -> Option<Gc<'gc, CssStyleSheet>> {
        let Rule::Import(import) = self.css_rule(rule) else {
            return None;
        };
        let contents = import.contents()?;
        if let Some(sheet) = rule.imported.get(self.gc) {
            return Some(sheet);
        }
        // Its rule taken out, it was made then (`rule_taken_out`).
        let parent = rule.sheet.get(self.gc)?;
        let href = self
            .style_sheet_contents(parent)
            .base_url()
            .and_then(|base| base.join(&import.prelude.href).ok());
        let sheet = self.new_style_sheet(
            self.style_sheet_document(parent),
            contents.clone(),
            "",
            SheetSource::Imported,
            href.as_ref().map(url::Url::as_str),
            contents
                .url_context()
                .is_none_or(|context| context.origin_clean),
        );
        sheet.owner_rule.set(self.gc, Some(rule));
        rule.imported.set(self.gc, Some(sheet));
        Some(sheet)
    }

    /// The object of the `@import` that imported `sheet` (`ownerRule`), if
    /// one did, taken out of its sheet since or not.
    pub fn style_sheet_owner_rule(
        &self,
        sheet: Gc<'gc, CssStyleSheet>,
    ) -> Option<Gc<'gc, CssRule>> {
        sheet.owner_rule.get(self.gc)
    }

    /// The contents of the sheet `rule` (an `@import`'s object) imported are
    /// `contents` now: the rule, and the sheet it is in, are others too. Not
    /// an edit of that sheet.
    pub(crate) fn imported_contents_changed(
        &self,
        rule: Gc<'gc, CssRule>,
        contents: Arc<StyleSheetContents>,
    ) {
        let Rule::Import(import) = self.css_rule(rule) else {
            unreachable!("an imported sheet's rule is an @import");
        };
        let new = Rule::Import(Arc::new(import.with_contents(contents)));
        let old = self.replace_rule_object(rule, new.clone());
        if let Some(sheet) = rule.sheet.get(self.gc)
            && let Some(contents) = self.style_sheet_contents(sheet).replace_rule(&old, new)
        {
            self.style_sheet_contents_changed(sheet, Arc::new(contents));
        }
    }

    /// The sheet of the `@import` at `place` is `imported` now: it came, or
    /// won't. `sheet` is the outermost one, an element's; the `@import` is
    /// one of its rules or, at any depth, of a sheet it imported. Whether it
    /// was still there. Objects made for the rules on the way take their new
    /// ones. Sheets of the same contents, whenever each gets it, are of the
    /// same after it (`css::ImportedSheets`).
    pub fn set_imported_sheet(
        &self,
        sheet: Gc<'gc, CssStyleSheet>,
        place: &css::ImportPlace,
        imported: &css::ImportedSheet,
    ) -> bool {
        // What a new sheet of a `<link>` starts from has it too, whatever
        // script made of the rules: put back, it needn't be fetched again.
        let document = self.style_sheet_document(sheet);
        let put = |contents| {
            self.with_imported_sheets(document, |sheets| sheets.put(contents, place, imported))
        };
        if let Some(loaded) = self.sheet_loaded_contents(sheet)
            && let Some(loaded) = put(loaded)
        {
            self.set_sheet_loaded_contents(sheet, loaded);
        }
        let Some(new) = put(self.style_sheet_contents(sheet)) else {
            return false;
        };
        self.sync_rule_objects(sheet.rules.get(self.gc), new.rules());
        self.style_sheet_contents_changed(sheet, new);
        true
    }

    /// `f` of what `document`'s sheets became as what they import came.
    pub(crate) fn with_imported_sheets<R>(
        &self,
        document: NodeRef<'gc>,
        f: impl FnOnce(&mut css::ImportedSheets) -> R,
    ) -> R {
        let data = self.ensure_document_data(document);
        let kept = data.imported_sheets.get();
        let mut sheets = kept.take().unwrap_or_default();
        let result = f(&mut sheets);
        kept.set(Some(sheets));
        result
    }

    /// The objects of a parent's rules, if made, take `rules`, those of them
    /// that are other ones than they have: as many, in the same order.
    fn sync_rule_objects(&self, objects: Option<Gc<'gc, HeapVector<CssRule>>>, rules: &[Rule]) {
        let Some(objects) = objects else {
            return;
        };
        for (at, rule) in rules.iter().enumerate() {
            if let Some(object) = objects.get(self.gc, at)
                && !self.css_rule(object).same(rule)
            {
                self.sync_rule_object(object, rule);
            }
        }
    }

    /// `object`'s rule is `rule` now, an edit's that didn't go through it:
    /// so too the objects of the rules in it, and of the sheet it imported.
    fn sync_rule_object(&self, object: Gc<'gc, CssRule>, rule: &Rule) {
        self.replace_rule_object(object, rule.clone());
        if let Some(children) = rule.child_rules() {
            self.sync_rule_objects(object.children.get(self.gc), children);
        }
        if let Some(sheet) = object.imported.get(self.gc)
            && let Some(contents) = rule.as_import().and_then(|import| import.contents())
        {
            self.sync_rule_objects(sheet.rules.get(self.gc), contents.rules());
            self.set_sheet_contents_object(sheet, contents.clone());
        }
    }

    /// `rule`'s parent sheet's owning document (walking out of enclosing group
    /// rules), or `None` if `rule` has been detached from its stylesheet.
    pub fn css_rule_document(&self, mut rule: Gc<'gc, CssRule>) -> Option<NodeRef<'gc>> {
        while let Some(parent) = rule.parent.get(self.gc) {
            rule = parent;
        }
        let sheet = rule.sheet.get(self.gc)?;
        Some(
            self.style_sheet_owner(sheet)
                .map_or_else(|| self.style_sheet_document(sheet), |o| self.document_of(o)),
        )
    }

    /// Replaces the `@font-face` rule identified by `Arc::ptr_eq(_, old)` with
    /// `new` inside `document`'s active stylesheets (including
    /// `adoptedStyleSheets`, grouping rules such as `@media`, `@supports`,
    /// and `@layer`, and the sheets they import), keeping materialized
    /// `CssRule` wrappers synchronized.
    pub fn replace_document_font_face_rule(
        &self,
        document: NodeRef<'gc>,
        old: &Arc<css::FontFaceRule>,
        new: &Arc<css::FontFaceRule>,
    ) -> bool {
        let mut sheets = self.owner_sheets_in(document);
        sheets.extend(self.adopted_style_sheets(document));
        for sheet in sheets {
            let contents = self.style_sheet_contents(sheet);
            let Some(updated) = replace_font_face_in_contents(contents, old, new) else {
                continue;
            };
            self.sync_rule_objects(sheet.rules.get(self.gc), updated.rules());
            self.set_style_sheet_rules(sheet, Arc::new(updated));
            return true;
        }
        false
    }

    /// `rule`'s group rule (`parentRule`).
    pub fn css_rule_parent(&self, rule: Gc<'gc, CssRule>) -> Option<Gc<'gc, CssRule>> {
        rule.parent.get(self.gc)
    }

    /// `rule`'s sheet (`parentStyleSheet`): none once it, or a group rule
    /// it is in, was taken out.
    pub fn css_rule_sheet(&self, rule: Gc<'gc, CssRule>) -> Option<Gc<'gc, CssStyleSheet>> {
        rule.sheet.get(self.gc)
    }

    /// `rule`'s `style` (a style rule's, a keyframe's), the same each time.
    pub fn css_rule_style(&self, rule: Gc<'gc, CssRule>) -> Gc<'gc, CssStyleDeclaration> {
        if let Some(style) = rule.style.get(self.gc) {
            return style;
        }
        let style = self.new_rule_style_declaration(rule);
        rule.style.set(self.gc, Some(style));
        style
    }

    pub(crate) fn css_rule_wrapper_edge(&self, rule: Gc<'gc, CssRule>) -> &'gc JsEdge {
        &rule.into_ref().wrapper
    }

    pub(crate) fn css_rule_list_wrapper_edge(&self, list: Gc<'gc, CssRuleList>) -> &'gc JsEdge {
        &list.into_ref().wrapper
    }

    // --- Media lists.

    /// `owner`'s `media`, the same each time: an imported sheet's is its
    /// `@import`'s.
    pub fn media_list(&self, owner: MediaOwner<'gc>) -> Gc<'gc, MediaList> {
        let owner = match owner {
            MediaOwner::Sheet(sheet) => sheet
                .owner_rule
                .get(self.gc)
                .map_or(owner, MediaOwner::Rule),
            MediaOwner::Rule(_) => owner,
        };
        let member = match owner {
            MediaOwner::Sheet(sheet) => &sheet.into_ref().media_list,
            MediaOwner::Rule(rule) => &rule.into_ref().media,
        };
        if let Some(list) = member.get(self.gc) {
            return list;
        }
        let (sheet, rule) = match owner {
            MediaOwner::Sheet(sheet) => (Some(sheet), None),
            MediaOwner::Rule(rule) => (None, Some(rule)),
        };
        let list = self.gc.alloc_in(
            &sites::OTHER,
            MediaListInit {
                sheet,
                rule,
                wrapper: (),
            },
        );
        member.set(self.gc, Some(list));
        list
    }

    /// Whose `media` `list` is.
    pub fn media_list_owner(&self, list: Gc<'gc, MediaList>) -> MediaOwner<'gc> {
        match (list.sheet.get(self.gc), list.rule.get(self.gc)) {
            (Some(sheet), _) => MediaOwner::Sheet(sheet),
            (None, Some(rule)) => MediaOwner::Rule(rule),
            (None, None) => unreachable!("a media list is a sheet's or a rule's"),
        }
    }

    pub(crate) fn media_list_wrapper_edge(&self, list: Gc<'gc, MediaList>) -> &'gc JsEdge {
        &list.into_ref().wrapper
    }

    // --- Sheet lists.

    /// `scope`'s (a document's or a shadow root's) `styleSheets`, the same
    /// each time.
    pub fn style_sheet_list(&self, scope: NodeRef<'gc>) -> Gc<'gc, StyleSheetList> {
        let member = match self.kind(scope) {
            NodeKind::Document => &self.ensure_document_data(scope).into_ref().style_sheets,
            _ => {
                &self
                    .shadow_data(scope)
                    .expect("a document or a shadow root")
                    .into_ref()
                    .style_sheets
            }
        };
        if let Some(list) = member.get(self.gc) {
            return list;
        }
        let list = self.gc.alloc_in(
            &sites::OTHER,
            StyleSheetListInit {
                scope: Some(scope),
                wrapper: (),
            },
        );
        member.set(self.gc, Some(list));
        list
    }

    /// `list`'s tree scope.
    pub fn style_sheet_list_scope(&self, list: Gc<'gc, StyleSheetList>) -> NodeRef<'gc> {
        list.scope.get(self.gc).expect("a list's scope")
    }

    pub(crate) fn style_sheet_list_wrapper_edge(
        &self,
        list: Gc<'gc, StyleSheetList>,
    ) -> &'gc JsEdge {
        &list.into_ref().wrapper
    }

    /// Registers a custom property via `CSS.registerProperty()` on `document`.
    /// Returns `false` if a JS registration with the same name already exists
    /// on this document (`InvalidModificationError`); otherwise inserts it,
    /// bumps `registered_properties_version`, marks document style dirty, and
    /// returns `true`.
    pub fn register_custom_property(
        &self,
        document: NodeRef<'gc>,
        registration: Arc<css::PropertyRegistration>,
    ) -> bool {
        let Some(data) = self.document_data(document) else {
            return false;
        };
        let mut slot = data.registered_properties.borrow_mut();
        let map = slot.get_or_insert_with(rustc_hash::FxHashMap::default);
        if map.contains_key(&registration.name) {
            return false;
        }
        map.insert(Arc::clone(&registration.name), registration);
        drop(slot);
        data.registered_properties_version.set(
            data.registered_properties_version
                .get()
                .checked_add(1)
                .expect("fewer than 2^64 registered property updates"),
        );
        self.tree_changed();
        self.mark_document_sheets_changed(document);
        true
    }

    /// Monotonic version of `document`'s JS `CSS.registerProperty()` table.
    pub fn registered_properties_version(&self, document: NodeRef<'gc>) -> u64 {
        self.document_data(document)
            .map_or(0, |data| data.registered_properties_version.get())
    }

    /// Whether `document` has any JS `CSS.registerProperty()` entries.
    pub fn has_registered_properties(&self, document: NodeRef<'gc>) -> bool {
        self.document_data(document)
            .is_some_and(|data| data.registered_properties.borrow().is_some())
    }

    /// Snapshot of all JS `CSS.registerProperty()` registrations on `document`
    /// (empty without allocation when none have been registered).
    pub fn registered_properties(
        &self,
        document: NodeRef<'gc>,
    ) -> Vec<Arc<css::PropertyRegistration>> {
        let Some(data) = self.document_data(document) else {
            return Vec::new();
        };
        let slot = data.registered_properties.borrow();
        let Some(map) = slot.as_ref() else {
            return Vec::new();
        };
        map.values().cloned().collect()
    }
}

fn replace_font_face_in_rule(
    rule: &Rule,
    old: &Arc<css::FontFaceRule>,
    new: &Arc<css::FontFaceRule>,
) -> Option<Rule> {
    if let Rule::FontFace(face) = rule {
        return Arc::ptr_eq(face, old).then(|| Rule::FontFace(Arc::clone(new)));
    }
    if let Rule::Import(import) = rule {
        let contents = replace_font_face_in_contents(import.contents()?, old, new)?;
        return Some(Rule::Import(Arc::new(
            import.with_contents(Arc::new(contents)),
        )));
    }
    let children = rule.child_rules()?;
    for child in children {
        if let Some(updated_child) = replace_font_face_in_rule(child, old, new) {
            return rule.replace_rule(child, updated_child);
        }
    }
    None
}

fn replace_font_face_in_contents(
    contents: &StyleSheetContents,
    old: &Arc<css::FontFaceRule>,
    new: &Arc<css::FontFaceRule>,
) -> Option<StyleSheetContents> {
    contents
        .rules()
        .iter()
        .find_map(|rule| contents.replace_rule(rule, replace_font_face_in_rule(rule, old, new)?))
}

/// Parsed pseudo-attributes of an `<?xml-stylesheet ...?>` processing
/// instruction targeting CSS (W3C Associating Style Sheets 1.0 §4).
struct XmlStylesheetPi {
    href: String,
    media: String,
    title: Option<String>,
    alternate: bool,
}

fn parse_xml_stylesheet_pi(data: &str) -> Option<XmlStylesheetPi> {
    let mut rest = data.trim_start_matches([' ', '\t', '\r', '\n']);
    let mut href: Option<String> = None;
    let mut ty: Option<String> = None;
    let mut media: Option<String> = None;
    let mut title: Option<String> = None;
    let mut alternate: Option<String> = None;
    let mut seen: Vec<&str> = Vec::new();
    let mut first = true;

    while !rest.is_empty() {
        if !first {
            if !rest
                .chars()
                .next()
                .is_some_and(|c| matches!(c, ' ' | '\t' | '\r' | '\n'))
            {
                return None;
            }
            rest = rest.trim_start_matches([' ', '\t', '\r', '\n']);
            if rest.is_empty() {
                break;
            }
        }
        first = false;
        let name_end = rest.find(['=', ' ', '\t', '\r', '\n'])?;
        let name = rest.get(..name_end)?;
        if name.is_empty() || seen.contains(&name) {
            return None;
        }
        seen.push(name);
        rest = rest
            .get(name_end..)?
            .trim_start_matches([' ', '\t', '\r', '\n'])
            .strip_prefix('=')?
            .trim_start_matches([' ', '\t', '\r', '\n']);
        let quote = rest.chars().next().filter(|&c| c == '"' || c == '\'')?;
        let after_quote = rest.get(1..)?;
        let close = after_quote.find(quote)?;
        let raw_val = after_quote.get(..close)?;
        let val = decode_pi_pseudo_attr(raw_val)?;
        match name {
            "href" => href = Some(val),
            "type" => ty = Some(val),
            "media" => media = Some(val),
            "title" => title = Some(val),
            "alternate" => alternate = Some(val),
            _ => {}
        }
        rest = after_quote.get(close.saturating_add(1)..)?;
    }

    let href = href.filter(|h| !h.trim().is_empty())?;
    if let Some(ty) = ty.as_deref() {
        let trimmed = ty.trim();
        if !trimmed.is_empty() {
            let parsed = site::mime::parse_mime_type(trimmed)?;
            if !parsed.essence.eq_ignore_ascii_case("text/css") {
                return None;
            }
        }
    }
    let is_alternate = match alternate.as_deref() {
        None | Some("no") => false,
        Some("yes") => true,
        Some(_) => return None,
    };
    let title = title.filter(|t| !t.is_empty());
    if is_alternate && title.is_none() {
        return None;
    }
    Some(XmlStylesheetPi {
        href,
        media: media.unwrap_or_default(),
        title,
        alternate: is_alternate,
    })
}

fn decode_pi_pseudo_attr(raw: &str) -> Option<String> {
    if !raw.contains('&') {
        return Some(raw.to_owned());
    }
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(amp) = rest.find('&') {
        out.push_str(rest.get(..amp)?);
        let after = rest.get(amp.saturating_add(1)..)?;
        let (body, tail) = after.split_once(';')?;
        match body {
            "amp" => out.push('&'),
            "lt" => out.push('<'),
            "gt" => out.push('>'),
            "quot" => out.push('"'),
            "apos" => out.push('\''),
            _ => {
                let num = body.strip_prefix('#')?;
                let cp = if let Some(hex) = num.strip_prefix('x') {
                    u32::from_str_radix(hex, 16).ok()?
                } else {
                    num.parse::<u32>().ok()?
                };
                out.push(char::from_u32(cp)?);
            }
        }
        rest = tail;
    }
    out.push_str(rest);
    Some(out)
}

#[cfg(test)]
mod tests {
    use crate::{Dom, QualName};

    #[test]
    fn style_and_link_type_rejects_surrounding_whitespace() {
        let mut dom = Dom::new();
        dom.mutate(|cx| {
            let doc = cx.create_document(true);
            let make_style = |ty: Option<&str>| {
                let el = cx.create_element(doc, QualName::html("style"));
                if let Some(ty) = ty {
                    cx.set_attribute(el, "type", ty);
                }
                el
            };
            assert!(cx.owns_sheet(make_style(None)));
            assert!(cx.owns_sheet(make_style(Some(""))));
            assert!(cx.owns_sheet(make_style(Some("text/css"))));
            assert!(cx.owns_sheet(make_style(Some("TEXT/CSS"))));
            assert!(!cx.owns_sheet(make_style(Some(" text/css "))));
            assert!(!cx.owns_sheet(make_style(Some("text/css "))));
            assert!(!cx.owns_sheet(make_style(Some(" text/css"))));

            let make_link = |ty: Option<&str>| {
                let el = cx.create_element(doc, QualName::html("link"));
                cx.set_attribute(el, "rel", "stylesheet");
                cx.set_attribute(el, "href", "/a.css");
                if let Some(ty) = ty {
                    cx.set_attribute(el, "type", ty);
                }
                el
            };
            assert!(cx.stylesheet_link_href(make_link(None)).is_some());
            assert!(
                cx.stylesheet_link_href(make_link(Some("TEXT/CSS")))
                    .is_some()
            );
            assert!(
                cx.stylesheet_link_href(make_link(Some(" text/css ")))
                    .is_none()
            );
        });
    }

    #[test]
    fn xml_stylesheet_pi_parsing_and_prolog_scoping() {
        let mut dom = Dom::new();
        dom.mutate(|cx| {
            let xml = cx.create_document(false);
            let pi = cx.create_processing_instruction(
                xml,
                "xml-stylesheet",
                "type=\"text/css\" href=\"a.css?x=1&amp;y=2\" media=\"screen\" title=\"main\"",
            );
            cx.insert(xml, pi, None);
            let root = cx.create_element(xml, QualName::local("root"));
            cx.insert(xml, root, None);
            let late_pi = cx.create_processing_instruction(
                xml,
                "xml-stylesheet",
                "type=\"text/css\" href=\"late.css\"",
            );
            cx.insert(xml, late_pi, None);
            let xsl_pi = cx.create_processing_instruction(
                xml,
                "xml-stylesheet",
                "type=\"text/xsl\" href=\"style.xsl\"",
            );
            cx.insert(xml, xsl_pi, Some(root));

            assert_eq!(
                cx.stylesheet_link_href(pi).as_deref(),
                Some("a.css?x=1&y=2")
            );
            assert_eq!(cx.stylesheet_media(pi).as_deref(), Some("screen"));
            assert_eq!(cx.stylesheet_title(pi).as_deref(), Some("main"));
            assert!(!cx.is_alternate_stylesheet(pi));
            assert!(cx.stylesheet_link_href(late_pi).is_none());
            assert!(cx.stylesheet_link_href(xsl_pi).is_none());

            // Alternate requires non-empty title.
            let alt_bad = cx.create_processing_instruction(
                xml,
                "xml-stylesheet",
                "href=\"alt.css\" alternate=\"yes\"",
            );
            cx.insert(xml, alt_bad, Some(root));
            assert!(cx.stylesheet_link_href(alt_bad).is_none());

            let alt_ok = cx.create_processing_instruction(
                xml,
                "xml-stylesheet",
                "href=\"alt.css\" alternate=\"yes\" title=\"Alt\"",
            );
            cx.insert(xml, alt_ok, Some(root));
            assert_eq!(cx.stylesheet_link_href(alt_ok).as_deref(), Some("alt.css"));
            assert!(cx.is_alternate_stylesheet(alt_ok));

            // HTML document ignores xml-stylesheet PI.
            let html = cx.create_document(true);
            let html_pi = cx.create_processing_instruction(
                html,
                "xml-stylesheet",
                "type=\"text/css\" href=\"h.css\"",
            );
            cx.insert(html, html_pi, None);
            assert!(cx.stylesheet_link_href(html_pi).is_none());
        });
    }
}
