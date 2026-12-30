//! Strict streaming XML 1.0 (Fifth Edition) + Namespaces in XML 1.0 parser
//! (Blink's `core/xml/parser`, `XMLDocumentParser`).
//!
//! Pure safe Rust, iterative (no recursion over element depth), supporting:
//! - Chunked streaming navigation (`XmlParser::push` / `resume` / `finish`)
//!   pausing on HTML and SVG `</script>` / `<script/>` end tags.
//! - Synchronous whole-document parsing for `DOMParser`, `XHR.responseXML`,
//!   and `SVGImage`.
//! - Synchronous fragment parsing with inherited in-scope namespaces for XML
//!   `innerHTML`, `outerHTML`, `insertAdjacentHTML`, and
//!   `Range.createContextualFragment`.
//! - True `CDATASection`, `ProcessingInstruction`, and `DocumentType` nodes.
//! - Bounded DOCTYPE internal general entity expansion (Billion Laughs safe)
//!   and HTML §13.3 XHTML/MathML named character references.

use std::collections::HashSet;

use dom::{Cx, Dom, NodeKind, NodeRef, NodeRoot, QualName, ScriptFlags};

use super::char_class::{
    is_enc_name, is_ncname, is_pubid_char, is_version_num, is_xml_char, is_xml_name,
    is_xml_whitespace,
};
use super::entities::{
    EntityTable, MAX_ENTITY_DEPTH, ResolvedEntity, decode_char_ref, expand_attribute_value,
    expand_entity_decl_value, is_xhtml_entity_public_id,
};
use super::namespace::{InScopeNamespaces, NamespaceStack, RawAttr, ResolvedStartTag};
use crate::parser::{ParserHost, SinkHandle};

const HTML_NS: &str = "http://www.w3.org/1999/xhtml";
const SVG_NS: &str = "http://www.w3.org/2000/svg";

/// Upper bound on nested XML elements to guard against pathological inputs.
const MAX_ELEMENT_DEPTH: usize = 4096;

/// Buffer compaction threshold once `pos` advances past consumed input.
const COMPACT_THRESHOLD: usize = 4096;

/// Fatal XML 1.0 / Namespaces 1.0 well-formedness error with 1-based location.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XmlParseError {
    pub line: u32,
    pub column: u32,
    pub message: String,
}

impl std::fmt::Display for XmlParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "error on line {} at column {}: {}",
            self.line, self.column, self.message
        )
    }
}

/// Outcome of a single [`XmlParser::resume`] or [`XmlParser::finish`] step.
pub enum XmlParserState {
    /// Waiting for more input chunks (`push`) or end-of-stream (`finish`).
    NeedsInput,
    /// Stopped right after closing an HTML or SVG `<script>` element so the
    /// loader can prepare and execute it before continuing.
    Script { element: SinkHandle, line: u64 },
    /// Stopped permanently at the first XML 1.0 / Namespaces 1.0 fatal error.
    Error(XmlParseError),
    /// Reached end-of-stream cleanly with a complete, well-formed XML document.
    Finished,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ParseMode {
    Document,
    Fragment,
}

struct OpenElement<Handle> {
    raw_qname: String,
    handle: Handle,
    is_script: bool,
    start_line: u64,
}

struct EntityFrame {
    name: String,
    text: String,
    pos: usize,
    entry_depth: usize,
}

/// Callback interface driving DOM mutations from [`XmlCore`].
trait XmlTreeBuilder {
    type Handle: Clone;

    fn root_parent(&self) -> Self::Handle;
    fn create_doctype(&mut self, name: &str, public_id: &str, system_id: &str);
    fn create_comment(&mut self, parent: &Self::Handle, text: &str);
    fn create_pi(&mut self, parent: &Self::Handle, target: &str, data: &str, line: u32);
    fn create_cdata(&mut self, parent: &Self::Handle, text: &str) -> Self::Handle;
    fn append_cdata(&mut self, cdata: &Self::Handle, text: &str);
    fn append_text(&mut self, parent: &Self::Handle, text: &str);
    fn create_and_insert_element(
        &mut self,
        parent: &Self::Handle,
        tag: &ResolvedStartTag,
        is_script: bool,
        line: u32,
    ) -> Self::Handle;
    fn finish_element(&mut self, element: &Self::Handle);
}

enum Step<Handle> {
    Continue,
    NeedMoreInput,
    Script { element: Handle, line: u64 },
    Done,
}

/// Core streaming XML 1.0 + Namespaces 1.0 state machine shared by streaming
/// navigation (`XmlParser`) and synchronous callers (`DOMParser`, `XHR`,
/// `SVGImage`, XML fragments).
struct XmlCore<Handle> {
    mode: ParseMode,
    scripting_enabled: bool,
    buf: String,
    pos: usize,
    pending_cr: bool,
    bom_checked: bool,
    at_start: bool,
    eof: bool,
    line: u32,
    column: u32,
    seen_doctype: bool,
    seen_root: bool,
    entities: EntityTable,
    external_entities: HashSet<String>,
    namespaces: NamespaceStack,
    entity_stack: Vec<EntityFrame>,
    open_elements: Vec<OpenElement<Handle>>,
    /// Coalesced text accumulated across consecutive text slices, character
    /// references, and entity expansions under the current parent, flushed
    /// before any markup node or parser pause/completion to keep DOM text
    /// insertion O(N) instead of O(N^2) on `DomString` (`Rc<str>`).
    pending_text: String,
    active_cdata: Option<Handle>,
    fatal_error: Option<XmlParseError>,
}

impl<Handle: Clone> XmlCore<Handle> {
    fn new_document(scripting_enabled: bool) -> Self {
        Self {
            mode: ParseMode::Document,
            scripting_enabled,
            buf: String::new(),
            pos: 0,
            pending_cr: false,
            bom_checked: false,
            at_start: true,
            eof: false,
            line: 1,
            column: 1,
            seen_doctype: false,
            seen_root: false,
            entities: EntityTable::default(),
            external_entities: HashSet::new(),
            namespaces: NamespaceStack::new(),
            entity_stack: Vec::new(),
            open_elements: Vec::new(),
            pending_text: String::new(),
            active_cdata: None,
            fatal_error: None,
        }
    }

    fn new_fragment(in_scope: &InScopeNamespaces) -> Self {
        Self {
            mode: ParseMode::Fragment,
            scripting_enabled: false,
            buf: String::new(),
            pos: 0,
            pending_cr: false,
            bom_checked: true,
            at_start: false,
            eof: false,
            line: 1,
            column: 1,
            seen_doctype: false,
            seen_root: true,
            entities: EntityTable::default(),
            external_entities: HashSet::new(),
            namespaces: NamespaceStack::from_in_scope(in_scope),
            entity_stack: Vec::new(),
            open_elements: Vec::new(),
            pending_text: String::new(),
            active_cdata: None,
            fatal_error: None,
        }
    }

    /// Appends `chunk` to the internal buffer with XML 1.0 §2.11 incremental
    /// line-ending normalization (`\r\n` and `\r` → `\n`).
    fn push(&mut self, chunk: &str) {
        if self.fatal_error.is_some() || chunk.is_empty() {
            return;
        }
        let mut rest = chunk;
        if self.pending_cr {
            self.pending_cr = false;
            if let Some(after_lf) = rest.strip_prefix('\n') {
                rest = after_lf;
            }
        }
        if !rest.contains('\r') {
            self.buf.push_str(rest);
            return;
        }
        self.buf.reserve(rest.len());
        let mut chars = rest.chars().peekable();
        while let Some(c) = chars.next() {
            if c == '\r' {
                self.buf.push('\n');
                match chars.peek() {
                    Some(&'\n') => {
                        let _ = chars.next();
                    }
                    None => {
                        self.pending_cr = true;
                    }
                    _ => {}
                }
            } else {
                self.buf.push(c);
            }
        }
    }

    fn err(&mut self, msg: impl Into<String>) -> XmlParseError {
        let error = XmlParseError {
            line: self.line,
            column: self.column,
            message: msg.into(),
        };
        self.fatal_error = Some(error.clone());
        error
    }

    fn advance_location(&mut self, consumed: &str) {
        for ch in consumed.chars() {
            if ch == '\n' {
                self.line = self.line.saturating_add(1);
                self.column = 1;
            } else {
                self.column = self.column.saturating_add(1);
            }
        }
    }

    fn consume_doc(&mut self, bytes: usize) {
        let end = self.pos.saturating_add(bytes).min(self.buf.len());
        if let Some(slice) = self.buf.get(self.pos..end) {
            let mut line = self.line;
            let mut col = self.column;
            for ch in slice.chars() {
                if ch == '\n' {
                    line = line.saturating_add(1);
                    col = 1;
                } else {
                    col = col.saturating_add(1);
                }
            }
            self.line = line;
            self.column = col;
        }
        self.pos = end;
        if self.pos == self.buf.len() {
            self.buf.clear();
            self.pos = 0;
        } else if self.pos >= COMPACT_THRESHOLD {
            self.buf.drain(..self.pos);
            self.pos = 0;
        }
    }

