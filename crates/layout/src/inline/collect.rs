//! What an inline formatting context is made of ([`InlineItem`]) and its
//! text: white space collapsed across the items, `text-transform` applied,
//! and bidi controls put in (Blink's `InlineItemsBuilder`).

use super::content::Owner;
use super::source::TextSource;
use computed_style::{ComputedStyle, TextTransform, UnicodeBidi};
use gfx::NodeId;
use icu_segmenter::WordSegmenter;
use std::sync::Arc;

/// U+FFFC OBJECT REPLACEMENT CHARACTER: an atomic inline in the text.
pub(super) const OBJECT_REPLACEMENT: char = '\u{FFFC}';

/// Inline content in DOM order, before white space processing (Blink's
/// `InlineItem`).
pub(crate) enum InlineItem {
    /// A text node's data, with its style, what it is in, and the text node
    /// itself (`None` for text no node has: a pseudo-element's).
    Text(String, Arc<ComputedStyle>, Option<Owner>, Option<NodeId>),
    /// `<br>`, with its element.
    Break(Arc<ComputedStyle>, NodeId),
    /// Where an inline element (or pseudo-element) starts (`kOpenTag`).
    Open(Owner, Arc<ComputedStyle>),
    /// Where an inline element (or pseudo-element) ends (`kCloseTag`).
    Close(Owner, Arc<ComputedStyle>),
    /// An atomic inline: its box in the box tree (Blink's `kAtomicInline`),
    /// and its style.
    Atomic(taffy::NodeId, Arc<ComputedStyle>),
    /// An out-of-flow box, laid out by its containing block, whose static
    /// position is here (Blink's `kOutOfFlowPositioned`): its box and its
    /// style. White space collapses across it as if it weren't there.
    OutOfFlow(taffy::NodeId, Arc<ComputedStyle>),
    /// A float, placed beside the line it comes in, or below it if it
    /// doesn't fit there (Blink's `kFloating`): its box. White space
    /// collapses across it as across an out-of-flow box.
    Float(taffy::NodeId),
}

impl InlineItem {
    /// Whether white space processing would leave anything: an anonymous
    /// block is only generated around content that is.
    pub(crate) fn is_collapsible_space_only(items: &[InlineItem]) -> bool {
        items.iter().all(|item| match item {
            InlineItem::Text(text, style, ..) => {
                style.white_space_collapse.collapses_spaces()
                    && !style.white_space_collapse.preserves_newlines()
                    && text.chars().all(is_space)
            }
            InlineItem::Break(..)
            | InlineItem::Atomic(..)
            | InlineItem::OutOfFlow(..)
            | InlineItem::Float(_) => false,
            InlineItem::Open(..) | InlineItem::Close(..) => true,
        })
    }

    /// Whether it is only white space, whatever `white-space` says: a flex
    /// container makes no item around it (css-flexbox 1, "Flex Items"),
    /// even where `white-space: pre` would keep it.
    pub(crate) fn is_white_space_only(items: &[InlineItem]) -> bool {
        items.iter().all(|item| match item {
            InlineItem::Text(text, ..) => text.chars().all(is_space),
            InlineItem::Break(..)
            | InlineItem::Atomic(..)
            | InlineItem::OutOfFlow(..)
            | InlineItem::Float(_) => false,
            InlineItem::Open(..) | InlineItem::Close(..) => true,
        })
    }
}

/// CSS's document white space: space, tab, and the segment breaks.
fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c')
}

/// A byte range of the processed text, with the style and element of its
/// text, and where a text node's run is in its data.
pub(super) type RunItem<'a> = (
    std::ops::Range<usize>,
    &'a Arc<ComputedStyle>,
    Option<Owner>,
    Option<TextSource>,
);

/// The runs of the processed text, in order, covering all of it.
type Runs<'a> = Vec<RunItem<'a>>;

/// Where each open and close tag sits in the processed text: a byte offset,
/// and the tag's index in the items.
type Tags = Vec<(usize, usize)>;

/// Whether `c` is one of the bidi control characters
/// [`insert_bidi_controls`] puts in the text.
pub(super) fn is_bidi_control(c: char) -> bool {
    matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

/// The bidi control characters an inline element's `unicode-bidi` puts
/// around its content, by its `direction` (css-writing-modes 4's table;
/// Blink's `InlineItemsBuilder::EnterBidiContext`): those before its
/// start, those after its end; none for `normal`.
fn bidi_controls(style: &ComputedStyle) -> Option<(&'static str, &'static str)> {
    let rtl = style.rare_inherited.direction == computed_style::Direction::Rtl;
    let pick = |ltr: &'static str, rtl_one: &'static str| if rtl { rtl_one } else { ltr };
    Some(match style.unicode_bidi {
        UnicodeBidi::Normal => return None,
        UnicodeBidi::Embed => (pick("\u{202A}", "\u{202B}"), "\u{202C}"),
        UnicodeBidi::Isolate => (pick("\u{2066}", "\u{2067}"), "\u{2069}"),
        UnicodeBidi::BidiOverride => (pick("\u{202D}", "\u{202E}"), "\u{202C}"),
        UnicodeBidi::IsolateOverride => (
            pick("\u{2066}\u{202D}", "\u{2067}\u{202E}"),
            "\u{202C}\u{2069}",
        ),
        UnicodeBidi::Plaintext => ("\u{2068}", "\u{2069}"),
    })
}

/// A bidi control to insert: at a byte of the text, in a slot among the
/// tags there (0 before them all, `2t + 1` right before tag `t`, `2t + 2`
/// right after it, `usize::MAX` after them all), in order among those in
/// the slot (outer embeddings' openings before inner ones' and closings
/// after), with its run's style and element.
type Insertion<'a> = (
    usize,
    usize,
    usize,
    &'static str,
    &'a Arc<ComputedStyle>,
    Option<Owner>,
);

/// `text` with the bidi control characters of the inline elements'
/// `unicode-bidi` around their content (before an element's start tag,
/// after its end tag: its edges are inside), and of the block's
/// `bidi-override` or `isolate-override` around all of it (Blink's
/// `InlineItemsBuilder::EnterBidiContext`, `EnterBlock`): each a run of its
/// own, in the element's style (the block's: in none), of no text, which
/// the bidi algorithm reads and nothing maps back to the DOM. A forced
/// break ends a paragraph and the embeddings in it: they are closed before
/// it and opened again after it (css-writing-modes 3, "bidi embedding
/// breaks"; Blink's `AppendForcedBreak`). Between two forced breaks an
/// element holding no character there gets none: an empty embedding moves
/// nothing, and a line of controls alone would otherwise take the height of text
/// (Blink takes such a line for empty, `LineInfo::IsEmptyLine`). The runs
/// and tags after one move along.
pub(super) fn insert_bidi_controls<'a>(
    container: &'a Arc<ComputedStyle>,
    items: &'a [InlineItem],
    text: String,
    runs: Runs<'a>,
    tags: Tags,
) -> (String, Runs<'a>, Tags) {
    // Each embedding: where it starts and ends in the text, its tags (none
    // for the block's, and for an element open before this content or
    // after it), its controls, style and element. The block's first, then
    // in the order they open: outer before inner.
    struct Embedding<'a> {
        start: (usize, Option<usize>),
        end: (usize, Option<usize>),
        controls: (&'static str, &'static str),
        style: &'a Arc<ComputedStyle>,
        owner: Option<Owner>,
    }
    let mut embeddings: Vec<Embedding<'a>> = Vec::new();
    if matches!(
        container.unicode_bidi,
        UnicodeBidi::BidiOverride | UnicodeBidi::IsolateOverride
    ) {
        let rtl = container.rare_inherited.direction == computed_style::Direction::Rtl;
        embeddings.push(Embedding {
            start: (0, None),
            end: (text.len(), None),
            controls: (if rtl { "\u{202E}" } else { "\u{202D}" }, "\u{202C}"),
            style: container,
            owner: None,
        });
    }
    // The elements open, as their start tags are met.
    let mut open: Vec<usize> = Vec::new();
    for (index, &(at, item)) in tags.iter().enumerate() {
        match &items[item] {
            InlineItem::Open(owner, style) => {
                if let Some(controls) = bidi_controls(style) {
                    open.push(embeddings.len());
                    embeddings.push(Embedding {
                        start: (at, Some(index)),
                        end: (text.len(), None),
                        controls,
                        style,
                        owner: Some(*owner),
                    });
                }
            }
            InlineItem::Close(owner, style) => {
                if bidi_controls(style).is_none() {
                    continue;
                }
                match open
                    .iter()
                    .rposition(|&e| embeddings[e].owner == Some(*owner))
                {
                    Some(at_open) => {
                        let e = open.remove(at_open);
                        embeddings[e].end = (at, Some(index));
                    }
                    // Open before this content: from its start, outside
                    // those opened in it.
                    None => {
                        let controls = bidi_controls(style).unwrap_or(("", ""));
                        let first =
                            usize::from(!embeddings.is_empty() && embeddings[0].owner.is_none());
                        embeddings.insert(
                            first,
                            Embedding {
                                start: (0, None),
                                end: (at, Some(index)),
                                controls,
                                style,
                                owner: Some(*owner),
                            },
                        );
                        for e in &mut open {
                            *e = e.saturating_add(1);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    if embeddings.is_empty() {
        return (text, runs, tags);
    }
    let mut inserted: Vec<Insertion<'a>> = Vec::new();
    let tag_slot = |tag: usize, after: bool| {
        tag.saturating_mul(2)
            .saturating_add(1)
            .saturating_add(usize::from(after))
    };
    // The paragraphs, between forced breaks.
    let mut paragraphs: Vec<(usize, usize)> = Vec::new();
    let mut from = 0;
    for (newline, _) in text.match_indices('\n') {
        paragraphs.push((from, newline));
        from = newline.saturating_add(1);
    }
    paragraphs.push((from, text.len()));
    for (depth, embedding) in embeddings.iter().enumerate() {
        let (open, close) = embedding.controls;
        for &(from, to) in &paragraphs {
            let start = embedding.start.0.max(from);
            let end = embedding.end.0.min(to);
            if start >= end {
                continue;
            }
            let (slot, order) = match embedding.start {
                (at, Some(tag)) if at == start => (tag_slot(tag, false), 0),
                _ => (0, depth),
            };
            inserted.push((start, slot, order, open, embedding.style, embedding.owner));
            let (slot, order) = match embedding.end {
                (at, Some(tag)) if at == end => (tag_slot(tag, true), 0),
                _ => (usize::MAX, usize::MAX.saturating_sub(depth)),
            };
            inserted.push((end, slot, order, close, embedding.style, embedding.owner));
        }
    }
    if inserted.is_empty() {
        return (text, runs, tags);
    }
    inserted.sort_by_key(|&(at, slot, order, ..)| (at, slot, order));
    // The bytes inserted before each insertion, and in all.
    let mut before: Vec<usize> = Vec::with_capacity(inserted.len().saturating_add(1));
    before.push(0);
    for &(.., control, _, _) in &inserted {
        before.push(
            before
                .last()
                .map_or(0, |&sum| sum.saturating_add(control.len())),
        );
    }
    // The bytes inserted at or before each point: a text byte comes after
    // every insertion at its offset, a tag after those in slots before it.
    let shift_at = |byte: usize, tag: Option<usize>| -> usize {
        let first = inserted.partition_point(|&(at, ..)| at < byte);
        let at_byte = inserted[first..]
            .iter()
            .take_while(|&&(at, ..)| at == byte)
            .filter(|&&(_, slot, ..)| match tag {
                Some(tag) => slot <= tag_slot(tag, false),
                None => byte < text.len(),
            })
            .count();
        before[first.saturating_add(at_byte)]
    };
    let mut new_text = String::with_capacity(text.len().saturating_add(16));
    let mut new_runs: Runs<'a> = Vec::with_capacity(runs.len().saturating_add(inserted.len()));
    let mut copied = 0;
    for &(at, _, _, control, style, owner) in &inserted {
        new_text.push_str(&text[copied..at]);
        copied = at;
        let start = new_text.len();
        new_text.push_str(control);
        new_runs.push((start..new_text.len(), style, owner, None));
    }
    new_text.push_str(&text[copied..]);
    for (range, style, owner, source) in runs {
        let source = source.map(|source| {
            source.moved(|byte| base::numerics::saturated_cast(shift_at(byte as usize, None)))
        });
        // Cut where controls go inside it, around a forced break (a
        // preserved newline); the pieces keep its source.
        let mut from = range.start;
        let mut source = source;
        for &(at, ..) in &inserted {
            if from < at && at < range.end {
                let start = from.saturating_add(shift_at(from, None));
                let end = start.saturating_add(at.saturating_sub(from));
                new_runs.push((start..end, style, owner, source.clone()));
                from = at;
            }
        }
        let start = from.saturating_add(shift_at(from, None));
        let end = start.saturating_add(range.end.saturating_sub(from));
        new_runs.push((start..end, style, owner, source.take()));
    }
    new_runs.sort_by_key(|(range, ..)| range.start);
    let new_tags = tags
        .iter()
        .enumerate()
        .map(|(index, &(at, item))| (at.saturating_add(shift_at(at, Some(index))), item))
        .collect();
    (new_text, new_runs, new_tags)
}

/// Runs phase-I white-space collapsing and `text-transform` on `items`,
/// returning only the text from runs whose computed `visibility` is `visible`.
/// Used by `inner_text` for unboxed `<option>` subtrees inside a menu-list
/// `<select>`.
pub(crate) fn collapsed_visible_text(items: &[InlineItem]) -> String {
    let Some((text, runs, _)) = collapse_white_space(items) else {
        return String::new();
    };
    let mut out = String::new();
    for (range, style, ..) in runs {
        if style.visibility == computed_style::Visibility::Visible {
            out.push_str(&text[range]);
        }
    }
    out
}

/// css-text's white space processing, phase I, across element boundaries
/// (like Blink's `InlineItemsBuilder`): the processed text, where `\n` is
/// a forced break, the byte range each item's style covers, and where each
/// tag is. `None` if nothing is left.
///
/// Collapsible spaces fold into one space and are removed at the start of
/// a line and at the end of the content; spaces right before a forced
/// break go too. Spaces left at the end of a wrapped line hang, which
/// breaking the lines handles. Tags are transparent to all of this:
/// `a <b> b` keeps the first space, before the tag, and a removed space
/// takes no tag with it.
pub(super) fn collapse_white_space(items: &[InlineItem]) -> Option<(String, Runs<'_>, Tags)> {
    let collapsed = collapse_white_space_by(items, true);
    #[cfg(debug_assertions)]
    {
        let each = collapse_white_space_by(items, false);
        let same = match (&collapsed, &each) {
            (None, None) => true,
            (Some((text, runs, tags)), Some((each_text, each_runs, each_tags))) => {
                text == each_text
                    && tags == each_tags
                    && runs.len() == each_runs.len()
                    && runs.iter().zip(each_runs).all(|(run, each)| {
                        run.0 == each.0
                            && Arc::ptr_eq(run.1, each.1)
                            && run.2 == each.2
                            && run.3 == each.3
                    })
            }
            _ => false,
        };
        debug_assert!(
            same,
            "text taken a stretch at a time isn't the text taken a character at a time"
        );
    }
    collapsed
}

/// How many bytes `text` starts with that collapsing keeps as they are,
/// each one byte of the processed text for one UTF-16 unit of the data:
/// ASCII characters that are no white space, and the single spaces between
/// two of them. Such a space is kept under every `white-space`: collapsed
/// with nothing, as it follows a character that is none and is at no
/// line's start, or preserved. So words are taken a sentence at a time.
fn kept_ascii(text: &[u8]) -> usize {
    let plain = |byte: u8| byte.is_ascii() && !is_space(char::from(byte));
    let mut kept = 0_usize;
    loop {
        let rest = text.get(kept..).unwrap_or_default();
        kept = kept.saturating_add(
            rest.iter()
                .position(|&byte| !plain(byte))
                .unwrap_or(rest.len()),
        );
        match text.get(kept..) {
            Some([b' ', next, ..]) if kept != 0 && plain(*next) => kept = kept.saturating_add(1),
            _ => return kept,
        }
    }
}

/// [`collapse_white_space`], with the characters nothing is done to taken a
/// stretch at a time (`stretches`), or each character on its own.
fn collapse_white_space_by(
    items: &[InlineItem],
    stretches: bool,
) -> Option<(String, Runs<'_>, Tags)> {
    // As much room as the items' text: most of it is kept, and each
    // character as it is. Only room asked for: saturating changes nothing.
    let room = items.iter().fold(0_usize, |room, item| match item {
        InlineItem::Text(data, ..) => room.saturating_add(data.len()),
        _ => room.saturating_add(1),
    });
    let mut out = Collapsed {
        items,
        text: String::with_capacity(room),
        runs: Vec::new(),
        tags: Vec::new(),
        last_item: usize::MAX,
    };
    // Whether the last character is a space that collapsing produced.
    let mut last_collapsible = false;
    // At the start of a line, collapsible spaces are removed.
    let mut line_start = true;
    // The character before the current text, for `capitalize` (Blink's
    // `Capitalize` takes it too): a word going on from the previous text
    // node isn't a new one. A break or an atomic inline starts one.
    let mut previous: Option<char> = None;
    for (index, item) in items.iter().enumerate() {
        match item {
            InlineItem::Text(data, style, ..) => {
                let ws = style.white_space_collapse;
                let transform = style.text_transform;
                let word_starts =
                    (transform == TextTransform::Capitalize).then(|| word_starts(data, previous));
                // `-webkit-text-security` draws every character as its
                // mask, spaces too (Blink's `LayoutText::SecureText`).
                let mask = style.rare_inherited.text_security.mask();
                let mut utf16 = 0;
                // Text that is neither masked nor transformed has most of
                // its characters kept as they are: those between two white
                // spaces are taken at once (Blink's `InlineItemsBuilder`
                // appends the text between collapsible spaces whole).
                let plain = stretches && mask.is_none() && transform == TextTransform::None;
                let mut rest: &str = &data[..];
                let mut next_byte = 0_usize;
                loop {
                    if plain {
                        let kept = kept_ascii(rest.as_bytes());
                        if kept != 0 {
                            let (stretch, after) = rest.split_at(kept);
                            out.push_kept_ascii(stretch, index, utf16);
                            utf16 = utf16.saturating_add(base::numerics::saturated_cast(kept));
                            next_byte = next_byte.saturating_add(kept);
                            rest = after;
                            last_collapsible = false;
                            line_start = false;
                        }
                    }
                    let mut chars = rest.chars();
                    let Some(c) = chars.next() else {
                        break;
                    };
                    rest = chars.as_str();
                    let byte = next_byte;
                    next_byte = next_byte.saturating_add(c.len_utf8());
                    let at = utf16;
                    #[expect(
                        clippy::arithmetic_side_effects,
                        clippy::cast_possible_truncation,
                        reason = "a character is one or two UTF-16 units, and a text node's \
                                  data past u32 of them is past 8 GB"
                    )]
                    {
                        utf16 += c.len_utf16() as u32;
                    }
                    if let Some(mask) = mask {
                        out.push(mask, index, at, utf16);
                        last_collapsible = false;
                        line_start = false;
                        continue;
                    }
                    if c == '\r' {
                        continue;
                    }
                    if c == '\n' && ws.preserves_newlines() {
                        if last_collapsible {
                            out.pop();
                        }
                        out.push('\n', index, at, utf16);
                        last_collapsible = false;
                        line_start = true;
                    } else if is_space(c) && ws.collapses_spaces() {
                        if !last_collapsible && !line_start {
                            out.push(' ', index, at, utf16);
                            last_collapsible = true;
                        }
                    } else {
                        // A preserved space or tab, or any other character,
                        // as `text-transform` writes it: every character a
                        // case mapping expands it to maps to it.
                        let c = if c == '\n' { ' ' } else { c };
                        let starts_word = word_starts
                            .as_ref()
                            .is_some_and(|starts| starts.binary_search(&byte).is_ok());
                        for c in transformed(c, transform, starts_word) {
                            out.push(c, index, at, utf16);
                        }
                        last_collapsible = false;
                        line_start = false;
                    }
                }
                out.end_text(index, utf16);
                if let Some(last) = data.chars().next_back() {
                    previous = Some(last);
                }
            }
            InlineItem::Break(..) => {
                if last_collapsible {
                    out.pop();
                }
                out.push('\n', index, 0, 0);
                last_collapsible = false;
                line_start = true;
                previous = None;
            }
            // Spaces collapse across an out-of-flow box (Blink's
            // `InlineItemsBuilder` leaves it out of white space processing).
            InlineItem::Open(..)
            | InlineItem::Close(..)
            | InlineItem::OutOfFlow(..)
            | InlineItem::Float(_) => out.tags.push((out.text.len(), index)),
            // Content: spaces around it don't collapse into each other.
            // Inline layout tracks an in-flow box via the object replacement
            // character at its place in the text (Blink's `InlineItemsBuilder`
            // appends one too), so every offset indexes into the shaped text.
            InlineItem::Atomic(..) => {
                out.tags.push((out.text.len(), index));
                out.push(OBJECT_REPLACEMENT, index, 0, 0);
                last_collapsible = false;
                line_start = false;
                previous = None;
            }
        }
    }
    if last_collapsible {
        out.pop();
    }
    // Nothing to lay out: no text, no atomic inline (one alone still
    // makes a line), and no out-of-flow box or float to place.
    if out.text.is_empty()
        && !out.tags.iter().any(|&(_, item)| {
            matches!(
                items[item],
                InlineItem::Atomic(..) | InlineItem::OutOfFlow(..) | InlineItem::Float(_)
            )
        })
    {
        return None;
    }
    Some((out.text, out.runs, out.tags))
}

/// The processed text as [`collapse_white_space`] writes it, a character at
/// a time: the text, the run of each item that has characters left in it,
/// and where each tag is.
struct Collapsed<'a> {
    items: &'a [InlineItem],
    text: String,
    runs: Runs<'a>,
    tags: Tags,
    /// The item of the last character, while that item's run is the last
    /// one: its next character goes on with the run.
    last_item: usize,
}

impl Collapsed<'_> {
    /// Adds `c`, of `item`, which stands for `from..to` of the item's text
    /// (UTF-16).
    fn push(&mut self, c: char, item: usize, from: u32, to: u32) {
        let start = self.text.len();
        self.text.push(c);
        // An atomic inline's placeholder character belongs to its own
        // `PreparedItem::Atomic`, not a text run.
        if matches!(self.items[item], InlineItem::Atomic(..)) {
            self.last_item = item;
            return;
        }
        self.extend_run(item, start);
        if let Some((.., Some(source))) = self.runs.last_mut() {
            #[expect(
                clippy::cast_possible_truncation,
                reason = "a byte offset into the text: past u32 only past 4 GB of it"
            )]
            let start = start as u32;
            source.push(start, from, to);
        }
        self.last_item = item;
    }

    /// Adds `kept`, ASCII characters of the text `item` from `from` of its
    /// data (UTF-16) on, each kept as it is: what [`Self::push`] does given
    /// each in turn.
    fn push_kept_ascii(&mut self, kept: &str, item: usize, from: u32) {
        let start = self.text.len();
        self.text.push_str(kept);
        self.extend_run(item, start);
        if let Some((.., Some(source))) = self.runs.last_mut() {
            source.push_ascii(
                base::numerics::saturated_cast(start),
                from,
                base::numerics::saturated_cast(kept.len()),
            );
        }
        self.last_item = item;
    }

    /// The text from `start` on, just added, is `item`'s: its run goes on,
    /// or starts.
    fn extend_run(&mut self, item: usize, start: usize) {
        match self.runs.last_mut() {
            Some((range, ..)) if item == self.last_item => range.end = self.text.len(),
            // A new run: its item's text node, and the length of its data
            // (counted once a run, not once a character).
            _ => {
                let (style, node, source) = match &self.items[item] {
                    InlineItem::Text(_, style, node, text_node) => {
                        // The length of its data is known once all of it
                        // is read (`end_text`).
                        let source = text_node.map(|node| TextSource::new(node, 0));
                        (style, *node, source)
                    }
                    InlineItem::Break(style, _) => (style, None, None),
                    InlineItem::Open(..)
                    | InlineItem::Close(..)
                    | InlineItem::Atomic(..)
                    | InlineItem::OutOfFlow(..)
                    | InlineItem::Float(_) => {
                        unreachable!("tags and boxes have no run")
                    }
                };
                self.runs
                    .push((start..self.text.len(), style, node, source));
            }
        }
    }

    /// Text `item` is read to its end, `length` UTF-16 units of data: the
    /// run it has now, the last, is of a text node that long. (A run of
    /// its that a removed space left empty is gone, and one is made again
    /// for what it keeps after: it has one at most.)
    fn end_text(&mut self, item: usize, length: u32) {
        if self.last_item == item
            && let Some((.., Some(source))) = self.runs.last_mut()
        {
            source.length = length;
        }
    }

    /// Removes the last character, a space that collapsing produced: tags
    /// after it move back with it, and a run left with nothing goes, so
    /// that no run points at text that isn't its own.
    fn pop(&mut self) {
        let popped = self.text.pop();
        debug_assert_eq!(popped, Some(' '), "only a collapsible space is removed");
        // The space is a text's, so the last run's: nothing made a run
        // after it.
        if let Some((range, .., source)) = self.runs.last_mut() {
            range.end = self.text.len();
            if let Some(source) = source {
                source.pop();
            }
            if range.start == range.end {
                self.runs.pop();
                // Whatever comes next starts a run, the same item's too.
                self.last_item = usize::MAX;
            }
        }
        for tag in &mut self.tags {
            tag.0 = tag.0.min(self.text.len());
        }
    }
}