    fn current_parent(&self, builder: &impl XmlTreeBuilder<Handle = Handle>) -> Handle {
        self.open_elements
            .last()
            .map_or_else(|| builder.root_parent(), |open| open.handle.clone())
    }

    fn flush_pending_text<B: XmlTreeBuilder<Handle = Handle>>(&mut self, builder: &mut B) {
        if !self.pending_text.is_empty() {
            let parent = self.current_parent(builder);
            builder.append_text(&parent, &self.pending_text);
            self.pending_text.clear();
        }
    }

    fn run<B: XmlTreeBuilder<Handle = Handle>>(
        &mut self,
        builder: &mut B,
    ) -> Result<Step<Handle>, XmlParseError> {
        if let Some(err) = self.fatal_error.clone() {
            return Err(err);
        }
        loop {
            match self.step_once(builder)? {
                Step::Continue => {}
                other => {
                    self.flush_pending_text(builder);
                    return Ok(other);
                }
            }
        }
    }

    fn step_once<B: XmlTreeBuilder<Handle = Handle>>(
        &mut self,
        builder: &mut B,
    ) -> Result<Step<Handle>, XmlParseError> {
        // 1. Drain active internal general entity frames first (always complete
        //    strings, so EOF is true for them and document line/column stay
        //    pinned at the `&entity;` call site).
        if !self.entity_stack.is_empty() {
            return self.step_entity_frame(builder);
        }

        // 2. Strip a single optional leading UTF-8 BOM in document mode.
        if !self.bom_checked {
            let rem = self.buf.get(self.pos..).unwrap_or("");
            if rem.is_empty() {
                if self.eof {
                    self.bom_checked = true;
                } else {
                    return Ok(Step::NeedMoreInput);
                }
            } else {
                self.bom_checked = true;
                if rem.starts_with('\u{FEFF}') {
                    self.pos = self.pos.saturating_add('\u{FEFF}'.len_utf8());
                }
            }
        }

        // 3. Handle optional XML declaration at the very beginning of document.
        if self.at_start {
            let rem = self.buf.get(self.pos..).unwrap_or("");
            if rem.is_empty() {
                if self.eof {
                    self.at_start = false;
                } else {
                    return Ok(Step::NeedMoreInput);
                }
            } else if !self.eof && rem.len() < 6 && "<?xml".starts_with(rem) {
                return Ok(Step::NeedMoreInput);
            } else if !self.eof && rem == "<?xml" {
                // Need the 6th byte to distinguish `<?xml ` from `<?xml-stylesheet`.
                return Ok(Step::NeedMoreInput);
            } else if let Some(after) = rem.strip_prefix("<?xml")
                && after
                    .chars()
                    .next()
                    .is_none_or(|c| is_xml_whitespace(c) || c == '?')
            {
                let Some(end_offset) = after.find("?>") else {
                    if self.eof {
                        return Err(self.err("Unterminated XML declaration"));
                    }
                    return Ok(Step::NeedMoreInput);
                };
                let decl_body = after.get(..end_offset).unwrap_or("").to_owned();
                let consumed = 5usize.saturating_add(end_offset).saturating_add(2);
                validate_xml_declaration(&decl_body).map_err(|msg| self.err(msg))?;
                self.consume_doc(consumed);
                self.at_start = false;
                return Ok(Step::Continue);
            } else {
                self.at_start = false;
            }
        }

        // 4. Continue an in-progress streaming CDATA section if open.
        if let Some(cdata_handle) = self.active_cdata.clone() {
            return self.step_active_cdata(builder, &cdata_handle);
        }

        let rem = self.buf.get(self.pos..).unwrap_or("");
        if rem.is_empty() {
            if self.eof {
                return self.finish_check();
            }
            return Ok(Step::NeedMoreInput);
        }

        if rem.starts_with('<') {
            self.step_markup(builder, false)
        } else {
            self.step_text(false)
        }
    }

    fn finish_check(&mut self) -> Result<Step<Handle>, XmlParseError> {
        if let Some(open) = self.open_elements.last() {
            let name = open.raw_qname.clone();
            return Err(self.err(format!("Premature end of data in tag {name}")));
        }
        if self.mode == ParseMode::Document && !self.seen_root {
            return Err(self.err("Document is empty"));
        }
        Ok(Step::Done)
    }

    fn step_entity_frame<B: XmlTreeBuilder<Handle = Handle>>(
        &mut self,
        builder: &mut B,
    ) -> Result<Step<Handle>, XmlParseError> {
        let Some(frame) = self.entity_stack.last() else {
            return Ok(Step::Continue);
        };
        if frame.pos >= frame.text.len() {
            let expected_depth = frame.entry_depth;
            let name = frame.name.clone();
            self.entity_stack.pop();
            if self.open_elements.len() != expected_depth {
                return Err(self.err(format!(
                    "Entity '{name}' replacement text is not well-balanced"
                )));
            }
            return Ok(Step::Continue);
        }
        let is_markup = frame
            .text
            .get(frame.pos..)
            .is_some_and(|s| s.starts_with('<'));
        if is_markup {
            self.step_markup(builder, true)
        } else {
            self.step_text(true)
        }
    }

    fn active_slice(&self, from_entity: bool) -> &str {
        if from_entity {
            self.entity_stack
                .last()
                .and_then(|f| f.text.get(f.pos..))
                .unwrap_or("")
        } else {
            self.buf.get(self.pos..).unwrap_or("")
        }
    }

    fn consume_active(&mut self, from_entity: bool, bytes: usize) {
        if from_entity {
            if let Some(frame) = self.entity_stack.last_mut() {
                frame.pos = frame.pos.saturating_add(bytes).min(frame.text.len());
            }
        } else {
            self.consume_doc(bytes);
        }
    }

    fn step_active_cdata<B: XmlTreeBuilder<Handle = Handle>>(
        &mut self,
        builder: &mut B,
        cdata_handle: &Handle,
    ) -> Result<Step<Handle>, XmlParseError> {
        let rem = self.buf.get(self.pos..).unwrap_or("");
        if let Some(end_idx) = rem.find("]]>") {
            let body = rem.get(..end_idx).unwrap_or("").to_owned();
            if body.chars().any(|c| !is_xml_char(c)) {
                return Err(self.err("Invalid XML character in CDATA section"));
            }
            if !body.is_empty() {
                builder.append_cdata(cdata_handle, &body);
            }
            self.consume_doc(end_idx.saturating_add(3));
            self.active_cdata = None;
            return Ok(Step::Continue);
        }
        if self.eof {
            return Err(self.err("Unterminated CDATA section"));
        }
        // Flush safe prefix leaving at most the last 2 bytes in case `]]>` straddles chunks.
        let safe_end = safe_flush_prefix(rem, 2);
        if safe_end > 0 {
            let chunk = rem.get(..safe_end).unwrap_or("").to_owned();
            if chunk.chars().any(|c| !is_xml_char(c)) {
                return Err(self.err("Invalid XML character in CDATA section"));
            }
            builder.append_cdata(cdata_handle, &chunk);
            self.consume_doc(safe_end);
        }
        Ok(Step::NeedMoreInput)
    }

    fn step_text(&mut self, from_entity: bool) -> Result<Step<Handle>, XmlParseError> {
        let is_eof = from_entity || self.eof;
        let rem = self.active_slice(from_entity);
        let in_element = !self.open_elements.is_empty();
        let allow_content = in_element || self.mode == ParseMode::Fragment;

        // Scan up to the first `<` or `&`.
        let next_special = rem.find(['<', '&']);

        if !allow_content {
            // Outside root element in document mode: only XML whitespace allowed.
            let text_end = next_special.unwrap_or(rem.len());
            let slice = rem.get(..text_end).unwrap_or("");
            for ch in slice.chars() {
                if !is_xml_whitespace(ch) {
                    if !is_xml_char(ch) {
                        return Err(self.err("Invalid XML character"));
                    }
                    return Err(self.err("Extra content outside root element"));
                }
            }
            if text_end > 0 {
                self.consume_active(from_entity, text_end);
                return Ok(Step::Continue);
            }
            // Must be starting with `&` outside root element.
            return Err(self.err("Reference not allowed outside root element"));
        }

        // Inside an element (or top-level fragment).
        if let Some(0) = next_special {
            // Starts with `&`: parse character or entity reference.
            return self.step_reference(from_entity);
        }

        let end = match next_special {
            Some(pos) => pos,
            None if is_eof => rem.len(),
            None => {
                // Stream safe text prefix, keeping at most 2 trailing bytes in
                // case `]]>` straddles chunks.
                let safe = safe_flush_prefix(rem, 2);
                if safe == 0 {
                    return Ok(Step::NeedMoreInput);
                }
                safe
            }
        };

        let rem = if from_entity {
            self.entity_stack
                .last()
                .and_then(|f| f.text.get(f.pos..))
                .unwrap_or("")
        } else {
            self.buf.get(self.pos..).unwrap_or("")
        };
        let slice = rem.get(..end).unwrap_or("");
        if let Some(bad_idx) = slice.find("]]>") {
            if !from_entity {
                let prefix = slice.get(..bad_idx).unwrap_or("").to_owned();
                self.advance_location(&prefix);
            }
            return Err(self.err("Sequence ']]>' not allowed in content"));
        }
        if slice.chars().any(|c| !is_xml_char(c)) {
            return Err(self.err("Invalid XML character in text content"));
        }
        if !slice.is_empty() {
            self.pending_text.push_str(slice);
            self.consume_active(from_entity, end);
        }
        Ok(Step::Continue)
    }

    fn step_reference(&mut self, from_entity: bool) -> Result<Step<Handle>, XmlParseError> {
        let is_eof = from_entity || self.eof;
        let rem = self.active_slice(from_entity);
        debug_assert!(rem.starts_with('&'));

        let after_amp = rem.get(1..).unwrap_or("");
        let Some(semi) = after_amp.find(';') else {
            // If we already see an invalid delimiter (like whitespace or `<`),
            // fail immediately rather than waiting for EOF.
            if after_amp.contains(['<', '&', ' ', '\t', '\n', '\r']) || is_eof {
                return Err(self.err("Unterminated entity or character reference"));
            }
            return Ok(Step::NeedMoreInput);
        };
        let body = after_amp.get(..semi).unwrap_or("").to_owned();
        let consumed = 1usize.saturating_add(semi).saturating_add(1);

        if body.starts_with('#') {
            let ch =
                decode_char_ref(&body).ok_or_else(|| self.err("Invalid character reference"))?;
            self.pending_text.push(ch);
            self.consume_active(from_entity, consumed);
            return Ok(Step::Continue);
        }

        if !is_xml_name(&body) {
            return Err(self.err("Invalid entity reference name"));
        }

        if let Some(resolved) = self.entities.lookup(&body) {
            match resolved {
                ResolvedEntity::Literal(lit) => {
                    self.pending_text.push_str(lit);
                    self.consume_active(from_entity, consumed);
                    return Ok(Step::Continue);
                }
                ResolvedEntity::Internal(replacement) => {
                    if self.entity_stack.len() >= MAX_ENTITY_DEPTH {
                        return Err(self.err("Entity expansion exceeded maximum depth"));
                    }
                    if self.entity_stack.iter().any(|frame| frame.name == body) {
                        return Err(self.err("Circular entity reference"));
                    }
                    let text = replacement.to_owned();
                    if !self.entities.charge_growth(text.len()) {
                        return Err(self.err("Entity expansion exceeded size limit"));
                    }
                    self.consume_active(from_entity, consumed);
                    self.entity_stack.push(EntityFrame {
                        name: body,
                        text,
                        pos: 0,
                        entry_depth: self.open_elements.len(),
                    });
                    return Ok(Step::Continue);
                }
            }
        }

        if self.external_entities.contains(&body) {
            // Non-validating XML processor: declared external general entity
            // is skipped without fetching external resources (libxml2 / Chrome).
            self.consume_active(from_entity, consumed);
            return Ok(Step::Continue);
        }

        Err(self.err(format!("Entity '{body}' not defined")))
    }

    fn step_markup<B: XmlTreeBuilder<Handle = Handle>>(
        &mut self,
        builder: &mut B,
        from_entity: bool,
    ) -> Result<Step<Handle>, XmlParseError> {
        self.flush_pending_text(builder);
        let is_eof = from_entity || self.eof;
        let rem = self.active_slice(from_entity);
        debug_assert!(rem.starts_with('<'));

        // Need at least 2 bytes to dispatch (`</`, `<?`, `<!`, `<Name`).
        if rem.len() < 2 {
            if is_eof {
                return Err(self.err("Unexpected '<' at end of document"));
            }
            return Ok(Step::NeedMoreInput);
        }

        if rem.starts_with("</") {
            return self.step_end_tag(builder, from_entity);
        }
        if rem.starts_with("<?") {
            return self.step_pi(builder, from_entity);
        }
        if rem.starts_with("<!") {
            // Disambiguate `<!--`, `<![CDATA[`, `<!DOCTYPE`.
            if rem.starts_with("<!--") {
                return self.step_comment(builder, from_entity);
            }
            if rem.starts_with("<![CDATA[") {
                return self.step_cdata_start(builder, from_entity);
            }
            if rem.starts_with("<!DOCTYPE") {
                return self.step_doctype(builder, from_entity);
            }
            // Could still be an incomplete prefix of one of the three when streaming.
            if !is_eof
                && ("<!--".starts_with(rem)
                    || "<![CDATA[".starts_with(rem)
                    || "<!DOCTYPE".starts_with(rem))
            {
                return Ok(Step::NeedMoreInput);
            }
            return Err(self.err("Invalid '<!' markup declaration"));
        }

        self.step_start_tag(builder, from_entity)
    }

    fn step_comment<B: XmlTreeBuilder<Handle = Handle>>(
        &mut self,
        builder: &mut B,
        from_entity: bool,
    ) -> Result<Step<Handle>, XmlParseError> {
        let is_eof = from_entity || self.eof;
        let rem = self.active_slice(from_entity);
        let after = rem.get(4..).unwrap_or("");
        let Some(end) = after.find("-->") else {
            if is_eof {
                return Err(self.err("Unterminated comment"));
            }
            return Ok(Step::NeedMoreInput);
        };
        let body = after.get(..end).unwrap_or("").to_owned();
        if body.contains("--") || body.ends_with('-') {
            return Err(self.err("Double hyphen '--' not permitted within comment"));
        }
        if body.chars().any(|c| !is_xml_char(c)) {
            return Err(self.err("Invalid XML character in comment"));
        }
        let parent = self.current_parent(builder);
        builder.create_comment(&parent, &body);
        self.consume_active(from_entity, 4usize.saturating_add(end).saturating_add(3));
        Ok(Step::Continue)
    }

    fn step_pi<B: XmlTreeBuilder<Handle = Handle>>(
        &mut self,
        builder: &mut B,
        from_entity: bool,
    ) -> Result<Step<Handle>, XmlParseError> {
        let is_eof = from_entity || self.eof;
        let rem = self.active_slice(from_entity);
        let after = rem.get(2..).unwrap_or("");
        let Some(end) = after.find("?>") else {
            if is_eof {
                return Err(self.err("Unterminated processing instruction"));
            }
            return Ok(Step::NeedMoreInput);
        };
        let body = after.get(..end).unwrap_or("").to_owned();
        let target_end = body.find(is_xml_whitespace).unwrap_or(body.len());
        let target = body.get(..target_end).unwrap_or("");
        if !is_ncname(target) {
            return Err(self.err("Invalid processing instruction target"));
        }
        if target.eq_ignore_ascii_case("xml") {
            return Err(self.err("XML declaration allowed only at the start of the document"));
        }
        let data = body
            .get(target_end..)
            .unwrap_or("")
            .trim_start_matches(is_xml_whitespace);
        if data.chars().any(|c| !is_xml_char(c)) {
            return Err(self.err("Invalid XML character in processing instruction"));
        }
        let line = self.line;
        let parent = self.current_parent(builder);
        builder.create_pi(&parent, target, data, line);
        self.consume_active(from_entity, 2usize.saturating_add(end).saturating_add(2));
        Ok(Step::Continue)
    }

    fn step_cdata_start<B: XmlTreeBuilder<Handle = Handle>>(
        &mut self,
        builder: &mut B,
        from_entity: bool,
    ) -> Result<Step<Handle>, XmlParseError> {
        if self.open_elements.is_empty() && self.mode == ParseMode::Document {
            return Err(self.err("CDATA section not allowed outside root element"));
        }
        let is_eof = from_entity || self.eof;
        let rem = self.active_slice(from_entity);
        let after = rem.get(9..).unwrap_or("");
        if let Some(end) = after.find("]]>") {
            let body = after.get(..end).unwrap_or("").to_owned();
            if body.chars().any(|c| !is_xml_char(c)) {
                return Err(self.err("Invalid XML character in CDATA section"));
            }
            let parent = self.current_parent(builder);
            let _ = builder.create_cdata(&parent, &body);
            self.consume_active(from_entity, 9usize.saturating_add(end).saturating_add(3));
            return Ok(Step::Continue);
        }
        if is_eof {
            return Err(self.err("Unterminated CDATA section"));
        }
        // Create the CDATASection node and flush any safe prefix immediately so
        // large streamed CDATA blocks stay O(1) memory.
        let safe = safe_flush_prefix(after, 2);
        let initial = after.get(..safe).unwrap_or("").to_owned();
        if initial.chars().any(|c| !is_xml_char(c)) {
            return Err(self.err("Invalid XML character in CDATA section"));
        }
        let parent = self.current_parent(builder);
        let handle = builder.create_cdata(&parent, &initial);
        self.consume_active(from_entity, 9usize.saturating_add(safe));
        self.active_cdata = Some(handle);
        Ok(Step::NeedMoreInput)
    }