/// Where the words of `data` start, as byte offsets (UAX #29's word
/// boundaries, with `previous`, the character before `data`, in front so a
/// word going on from it isn't a start): `capitalize` uppercases the first
/// character of each, as Blink's `Capitalize` does.
fn word_starts(data: &str, previous: Option<char>) -> Vec<usize> {
    let (text, offset) = match previous {
        Some(previous) => (format!("{previous}{data}"), previous.len_utf8()),
        None => (data.to_owned(), 0),
    };
    let mut starts = Vec::new();
    let mut start: usize = 0;
    for end in WordSegmenter::new_dictionary(Default::default()).segment_str(&text) {
        if end == 0 {
            continue;
        }
        if let Some(start) = start.checked_sub(offset) {
            starts.push(start);
        }
        start = end;
    }
    starts
}

/// `c` as `text-transform` writes it: itself, or the characters its case
/// mapping gives (`ß` uppercases to `SS`).
fn transformed(c: char, transform: TextTransform, starts_word: bool) -> CaseChars {
    match transform {
        TextTransform::Uppercase => CaseChars::Upper(c.to_uppercase()),
        TextTransform::Capitalize if starts_word => CaseChars::Upper(c.to_uppercase()),
        TextTransform::Lowercase => CaseChars::Lower(c.to_lowercase()),
        TextTransform::None | TextTransform::Capitalize => CaseChars::Same(Some(c)),
    }
}