    fn step_doctype<B: XmlTreeBuilder<Handle = Handle>>(
        &mut self,
        builder: &mut B,
        from_entity: bool,
    ) -> Result<Step<Handle>, XmlParseError> {
        if self.mode == ParseMode::Fragment
            || from_entity
            || self.seen_doctype
            || self.seen_root
            || !self.open_elements.is_empty()
        {
            return Err(self.err("Unexpected DOCTYPE declaration"));
        }
        let rem = self.active_slice(false);
        let after = rem.get(9..).unwrap_or("");
        // Next char after `<!DOCTYPE` must be whitespace.
        if after.is_empty() {
            if self.eof {
                return Err(self.err("Unterminated DOCTYPE declaration"));
            }
            return Ok(Step::NeedMoreInput);
        }
        if !after.chars().next().is_some_and(is_xml_whitespace) {
            return Err(self.err("Whitespace required after DOCTYPE"));
        }
        let Some(end) = find_doctype_end(after) else {
            if self.eof {
                return Err(self.err("Unterminated DOCTYPE declaration"));
            }
            return Ok(Step::NeedMoreInput);
        };
        let body = after.get(..end).unwrap_or("").to_owned();
        let consumed = 9usize.saturating_add(end).saturating_add(1);
        let (name, public_id, system_id) =
            parse_doctype_body(&body, &mut self.entities, &mut self.external_entities)
                .map_err(|msg| self.err(msg))?;
        if is_xhtml_entity_public_id(&public_id) {
            self.entities.enable_xhtml_entities();
        }
        builder.create_doctype(&name, &public_id, &system_id);
        self.seen_doctype = true;
        self.consume_doc(consumed);
        Ok(Step::Continue)
    }

    fn step_start_tag<B: XmlTreeBuilder<Handle = Handle>>(
        &mut self,
        builder: &mut B,
        from_entity: bool,
    ) -> Result<Step<Handle>, XmlParseError> {
        if self.mode == ParseMode::Document && self.seen_root && self.open_elements.is_empty() {
            return Err(self.err("Extra content at the end of the document"));
        }
        if self.open_elements.len() >= MAX_ELEMENT_DEPTH {
            return Err(self.err("Maximum XML element nesting depth exceeded"));
        }
        let is_eof = from_entity || self.eof;
        let rem = self.active_slice(from_entity);
        let after = rem.get(1..).unwrap_or("");

        let end = match find_tag_end(after) {
            TagScan::End(idx) => idx,
            TagScan::Invalid(msg) => return Err(self.err(msg)),
            TagScan::Incomplete => {
                if is_eof {
                    return Err(self.err("Unterminated start tag"));
                }
                return Ok(Step::NeedMoreInput);
            }
        };

        let raw_inside = after.get(..end).unwrap_or("").to_owned();
        let consumed = 1usize.saturating_add(end).saturating_add(1);
        let (inside, self_closing) = match raw_inside.strip_suffix('/') {
            Some(stripped) => (stripped, true),
            None => (raw_inside.as_str(), false),
        };

        let (raw_qname, raw_attrs) =
            parse_start_tag_fields(inside, &mut self.entities).map_err(|msg| self.err(msg))?;
        let resolved = self
            .namespaces
            .push_element(&raw_qname, raw_attrs)
            .map_err(|msg| self.err(msg))?;

        let is_script = matches!(resolved.namespace.as_deref(), Some(HTML_NS) | Some(SVG_NS))
            && resolved.local == "script";

        // Advance location BEFORE creating the element so `start_line` is the
        // line the start tag ends on (matching Blink / html5ever).
        self.consume_active(from_entity, consumed);
        let line = self.line;
        self.seen_root = true;

        let parent = self.current_parent(builder);
        let handle = builder.create_and_insert_element(&parent, &resolved, is_script, line);

        if self_closing {
            self.namespaces.pop_element();
            builder.finish_element(&handle);
            if is_script && self.scripting_enabled && self.mode == ParseMode::Document {
                return Ok(Step::Script {
                    element: handle,
                    line: u64::from(line),
                });
            }
        } else {
            self.open_elements.push(OpenElement {
                raw_qname,
                handle,
                is_script,
                start_line: u64::from(line),
            });
        }
        Ok(Step::Continue)
    }

    fn step_end_tag<B: XmlTreeBuilder<Handle = Handle>>(
        &mut self,
        builder: &mut B,
        from_entity: bool,
    ) -> Result<Step<Handle>, XmlParseError> {
        let is_eof = from_entity || self.eof;
        let rem = self.active_slice(from_entity);
        let after = rem.get(2..).unwrap_or("");
        let Some(end) = after.find('>') else {
            if is_eof {
                return Err(self.err("Unterminated end tag"));
            }
            return Ok(Step::NeedMoreInput);
        };
        let inside = after.get(..end).unwrap_or("").to_owned();
        // No leading whitespace permitted between `</` and `Name`.
        let name = inside.trim_end_matches(is_xml_whitespace);
        if name.is_empty() || !is_xml_name(name) {
            return Err(self.err("Invalid end tag name"));
        }
        // Only XML whitespace may follow the name before `>`.
        let trailing = inside.get(name.len()..).unwrap_or("");
        if trailing.chars().any(|c| !is_xml_whitespace(c)) {
            return Err(self.err("Unexpected characters in end tag"));
        }

        // In an entity frame, an end tag cannot close an element opened outside
        // that entity frame (XML 1.0 well-balanced content).
        if let Some(frame) = self.entity_stack.last()
            && self.open_elements.len() <= frame.entry_depth
        {
            return Err(self.err(format!(
                "End tag '</{name}>' closes element outside entity '{}'",
                frame.name
            )));
        }

        let Some(open) = self.open_elements.pop() else {
            return Err(self.err(format!("Unexpected closing tag '</{name}>'")));
        };
        if open.raw_qname != name {
            return Err(self.err(format!(
                "Opening and ending tag mismatch: {} and {}",
                open.raw_qname, name
            )));
        }
        self.namespaces.pop_element();
        self.consume_active(from_entity, 2usize.saturating_add(end).saturating_add(1));
        builder.finish_element(&open.handle);

        if open.is_script && self.scripting_enabled && self.mode == ParseMode::Document {
            return Ok(Step::Script {
                element: open.handle,
                line: open.start_line,
            });
        }
        Ok(Step::Continue)
    }
}

/// Returns the largest UTF-8 char boundary in `s` that leaves at least
/// `keep_tail` trailing bytes untouched (so multi-byte delimiters like `]]>`
/// spanning chunk boundaries are never split).
fn safe_flush_prefix(s: &str, keep_tail: usize) -> usize {
    if s.len() <= keep_tail {
        return 0;
    }
    let mut idx = s.len().saturating_sub(keep_tail);
    while idx > 0 && !s.is_char_boundary(idx) {
        idx = idx.saturating_sub(1);
    }
    idx
}

enum TagScan {
    End(usize),
    Incomplete,
    Invalid(&'static str),
}

/// Finds the unquoted closing `>` of a start tag body (after `<`).
fn find_tag_end(s: &str) -> TagScan {
    let mut quote: Option<u8> = None;
    for (idx, b) in s.bytes().enumerate() {
        match (quote, b) {
            (None, b'"' | b'\'') => quote = Some(b),
            (Some(q), c) if q == c => quote = None,
            (None, b'>') => return TagScan::End(idx),
            (_, b'<') => return TagScan::Invalid("Unexpected '<' inside start tag"),
            _ => {}
        }
    }
    TagScan::Incomplete
}

/// Parses `<Name (S Attr)* S? /?>`'s inner slice (without `<`, `>`, or trailing `/`).
fn parse_start_tag_fields(
    inside: &str,
    entities: &mut EntityTable,
) -> Result<(String, Vec<RawAttr>), &'static str> {
    if inside.is_empty() {
        return Err("Empty start tag");
    }
    if inside.chars().next().is_some_and(is_xml_whitespace) {
        return Err("Whitespace not allowed before element name");
    }
    let name_end = inside.find(is_xml_whitespace).unwrap_or(inside.len());
    let name = inside.get(..name_end).unwrap_or("");
    if !is_xml_name(name) {
        return Err("Invalid element name");
    }