enum CaseChars {
    Same(Option<char>),
    Upper(std::char::ToUppercase),
    Lower(std::char::ToLowercase),
}

impl Iterator for CaseChars {
    type Item = char;

    fn next(&mut self) -> Option<char> {
        match self {
            Self::Same(c) => c.take(),
            Self::Upper(chars) => chars.next(),
            Self::Lower(chars) => chars.next(),
        }
    }
}

#[cfg(test)]
mod tests {
    use computed_style::WhiteSpace::{self, *};

    use super::*;
    use crate::inline::content::Owner;

    fn style(white_space: WhiteSpace) -> Arc<ComputedStyle> {
        let (white_space_collapse, text_wrap_mode) = white_space.longhands();
        Arc::new(ComputedStyle {
            white_space_collapse,
            text_wrap_mode,
            ..ComputedStyle::initial()
        })
    }

    fn text(ws: WhiteSpace, data: &str) -> InlineItem {
        InlineItem::Text(data.into(), style(ws), None, None)
    }

    /// The processed text, and each run's text.
    fn collapse(items: &[InlineItem]) -> Option<(String, Vec<String>)> {
        let (text, runs, _) = collapse_white_space(items)?;
        let runs = runs
            .iter()
            .map(|(r, ..)| text[r.clone()].to_owned())
            .collect();
        Some((text, runs))
    }