    let mut attrs: Vec<RawAttr> = Vec::new();
    let mut rest = inside.get(name_end..).unwrap_or("");
    loop {
        let had_ws = rest.chars().next().is_some_and(is_xml_whitespace);
        rest = rest.trim_start_matches(is_xml_whitespace);
        if rest.is_empty() {
            break;
        }
        if !had_ws {
            return Err("Whitespace required between attributes");
        }
        let attr_end = rest
            .find(|c: char| c == '=' || is_xml_whitespace(c))
            .ok_or("Missing '=' after attribute name")?;
        let attr_name = rest.get(..attr_end).unwrap_or("");
        if !is_xml_name(attr_name) {
            return Err("Invalid attribute name");
        }
        rest = rest
            .get(attr_end..)
            .unwrap_or("")
            .trim_start_matches(is_xml_whitespace);
        rest = rest
            .strip_prefix('=')
            .ok_or("Expected '=' after attribute name")?;
        rest = rest.trim_start_matches(is_xml_whitespace);
        let quote = rest
            .chars()
            .next()
            .filter(|&c| c == '"' || c == '\'')
            .ok_or("Attribute value must be quoted")?;
        let after_open = rest.get(1..).unwrap_or("");
        let close = after_open
            .find(quote)
            .ok_or("Unterminated attribute value")?;
        let raw_val = after_open.get(..close).unwrap_or("");
        let value = expand_attribute_value(raw_val, entities)?;
        attrs.push(RawAttr {
            name: attr_name.to_owned(),
            value,
        });
        rest = after_open.get(close.saturating_add(1)..).unwrap_or("");
    }
    Ok((name.to_owned(), attrs))
}

/// Validates XML 1.0 §2.8 `XMLDecl`:
/// `S 'version' Eq VersionNum (S 'encoding' Eq EncName)? (S 'standalone' Eq ('yes'|'no'))? S?`.
fn validate_xml_declaration(body: &str) -> Result<(), &'static str> {
    let mut rest = body;
    // Mandatory `version` first, preceded by whitespace.
    if !rest.chars().next().is_some_and(is_xml_whitespace) {
        return Err("Whitespace required before 'version' in XML declaration");
    }
    rest = rest.trim_start_matches(is_xml_whitespace);
    rest = rest
        .strip_prefix("version")
        .ok_or("XML declaration must start with 'version'")?;
    let (version, after_version) = parse_pseudo_attr_eq_value(rest)?;
    if !is_version_num(version) {
        return Err("Invalid version number in XML declaration");
    }
    rest = after_version;

    // Optional `encoding`.
    if rest.chars().next().is_some_and(is_xml_whitespace) {
        let trimmed = rest.trim_start_matches(is_xml_whitespace);
        if let Some(after_kw) = trimmed.strip_prefix("encoding") {
            let (enc, after_enc) = parse_pseudo_attr_eq_value(after_kw)?;
            if !is_enc_name(enc) {
                return Err("Invalid encoding name in XML declaration");
            }
            rest = after_enc;
        }
    }

    // Optional `standalone`.
    if rest.chars().next().is_some_and(is_xml_whitespace) {
        let trimmed = rest.trim_start_matches(is_xml_whitespace);
        if let Some(after_kw) = trimmed.strip_prefix("standalone") {
            let (val, after_sa) = parse_pseudo_attr_eq_value(after_kw)?;
            if val != "yes" && val != "no" {
                return Err("Invalid standalone value in XML declaration");
            }
            rest = after_sa;
        }
    }

    if !rest.trim_start_matches(is_xml_whitespace).is_empty() {
        return Err("Unexpected content in XML declaration");
    }
    Ok(())
}

fn parse_pseudo_attr_eq_value(s: &str) -> Result<(&str, &str), &'static str> {
    let rest = s.trim_start_matches(is_xml_whitespace);
    let rest = rest
        .strip_prefix('=')
        .ok_or("Expected '=' in XML declaration")?;
    let rest = rest.trim_start_matches(is_xml_whitespace);
    let quote = rest
        .chars()
        .next()
        .filter(|&c| c == '"' || c == '\'')
        .ok_or("Expected quoted value in XML declaration")?;
    let after = rest.get(1..).unwrap_or("");
    let close = after
        .find(quote)
        .ok_or("Unterminated quoted value in XML declaration")?;
    Ok((
        after.get(..close).unwrap_or(""),
        after.get(close.saturating_add(1)..).unwrap_or(""),
    ))
}

/// Locates the closing `>` of `<!DOCTYPE ...>` (given the slice after
/// `<!DOCTYPE`), tracking quoted literals, `[...]` internal subset, comments,
/// and processing instructions inside the internal subset.
fn find_doctype_end(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut i = 0usize;
    let mut in_subset = false;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = *bytes.get(i)?;
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
            i = i.saturating_add(1);
            continue;
        }
        if in_subset {
            if bytes.get(i..i.saturating_add(4)) == Some(b"<!--") {
                let tail = s.get(i.saturating_add(4)..)?;
                let end = tail.find("-->")?;
                i = i.saturating_add(4).saturating_add(end).saturating_add(3);
                continue;
            }
            if bytes.get(i..i.saturating_add(2)) == Some(b"<?") {
                let tail = s.get(i.saturating_add(2)..)?;
                let end = tail.find("?>")?;
                i = i.saturating_add(2).saturating_add(end).saturating_add(2);
                continue;
            }
            match b {
                b'"' | b'\'' => quote = Some(b),
                b']' => in_subset = false,
                _ => {}
            }
            i = i.saturating_add(1);
            continue;
        }
        match b {
            b'"' | b'\'' => quote = Some(b),
            b'[' => in_subset = true,
            b'>' => return Some(i),
            _ => {}
        }
        i = i.saturating_add(1);
    }
    None
}

/// Parses the body of `<!DOCTYPE ...>` (between `<!DOCTYPE` and `>`),
/// returning `(name, public_id, system_id)` and populating internal/external
/// entity declarations from any `[...]` internal subset.
fn parse_doctype_body(
    body: &str,
    entities: &mut EntityTable,
    external_entities: &mut HashSet<String>,
) -> Result<(String, String, String), &'static str> {
    let mut rest = body.trim_start_matches(is_xml_whitespace);
    let name_end = rest
        .find(|c: char| is_xml_whitespace(c) || c == '[')
        .unwrap_or(rest.len());
    let name = rest.get(..name_end).unwrap_or("");
    if !is_xml_name(name) {
        return Err("Invalid DOCTYPE name");
    }
    rest = rest.get(name_end..).unwrap_or("");

    let mut public_id = String::new();
    let mut system_id = String::new();

    // Optional ExternalID (`SYSTEM` or `PUBLIC`), preceded by whitespace.
    if rest.chars().next().is_some_and(is_xml_whitespace) {
        let trimmed = rest.trim_start_matches(is_xml_whitespace);
        if let Some(after_sys) = trimmed.strip_prefix("SYSTEM")
            && after_sys.chars().next().is_some_and(is_xml_whitespace)
        {
            let (sys, after) =
                parse_quoted_literal(after_sys.trim_start_matches(is_xml_whitespace))?;
            if sys.chars().any(|c| !is_xml_char(c)) {
                return Err("Invalid XML character in SYSTEM literal");
            }
            system_id = sys.to_owned();
            rest = after;
        } else if let Some(after_pub) = trimmed.strip_prefix("PUBLIC")
            && after_pub.chars().next().is_some_and(is_xml_whitespace)
        {
            let (pub_lit, after_pub_lit) =
                parse_quoted_literal(after_pub.trim_start_matches(is_xml_whitespace))?;
            if pub_lit.chars().any(|c| !is_pubid_char(c)) {
                return Err("Invalid character in PUBLIC identifier");
            }
            if !after_pub_lit.chars().next().is_some_and(is_xml_whitespace) {
                return Err("Whitespace required between PUBLIC and SYSTEM identifiers");
            }
            let (sys_lit, after_sys_lit) =
                parse_quoted_literal(after_pub_lit.trim_start_matches(is_xml_whitespace))?;
            if sys_lit.chars().any(|c| !is_xml_char(c)) {
                return Err("Invalid XML character in SYSTEM literal");
            }
            public_id = pub_lit.to_owned();
            system_id = sys_lit.to_owned();
            rest = after_sys_lit;
        } else {
            rest = trimmed;
        }
    }

    rest = rest.trim_start_matches(is_xml_whitespace);
    if let Some(after_open) = rest.strip_prefix('[') {
        let close = find_subset_close(after_open).ok_or("Unterminated DOCTYPE internal subset")?;
        let subset = after_open.get(..close).unwrap_or("");
        parse_internal_subset(subset, entities, external_entities)?;
        rest = after_open
            .get(close.saturating_add(1)..)
            .unwrap_or("")
            .trim_start_matches(is_xml_whitespace);
    }

    if !rest.is_empty() {
        return Err("Unexpected trailing content in DOCTYPE declaration");
    }
    Ok((name.to_owned(), public_id, system_id))
}

fn find_subset_close(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut i = 0usize;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = *bytes.get(i)?;
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
            i = i.saturating_add(1);
            continue;
        }
        if bytes.get(i..i.saturating_add(4)) == Some(b"<!--") {
            let tail = s.get(i.saturating_add(4)..)?;
            let end = tail.find("-->")?;
            i = i.saturating_add(4).saturating_add(end).saturating_add(3);
            continue;
        }
        if bytes.get(i..i.saturating_add(2)) == Some(b"<?") {
            let tail = s.get(i.saturating_add(2)..)?;
            let end = tail.find("?>")?;
            i = i.saturating_add(2).saturating_add(end).saturating_add(2);
            continue;
        }
        match b {
            b'"' | b'\'' => quote = Some(b),
            b']' => return Some(i),
            _ => {}
        }
        i = i.saturating_add(1);
    }
    None
}

fn parse_internal_subset(
    subset: &str,
    entities: &mut EntityTable,
    external_entities: &mut HashSet<String>,
) -> Result<(), &'static str> {
    let mut rest = subset;
    loop {
        rest = rest.trim_start_matches(is_xml_whitespace);
        if rest.is_empty() {
            break;
        }
        if let Some(after) = rest.strip_prefix("<!--") {
            let (body, tail) = after
                .split_once("-->")
                .ok_or("Unterminated comment in DOCTYPE subset")?;
            if body.contains("--") || body.ends_with('-') {
                return Err("Double hyphen '--' not permitted within comment");
            }
            if body.chars().any(|c| !is_xml_char(c)) {
                return Err("Invalid XML character in comment");
            }
            rest = tail;
        } else if let Some(after) = rest.strip_prefix("<?") {
            let (body, tail) = after
                .split_once("?>")
                .ok_or("Unterminated PI in DOCTYPE subset")?;
            let target_end = body.find(is_xml_whitespace).unwrap_or(body.len());
            let target = body.get(..target_end).unwrap_or("");
            if !is_ncname(target) || target.eq_ignore_ascii_case("xml") {
                return Err("Invalid PI target in DOCTYPE subset");
            }
            if body.chars().any(|c| !is_xml_char(c)) {
                return Err("Invalid XML character in PI");
            }
            rest = tail;
        } else if let Some(after) = rest.strip_prefix('%') {
            // Parameter entity reference `%name;` (valid at top level of
            // internal subset; ignored since external/parameter entities are
            // not expanded).
            let (name, tail) = after
                .split_once(';')
                .ok_or("Unterminated parameter entity reference")?;
            if !is_xml_name(name) {
                return Err("Invalid parameter entity reference name");
            }
            rest = tail;
        } else if let Some(after) = rest.strip_prefix("<!ENTITY") {
            if !after.chars().next().is_some_and(is_xml_whitespace) {
                return Err("Whitespace required after <!ENTITY");
            }
            let end = find_decl_end(after).ok_or("Unterminated <!ENTITY declaration")?;
            let decl = after.get(..end).unwrap_or("");
            parse_entity_decl(decl, entities, external_entities)?;
            rest = after.get(end.saturating_add(1)..).unwrap_or("");
        } else if rest.starts_with("<!ELEMENT")
            || rest.starts_with("<!ATTLIST")
            || rest.starts_with("<!NOTATION")
        {
            let after = rest.get(2..).unwrap_or("");
            let end = find_decl_end(after).ok_or("Unterminated DTD markup declaration")?;
            let decl = after.get(..end).unwrap_or("");
            if decl.chars().any(|c| !is_xml_char(c)) {
                return Err("Invalid XML character in DTD declaration");
            }
            rest = after.get(end.saturating_add(1)..).unwrap_or("");
        } else {
            return Err("Invalid construct in DOCTYPE internal subset");
        }
    }
    Ok(())
}

fn find_decl_end(s: &str) -> Option<usize> {
    let mut quote: Option<u8> = None;
    for (idx, b) in s.bytes().enumerate() {
        match (quote, b) {
            (None, b'"' | b'\'') => quote = Some(b),
            (Some(q), c) if q == c => quote = None,
            (None, b'>') => return Some(idx),
            _ => {}
        }
    }
    None
}

fn parse_entity_decl(
    decl: &str,
    entities: &mut EntityTable,
    external_entities: &mut HashSet<String>,
) -> Result<(), &'static str> {
    let mut rest = decl.trim_start_matches(is_xml_whitespace);
    let is_param = if let Some(after_pct) = rest.strip_prefix('%') {
        if !after_pct.chars().next().is_some_and(is_xml_whitespace) {
            return Err("Whitespace required after '%' in parameter entity declaration");
        }
        rest = after_pct.trim_start_matches(is_xml_whitespace);
        true
    } else {
        false
    };
    let name_end = rest
        .find(is_xml_whitespace)
        .ok_or("Invalid <!ENTITY declaration")?;
    let name = rest.get(..name_end).unwrap_or("");
    if !is_xml_name(name) {
        return Err("Invalid entity name in <!ENTITY declaration");
    }
    rest = rest
        .get(name_end..)
        .unwrap_or("")
        .trim_start_matches(is_xml_whitespace);

    if rest.starts_with('"') || rest.starts_with('\'') {
        let (raw_val, after) = parse_quoted_literal(rest)?;
        if !after.trim_start_matches(is_xml_whitespace).is_empty() {
            return Err("Unexpected trailing tokens in <!ENTITY declaration");
        }
        let expanded = expand_entity_decl_value(raw_val)?;
        if !is_param {
            entities.declare_internal(name.to_owned(), expanded);
        }
        return Ok(());
    }

    // External entity: `SYSTEM SystemLiteral` or `PUBLIC PubidLiteral SystemLiteral`
    // optionally followed by `NDATA Name` (for general entities).
    let after_ext = if let Some(after_sys) = rest.strip_prefix("SYSTEM")
        && after_sys.chars().next().is_some_and(is_xml_whitespace)
    {
        let (_, after) = parse_quoted_literal(after_sys.trim_start_matches(is_xml_whitespace))?;
        after
    } else if let Some(after_pub) = rest.strip_prefix("PUBLIC")
        && after_pub.chars().next().is_some_and(is_xml_whitespace)
    {
        let (pub_lit, after_pub_lit) =
            parse_quoted_literal(after_pub.trim_start_matches(is_xml_whitespace))?;
        if pub_lit.chars().any(|c| !is_pubid_char(c)) {
            return Err("Invalid character in external entity PUBLIC identifier");
        }
        if !after_pub_lit.chars().next().is_some_and(is_xml_whitespace) {
            return Err("Whitespace required in external entity declaration");
        }
        let (_, after_sys_lit) =
            parse_quoted_literal(after_pub_lit.trim_start_matches(is_xml_whitespace))?;
        after_sys_lit
    } else {
        return Err("Expected entity value or external ID in <!ENTITY declaration");
    };

    let trailing = after_ext.trim_start_matches(is_xml_whitespace);
    if !trailing.is_empty() {
        if is_param {
            return Err("NDATA not allowed in parameter entity declaration");
        }
        let after_ndata = trailing
            .strip_prefix("NDATA")
            .filter(|s| s.chars().next().is_some_and(is_xml_whitespace))
            .ok_or("Unexpected trailing token in external <!ENTITY declaration")?;
        let notation = after_ndata.trim_matches(is_xml_whitespace);
        if !is_xml_name(notation) {
            return Err("Invalid notation name in <!ENTITY declaration");
        }
    }
    if !is_param {
        external_entities.insert(name.to_owned());
    }
    Ok(())
}

fn parse_quoted_literal(s: &str) -> Result<(&str, &str), &'static str> {
    let quote = s
        .chars()
        .next()
        .filter(|&c| c == '"' || c == '\'')
        .ok_or("Expected quoted literal")?;
    let after = s.get(1..).unwrap_or("");
    let close = after.find(quote).ok_or("Unterminated quoted literal")?;
    Ok((
        after.get(..close).unwrap_or(""),
        after.get(close.saturating_add(1)..).unwrap_or(""),
    ))
}

/// Resolves the actual insertion parent: HTML `<template>` elements redirect
/// children into their `template_content` fragment (HTML §13.3).
fn effective_parent<'gc>(cx: &Cx<'_, 'gc>, parent: NodeRef<'gc>) -> NodeRef<'gc> {
    cx.template_content(parent).unwrap_or(parent)
}

fn append_plain_text<'gc>(
    cx: &Cx<'_, 'gc>,
    document: NodeRef<'gc>,
    parent: NodeRef<'gc>,
    text: &str,
) {
    let target = effective_parent(cx, parent);
    match cx
        .last_child(target)
        .filter(|last| cx.kind(*last) == NodeKind::Text && !cx.is_cdata_section(*last))
    {
        Some(last) => cx.append_data(last, text),
        None => {
            let node = cx.create_text(document, text);
            cx.insert(target, node, None);
        }
    }
}

fn build_element_in<'gc>(
    cx: &Cx<'_, 'gc>,
    document: NodeRef<'gc>,
    tag: &ResolvedStartTag,
    is_script: bool,
    scripts_never_run: bool,
    document_parser: bool,
    line: u32,
) -> NodeRef<'gc> {
    let html = tag.namespace.as_deref() == Some(HTML_NS);
    let is_parsers_sheet = document_parser
        && match tag.local.as_str() {
            "link" => html,
            "style" => html || tag.namespace.as_deref() == Some(SVG_NS),
            _ => false,
        };
    let qual = QualName {
        namespace: tag.namespace.as_deref(),
        prefix: tag.prefix.as_deref(),
        local: &tag.local,
    };
    cx.set_parser_line(line);
    let element = cx.create_element_by_parser(document, qual);
    for attr in &tag.attrs {
        cx.set_attribute_ns(
            element,
            QualName {
                namespace: attr.namespace.as_deref(),
                prefix: attr.prefix.as_deref(),
                local: &attr.local,
            },
            &attr.value,
        );
    }
    cx.set_parser_line(0);

    if is_script {
        cx.set_script_flags(
            element,
            ScriptFlags {
                parser_inserted: true,
                already_started: scripts_never_run,
                non_blocking: false,
            },
        );
    } else if is_parsers_sheet {
        cx.set_script_flags(
            element,
            ScriptFlags {
                parser_inserted: true,
                already_started: false,
                non_blocking: false,
            },
        );
    }

    if document_parser {
        let loads = is_script || (html && matches!(tag.local.as_str(), "link" | "img" | "iframe"));
        if loads {
            cx.set_parser_load_line(element, line);
        }
        let is_style = matches!(tag.namespace.as_deref(), Some(HTML_NS) | Some(SVG_NS))
            && tag.local == "style";
        if is_script || is_style {
            cx.set_text_parser_line(element, line);
        }
    }
    element
}