    /// The processed text with each tag shown as `<n>` or `</n>`.
    fn with_tags(items: &[InlineItem]) -> String {
        let (text, _, tags) = collapse_white_space(items).unwrap();
        let mut out = String::new();
        let mut rest = 0;
        for (offset, item) in tags {
            out.push_str(&text[rest..offset]);
            rest = offset;
            out.push_str(&match &items[item] {
                InlineItem::Open(..) => format!("<{item}>"),
                InlineItem::Close(..) => format!("</{item}>"),
                _ => unreachable!(),
            });
        }
        out.push_str(&text[rest..]);
        out
    }

    fn open() -> InlineItem {
        InlineItem::Open(Owner::element(NodeId::from_raw(1)), style(Normal))
    }

    fn close() -> InlineItem {
        InlineItem::Close(Owner::element(NodeId::from_raw(1)), style(Normal))
    }

    fn transformed_text(transform: TextTransform, data: &str) -> InlineItem {
        let style = Arc::new(ComputedStyle {
            text_transform: transform,
            ..ComputedStyle::initial()
        });
        InlineItem::Text(data.into(), style, None, None)
    }

    /// `text-transform` as css-text 3 has it: `uppercase` and `lowercase`
    /// with the full case mappings (`ß` to `SS`), `capitalize` the first
    /// character of each word (after punctuation too), a word going on
    /// from the previous text node not starting again; a break starts
    /// one.
    #[test]
    fn text_is_transformed() {
        use TextTransform::*;
        let one = |transform, data: &str| collapse(&[transformed_text(transform, data)]).unwrap().0;
        assert_eq!(one(Uppercase, "straße"), "STRASSE");
        assert_eq!(one(Lowercase, "ÀB"), "àb");
        assert_eq!(
            one(Capitalize, "hello  world-wide (x) 3rd"),
            "Hello World-Wide (X) 3rd"
        );
        assert_eq!(
            collapse(&[
                transformed_text(Capitalize, "he"),
                transformed_text(Capitalize, "llo wor"),
                transformed_text(Capitalize, "ld"),
            ])
            .unwrap()
            .0,
            "Hello World"
        );
        assert_eq!(
            collapse(&[
                transformed_text(Capitalize, "a"),
                InlineItem::Break(style(Normal), NodeId::from_raw(9)),
                transformed_text(Capitalize, "b"),
            ])
            .unwrap()
            .0,
            "A\nB"
        );
    }