// --- Synchronous XML Tree Builder (`&Cx<'_, 'gc>`, zero NodeRoot allocations) ---

struct SyncXmlBuilder<'a, 'gc> {
    cx: &'a Cx<'a, 'gc>,
    document: NodeRef<'gc>,
    root: NodeRef<'gc>,
    scripts_never_run: bool,
}

impl<'a, 'gc> XmlTreeBuilder for SyncXmlBuilder<'a, 'gc> {
    type Handle = NodeRef<'gc>;

    fn root_parent(&self) -> NodeRef<'gc> {
        self.root
    }

    fn create_doctype(&mut self, name: &str, public_id: &str, system_id: &str) {
        let doctype = self
            .cx
            .create_doctype(self.document, name, public_id, system_id);
        self.cx.insert(self.root, doctype, None);
    }

    fn create_comment(&mut self, parent: &NodeRef<'gc>, text: &str) {
        let comment = self.cx.create_comment(self.document, text);
        self.cx
            .insert(effective_parent(self.cx, *parent), comment, None);
    }

    fn create_pi(&mut self, parent: &NodeRef<'gc>, target: &str, data: &str, _line: u32) {
        let pi = self
            .cx
            .create_processing_instruction(self.document, target, data);
        self.cx.insert(effective_parent(self.cx, *parent), pi, None);
    }

    fn create_cdata(&mut self, parent: &NodeRef<'gc>, text: &str) -> NodeRef<'gc> {
        let cdata = self.cx.create_cdata_section(self.document, text);
        self.cx
            .insert(effective_parent(self.cx, *parent), cdata, None);
        cdata
    }

    fn append_cdata(&mut self, cdata: &NodeRef<'gc>, text: &str) {
        self.cx.append_data(*cdata, text);
    }

    fn append_text(&mut self, parent: &NodeRef<'gc>, text: &str) {
        append_plain_text(self.cx, self.document, *parent, text);
    }

    fn create_and_insert_element(
        &mut self,
        parent: &NodeRef<'gc>,
        tag: &ResolvedStartTag,
        is_script: bool,
        line: u32,
    ) -> NodeRef<'gc> {
        let element = build_element_in(
            self.cx,
            self.document,
            tag,
            is_script,
            self.scripts_never_run,
            false,
            line,
        );
        self.cx
            .insert(effective_parent(self.cx, *parent), element, None);
        element
    }

    fn finish_element(&mut self, _element: &NodeRef<'gc>) {}
}

// --- Streaming XML Tree Builder (`XmlParser<H>`) ---

struct StreamingXmlBuilder<'a, H: ?Sized + ParserHost> {
    host: &'a mut H,
    document: &'a SinkHandle,
    scripts_never_run: bool,
    parsing_styles: &'a mut u32,
}

impl<H: ?Sized + ParserHost> StreamingXmlBuilder<'_, H> {
    fn inserting(&mut self, line: u32, insert: impl for<'gc> FnOnce(&Cx<'_, 'gc>)) {
        let (left, frames) = self.host.parser_dom().read(|cx| {
            let scope = dom::CeReactionsScope::enter(cx);
            cx.set_parser_line(line);
            insert(cx);
            cx.set_parser_line(0);
            (scope.leave(), cx.has_element_changes())
        });
        if left || frames {
            self.host.run_custom_element_reactions();
        }
    }
}

impl<H: ?Sized + ParserHost> XmlTreeBuilder for StreamingXmlBuilder<'_, H> {
    type Handle = SinkHandle;

    fn root_parent(&self) -> SinkHandle {
        self.document.clone()
    }

    fn create_doctype(&mut self, name: &str, public_id: &str, system_id: &str) {
        let doc = self.document.clone();
        self.host.parser_dom().read(|cx| {
            let document = doc.get(cx);
            let doctype = cx.create_doctype(document, name, public_id, system_id);
            cx.insert(document, doctype, None);
        });
    }

    fn create_comment(&mut self, parent: &SinkHandle, text: &str) {
        let doc = self.document.clone();
        self.host.parser_dom().read(|cx| {
            let document = doc.get(cx);
            let comment = cx.create_comment(document, text);
            cx.insert(effective_parent(cx, parent.get(cx)), comment, None);
        });
    }

    fn create_pi(&mut self, parent: &SinkHandle, target: &str, data: &str, line: u32) {
        let doc = self.document.clone();
        self.inserting(line, |cx| {
            let document = doc.get(cx);
            let pi = cx.create_processing_instruction(document, target, data);
            if target == "xml-stylesheet" && elise::Gc::ptr_eq(parent.get(cx), document) {
                cx.set_script_flags(
                    pi,
                    ScriptFlags {
                        parser_inserted: true,
                        already_started: false,
                        non_blocking: false,
                    },
                );
            }
            cx.insert(effective_parent(cx, parent.get(cx)), pi, None);
        });
    }

    fn create_cdata(&mut self, parent: &SinkHandle, text: &str) -> SinkHandle {
        let doc = self.document.clone();
        self.host.parser_dom().read(|cx| {
            let document = doc.get(cx);
            let cdata = cx.create_cdata_section(document, text);
            cx.insert(effective_parent(cx, parent.get(cx)), cdata, None);
            SinkHandle::new(cx, cdata)
        })
    }

    fn append_cdata(&mut self, cdata: &SinkHandle, text: &str) {
        self.host.parser_dom().read(|cx| {
            cx.append_data(cdata.get(cx), text);
        });
    }

    fn append_text(&mut self, parent: &SinkHandle, text: &str) {
        let doc = self.document.clone();
        self.host.parser_dom().read(|cx| {
            append_plain_text(cx, doc.get(cx), parent.get(cx), text);
        });
    }

    fn create_and_insert_element(
        &mut self,
        parent: &SinkHandle,
        tag: &ResolvedStartTag,
        is_script: bool,
        line: u32,
    ) -> SinkHandle {
        let doc_handle = self.document.clone();
        // Construct HTML custom elements synchronously when defined in this
        // document's registry and inserting into the document itself (not
        // inside a `<template>`'s inert document).
        let should_construct = tag.namespace.as_deref() == Some(HTML_NS)
            && dom::has_hyphen(&tag.local)
            && self.host.parser_dom().read(|cx| {
                let doc = doc_handle.get(cx);
                let target = effective_parent(cx, parent.get(cx));
                let in_doc = cx.kind(target) == NodeKind::Document
                    || elise::Gc::ptr_eq(cx.document_of(target), doc);
                in_doc && cx.custom_element_definition_in(doc, &tag.local).is_some()
            });

        let handle = if should_construct {
            let doc_root = self.document.root().clone();
            let attrs: Vec<(QualName<'_>, &str)> = tag
                .attrs
                .iter()
                .map(|a| {
                    (
                        QualName {
                            namespace: a.namespace.as_deref(),
                            prefix: a.prefix.as_deref(),
                            local: &a.local,
                        },
                        a.value.as_str(),
                    )
                })
                .collect();
            match self
                .host
                .create_custom_element(&doc_root, &tag.local, &attrs)
            {
                Some(constructed) => SinkHandle::of(constructed),
                None => self.host.parser_dom().read(|cx| {
                    let element = build_element_in(
                        cx,
                        doc_handle.get(cx),
                        tag,
                        is_script,
                        self.scripts_never_run,
                        true,
                        line,
                    );
                    SinkHandle::new(cx, element)
                }),
            }
        } else {
            self.host.parser_dom().read(|cx| {
                let element = build_element_in(
                    cx,
                    doc_handle.get(cx),
                    tag,
                    is_script,
                    self.scripts_never_run,
                    true,
                    line,
                );
                if tag.local == "style" && cx.style_parsing_started(element) {
                    *self.parsing_styles = self.parsing_styles.saturating_add(1);
                }
                SinkHandle::new(cx, element)
            })
        };

        let elem = handle.clone();
        self.inserting(line, |cx| {
            let target = effective_parent(cx, parent.get(cx));
            cx.insert(target, elem.get(cx), None);
        });
        handle
    }

    fn finish_element(&mut self, element: &SinkHandle) {
        if *self.parsing_styles != 0 {
            let parsed = self
                .host
                .parser_dom()
                .read(|cx| cx.style_parsed(element.get(cx)));
            if parsed {
                *self.parsing_styles = self.parsing_styles.saturating_sub(1);
            }
        }
    }
}