    /// A character a case mapping expands maps to its source: each
    /// character produced has the source character's offsets.
    #[test]
    fn an_expanded_character_keeps_its_source() {
        let style = Arc::new(ComputedStyle {
            text_transform: TextTransform::Uppercase,
            ..ComputedStyle::initial()
        });
        let items = [InlineItem::Text(
            "aß".into(),
            style,
            None,
            Some(NodeId::from_raw(1)),
        )];
        let (text, runs, _) = collapse_white_space(&items).unwrap();
        assert_eq!(text, "ASS");
        let source = runs[0].3.as_ref().unwrap();
        assert_eq!(source.kept_chars(), [(0, 0, 1), (1, 1, 2), (2, 1, 2)]);
        assert_eq!(source.length, 2);
    }

    /// Text that collapsing keeps as it is is taken a sentence at a time:
    /// words, and the single spaces between two of them.
    #[test]
    fn words_and_the_single_spaces_between_them_are_kept_at_once() {
        let kept = |text: &str| kept_ascii(text.as_bytes());
        assert_eq!(kept("ab cd e"), 7);
        assert_eq!(kept(""), 0);
        // Not a space before another, nor one the text ends or starts
        // with: what becomes of those follows from what is around them.
        assert_eq!(kept("ab  cd"), 2);
        assert_eq!(kept("ab cd "), 5);
        assert_eq!(kept(" ab"), 0);
        // Nor other white space, nor a space before a longer character,
        // which is no part of it.
        assert_eq!(kept("ab\tcd"), 2);
        assert_eq!(kept("a\nb"), 1);
        assert_eq!(kept("ab \u{E9}"), 2);
        assert_eq!(kept("ab c\u{E9}"), 4);
    }

    /// A run's source knows how long its text node's data is, in UTF-16:
    /// all of it, what collapsed away and what is past the last kept too.
    #[test]
    fn a_run_s_source_has_the_length_of_its_text_node_s_data() {
        let text = |data: &str, white_space, node| {
            InlineItem::Text(
                data.into(),
                style(white_space),
                None,
                Some(NodeId::from_raw(node)),
            )
        };
        let items = [
            text("a", Normal, 1),
            // Its space is removed before the break, and with it the run
            // it had: the one made after is the one that has the length.
            text(" \nb", PreLine, 2),
            text(" \u{1F600} c  ", Normal, 3),
        ];
        let (collapsed, runs, _) = collapse_white_space(&items).unwrap();
        assert_eq!(collapsed, "a\nb \u{1F600} c");
        let lengths: Vec<u32> = runs
            .iter()
            .map(|run| run.3.as_ref().unwrap().length)
            .collect();
        assert_eq!(lengths, [1, 3, 7]);

        // A text none of which is kept has no run: the run before it is
        // another text node's, as long as that one's data still.
        let items = [text("a ", Normal, 1), text("   ", Normal, 2)];
        let (collapsed, runs, _) = collapse_white_space(&items).unwrap();
        assert_eq!((collapsed.as_str(), runs.len()), ("a", 1));
        assert_eq!(runs[0].3.as_ref().unwrap().length, 2);
    }

    #[test]
    fn tags_keep_their_place_through_collapsing() {
        // `a <b> b</b>`: the space before the tag stays, the one after goes.
        assert_eq!(
            with_tags(&[text(Normal, "a "), open(), text(Normal, " b"), close()]),
            "a <1>b</3>"
        );
        // A space right before a close tag stays inside the element.
        assert_eq!(
            with_tags(&[open(), text(Normal, "a "), close(), text(Normal, " b")]),
            "<0>a </2>b"
        );
        // Spaces removed at the end, or before a forced break, don't take
        // the tags after them along.
        assert_eq!(
            with_tags(&[text(Normal, "a "), close(), open()]),
            "a</1><2>"
        );
        let br = InlineItem::Break(style(Normal), NodeId::from_raw(9));
        assert_eq!(
            with_tags(&[text(Normal, "a "), close(), br, text(Normal, "b")]),
            "a</1>\nb"
        );
        // Tags alone are nothing to lay out.
        assert!(InlineItem::is_collapsible_space_only(&[open(), close()]));
    }

    /// A text with a text node: its run keeps where each character is in
    /// the node's data.
    fn node_text(ws: WhiteSpace, data: &str, node: u32) -> InlineItem {
        InlineItem::Text(data.into(), style(ws), None, Some(NodeId::from_raw(node)))
    }

    /// Each run's byte range, its text node and its characters' places.
    fn runs_of(items: &[InlineItem]) -> (String, Vec<RunPlaces>) {
        let (text, runs, _) = collapse_white_space(items).unwrap();
        let runs = runs
            .into_iter()
            .map(|(range, _, _, source)| {
                let (node, chars) =
                    source.map_or((None, Vec::new()), |s| (Some(s.node), s.kept_chars()));
                (range, node, chars)
            })
            .collect();
        (text, runs)
    }

    type RunPlaces = (std::ops::Range<usize>, Option<NodeId>, Vec<(u32, u32, u32)>);