/// Streaming XML 1.0 + Namespaces 1.0 document parser for navigation
/// (Blink's `XMLDocumentParser`).
///
/// Mirrors [`crate::parser::Parser`]: chunks arrive via [`push`](Self::push),
/// [`resume`](Self::resume) parses until needing more input, hitting a
/// `<script>` end tag, or encountering the first fatal error, and
/// [`finish`](Self::finish) completes parsing at EOF.
pub struct XmlParser<H: ?Sized + ParserHost = dyn ParserHost> {
    core: XmlCore<SinkHandle>,
    document: SinkHandle,
    scripts_never_run: bool,
    parsing_styles: u32,
    _marker: std::marker::PhantomData<fn(&mut H)>,
}

impl<H: ?Sized + ParserHost> XmlParser<H> {
    /// A streaming XML parser filling `document`, scripting enabled.
    pub fn new(dom: &Dom, document: &NodeRoot) -> Self {
        Self::with_scripting(dom, document, true)
    }

    /// A streaming XML parser filling `document` with scripting enabled or
    /// disabled (e.g. sandboxed documents).
    pub fn with_scripting(dom: &Dom, document: &NodeRoot, scripting_enabled: bool) -> Self {
        let document = dom.read(|cx| SinkHandle::new(cx, document.get(cx.gc)));
        Self {
            core: XmlCore::new_document(scripting_enabled),
            document,
            scripts_never_run: !scripting_enabled,
            parsing_styles: 0,
            _marker: std::marker::PhantomData,
        }
    }

    /// Appends `text` to the parser input stream; [`resume`](Self::resume)
    /// parses it.
    pub fn push(&mut self, text: &str) {
        self.core.push(text);
    }

    /// Parses buffered input until needing more input, stopping at an HTML/SVG
    /// `<script>` end tag, or failing with the first fatal XML error.
    pub fn resume(&mut self, mut host: Box<H>) -> (XmlParserState, Box<H>) {
        let _span = trace_event::trace_event!("ParseXML");
        host.parser_dom().mutate(|_| ());
        let mut builder = StreamingXmlBuilder {
            host: &mut *host,
            document: &self.document,
            scripts_never_run: self.scripts_never_run,
            parsing_styles: &mut self.parsing_styles,
        };
        let state = match self.core.run(&mut builder) {
            Ok(Step::NeedMoreInput) => XmlParserState::NeedsInput,
            Ok(Step::Script { element, line }) => XmlParserState::Script { element, line },
            Ok(Step::Done) => XmlParserState::Finished,
            Ok(Step::Continue) => XmlParserState::NeedsInput,
            Err(err) => XmlParserState::Error(err),
        };
        (state, host)
    }

    /// Signals end-of-input and finishes parsing remaining buffered data.
    ///
    /// Note: if a `<script>` closes right at EOF, this can still return
    /// [`XmlParserState::Script`] — callers can loop `finish` (or run
    /// `resume` after the script) until [`XmlParserState::Finished`] or
    /// [`XmlParserState::Error`].
    pub fn finish(&mut self, mut host: Box<H>) -> (XmlParserState, Box<H>) {
        let _span = trace_event::trace_event!("ParseXML");
        self.core.eof = true;
        host.parser_dom().mutate(|_| ());
        let mut builder = StreamingXmlBuilder {
            host: &mut *host,
            document: &self.document,
            scripts_never_run: self.scripts_never_run,
            parsing_styles: &mut self.parsing_styles,
        };
        let state = match self.core.run(&mut builder) {
            Ok(Step::Done) => XmlParserState::Finished,
            Ok(Step::Script { element, line }) => XmlParserState::Script { element, line },
            Ok(Step::NeedMoreInput | Step::Continue) => XmlParserState::Finished,
            Err(err) => XmlParserState::Error(err),
        };
        (state, host)
    }
}

// --- Synchronous public entry points ---

/// Parses `input` into a freshly created non-HTML `Document` (interface
/// `Document`, NOT `XMLDocument`; scripting disabled so its `<script>`s have
/// `already_started = true`). Used by `DOMParser.parseFromString` for XML MIME
/// types; returns `Err(XmlParseError)` on any XML 1.0 or Namespaces 1.0 error.
pub fn parse_xml_document_in<'gc>(
    cx: &Cx<'_, 'gc>,
    input: &str,
) -> Result<NodeRef<'gc>, XmlParseError> {
    let _span = trace_event::trace_event!("ParseXML");
    let document = cx.create_document(false);
    let mut core = XmlCore::new_document(false);
    core.push(input);
    core.eof = true;
    let mut builder = SyncXmlBuilder {
        cx,
        document,
        root: document,
        scripts_never_run: true,
    };
    match core.run(&mut builder) {
        Ok(Step::Done) => Ok(document),
        Ok(_) => Err(XmlParseError {
            line: core.line,
            column: core.column,
            message: "Unexpected parser state".to_owned(),
        }),
        Err(err) => Err(err),
    }
}

/// Parses `input` into a new `XMLDocument` for `XMLHttpRequest.responseXML`.
/// Returns `None` on any XML 1.0 or Namespaces 1.0 well-formedness error.
pub fn parse_xml_document_checked_in<'gc>(cx: &Cx<'_, 'gc>, input: &str) -> Option<NodeRef<'gc>> {
    let _span = trace_event::trace_event!("ParseXMLChecked");
    let doc = parse_xml_document_in(cx, input).ok()?;
    cx.set_xml_document_interface(doc);
    Some(doc)
}

/// Parses `input` into a new non-HTML `Document` for `SVGImage`
/// (`<img src="*.svg">`). Returns `None` if `input` is not well-formed XML 1.0
/// and Namespaces 1.0 (matching Chrome's libxml2 behavior where malformed SVG
/// images fail to load as broken images).
pub fn parse_xml_image_document(dom: &mut Dom, input: &str) -> Option<SinkHandle> {
    let _span = trace_event::trace_event!("ParseXML");
    dom.mutate(|cx| {
        let doc = parse_xml_document_in(cx, input).ok()?;
        Some(SinkHandle::new(cx, doc))
    })
}

/// Parses an XML fragment (`innerHTML`, `outerHTML`, `insertAdjacentHTML`,
/// `Range.createContextualFragment` in XML documents) using the context
/// element's inherited in-scope namespaces.
///
/// Scripts inside the fragment are created with `already_started = true`
/// (`Range.createContextualFragment` clears `already_started` afterward).
/// Returns `Err(XmlParseError)` on any well-formedness or namespace error
/// (callers map this to `SyntaxError`).
pub fn parse_xml_fragment_in<'gc>(
    cx: &Cx<'_, 'gc>,
    document: NodeRef<'gc>,
    in_scope: &InScopeNamespaces,
    input: &str,
) -> Result<NodeRef<'gc>, XmlParseError> {
    let _span = trace_event::trace_event!("ParseXMLFragment");
    let fragment = cx.create_document_fragment(document);
    let mut core = XmlCore::new_fragment(in_scope);
    core.push(input);
    core.eof = true;
    let mut builder = SyncXmlBuilder {
        cx,
        document,
        root: fragment,
        scripts_never_run: true,
    };
    match core.run(&mut builder) {
        Ok(Step::Done) => Ok(fragment),
        Ok(_) => Err(XmlParseError {
            line: core.line,
            column: core.column,
            message: "Unexpected parser state".to_owned(),
        }),
        Err(err) => Err(err),
    }
}

/// Extracts the `encoding` pseudo-attribute label from a leading ASCII-compatible
/// XML declaration (`<?xml ... encoding="..." ?>`), skipping an optional UTF-8 BOM.
pub fn declaration_encoding(bytes: &[u8]) -> Option<String> {
    let rest = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    let after_open = rest.strip_prefix(b"<?xml")?;
    if !after_open
        .first()
        .is_some_and(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
    {
        return None;
    }
    let head = after_open.get(..after_open.len().min(512))?;
    let end = head.windows(2).position(|w| w == b"?>")?;
    let decl = std::str::from_utf8(head.get(..end)?).ok()?;
    let mut cursor = decl;
    while let Some(pos) = cursor.find("encoding") {
        let before = cursor.get(..pos).unwrap_or("");
        let after = cursor.get(pos.saturating_add("encoding".len())..)?;
        let boundary_ok = before.is_empty()
            || before
                .as_bytes()
                .last()
                .is_some_and(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n'));
        if !boundary_ok {
            cursor = after;
            continue;
        }
        let after_eq = after
            .trim_start_matches([' ', '\t', '\r', '\n'])
            .strip_prefix('=')?;
        let val = after_eq.trim_start_matches([' ', '\t', '\r', '\n']);
        let quote = val.chars().next().filter(|&c| c == '"' || c == '\'')?;
        let rest_val = val.get(1..)?;
        let close = rest_val.find(quote)?;
        let label = rest_val.get(..close)?.trim();
        return (!label.is_empty()).then(|| label.to_owned());
    }
    None
}