    #[test]
    fn a_removed_space_leaves_the_runs_with_their_own_text() {
        let n = |raw| Some(NodeId::from_raw(raw));
        let br = || InlineItem::Break(style(Normal), NodeId::from_raw(9));

        // The space ends a run that goes on without it: the run is shorter,
        // and has no place for the space.
        let (text, runs) = runs_of(&[node_text(Normal, "a ", 1), br(), node_text(Normal, "b", 2)]);
        assert_eq!(text, "a\nb");
        assert_eq!(
            runs,
            [
                (0..1, n(1), vec![(0, 0, 1)]),
                (1..2, None, vec![]),
                (2..3, n(2), vec![(2, 0, 1)]),
            ]
        );

        // The space is all of a run: the run goes, and the text after the
        // break is a run of its own, not the removed one's.
        let (text, runs) = runs_of(&[
            node_text(Normal, "a", 1),
            node_text(Normal, " ", 2),
            br(),
            node_text(Normal, "b", 3),
        ]);
        assert_eq!(text, "a\nb");
        assert_eq!(
            runs,
            [
                (0..1, n(1), vec![(0, 0, 1)]),
                (1..2, None, vec![]),
                (2..3, n(3), vec![(2, 0, 1)]),
            ]
        );

        // A text whose first space is removed by its own preserved newline
        // starts again at the newline, with the places of what it kept.
        let (text, runs) = runs_of(&[node_text(Normal, "a", 1), node_text(PreLine, " \nb", 2)]);
        assert_eq!(text, "a\nb");
        assert_eq!(
            runs,
            [
                (0..1, n(1), vec![(0, 0, 1)]),
                (1..3, n(2), vec![(1, 1, 2), (2, 2, 3)]),
            ]
        );

        // The space of the text before, removed by the next text's newline
        // before that text has any character.
        let (text, runs) = runs_of(&[node_text(Normal, "a ", 1), node_text(PreLine, "\nb", 2)]);
        assert_eq!(text, "a\nb");
        assert_eq!(
            runs,
            [
                (0..1, n(1), vec![(0, 0, 1)]),
                (1..3, n(2), vec![(1, 0, 1), (2, 1, 2)]),
            ]
        );

        // At the end of the content, with characters of two and three
        // bytes before it: byte offsets, and UTF-16 places.
        let (text, runs) = runs_of(&[node_text(Normal, "\u{E9}\u{2014}\u{1F600} ", 1)]);
        assert_eq!(text, "\u{E9}\u{2014}\u{1F600}");
        assert_eq!(runs, [(0..9, n(1), vec![(0, 0, 1), (2, 1, 2), (5, 2, 4)])]);

        // A run that is all a space at the end of the content goes.
        let (text, runs) = runs_of(&[node_text(Normal, "a", 1), node_text(Normal, " ", 2)]);
        assert_eq!(text, "a");
        assert_eq!(runs, [(0..1, n(1), vec![(0, 0, 1)])]);
    }

    #[test]
    fn tags_are_at_bytes_of_the_text() {
        // After characters of two and three bytes.
        assert_eq!(
            with_tags(&[
                text(Normal, "\u{E9}\u{2014} "),
                open(),
                text(Normal, "b"),
                close()
            ]),
            "\u{E9}\u{2014} <1>b</3>"
        );
        let (_, _, tags) = collapse_white_space(&[
            text(Normal, "\u{E9}\u{2014} "),
            open(),
            text(Normal, "b"),
            close(),
        ])
        .unwrap();
        assert_eq!(tags, [(6, 1), (7, 3)]);
        // Tags after a removed space move back to where the text ends,
        // those before it stay.
        let br = InlineItem::Break(style(Normal), NodeId::from_raw(9));
        let (text, _, tags) = collapse_white_space(&[
            open(),
            text(Normal, "\u{E9} "),
            close(),
            open(),
            br,
            close(),
        ])
        .unwrap();
        assert_eq!(text, "\u{E9}\n");
        assert_eq!(tags, [(0, 0), (2, 2), (2, 3), (3, 5)]);
    }

    #[test]
    fn collapsing_spaces() {
        assert_eq!(collapse(&[text(Normal, "  a \t\n  b  ")]).unwrap().0, "a b");
        // Across element boundaries: a space after a space goes, wherever
        // it is.
        let (all, runs) =
            collapse(&[text(Normal, "a "), text(Normal, " b"), text(Normal, " c ")]).unwrap();
        assert_eq!(all, "a b c");
        assert_eq!(runs, ["a ", "b", " c"]);
        // Nothing left.
        assert!(collapse(&[text(Normal, " \n "), text(Nowrap, "\t")]).is_none());
    }

    #[test]
    fn preserving_spaces_and_newlines() {
        assert_eq!(
            collapse(&[text(Pre, "  a  \n b ")]).unwrap().0,
            "  a  \n b "
        );
        assert_eq!(collapse(&[text(PreWrap, "a\r\nb")]).unwrap().0, "a\nb");
        // pre-line keeps newlines but not the spaces around them.
        assert_eq!(collapse(&[text(PreLine, " a  \n  b ")]).unwrap().0, "a\nb");
        // A collapsible space after a preserved one stays.
        assert_eq!(
            collapse(&[text(Pre, "a "), text(Normal, " b")]).unwrap().0,
            "a  b"
        );
    }

    #[test]
    fn forced_breaks() {
        let br = InlineItem::Break(style(Normal), NodeId::from_raw(9));
        let (all, runs) = collapse(&[text(Normal, "a "), br, text(Normal, " b")]).unwrap();
        // The space before the break and after it (line start) both go.
        assert_eq!(all, "a\nb");
        assert_eq!(runs, ["a", "\n", "b"]);
        assert!(!InlineItem::is_collapsible_space_only(&[
            InlineItem::Break(style(Normal), NodeId::from_raw(9))
        ]));
        assert!(InlineItem::is_collapsible_space_only(&[text(
            Normal, " \n "
        )]));
        assert!(!InlineItem::is_collapsible_space_only(&[text(Pre, " ")]));
    }
}
