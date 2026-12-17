//! Where a run of the processed text is in its text node's data (Blink's
//! `OffsetMapping`, for one node).

use crate::fragment::TextCluster;
use gfx::NodeId;

/// Where a text node's run is in its data (Blink's `OffsetMapping`, for one
/// node): the characters the run kept, in order, as stretches of ones that
/// follow one another alike (Blink's `OffsetMappingUnit`); white space that
/// collapsed away is in none. And the data's length in UTF-16.
#[derive(Clone, PartialEq)]
pub(crate) struct TextSource {
    pub(super) node: NodeId,
    kept: Vec<Kept>,
    pub(super) length: u32,
}

/// Kept characters that follow one another alike: each starts `stride`
/// bytes of the processed text after the one before, and stands for the
/// `units` UTF-16 units of the data after the one before's. Text that was
/// neither collapsed nor transformed is one of these for as long as its
/// characters are as long as one another: all of an ASCII text node.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Kept {
    /// Its first character's byte offset, and where that one starts in the
    /// data.
    byte: u32,
    start: u32,
    count: u32,
    /// Zero while it is one character.
    stride: u16,
    units: u16,
}

impl Kept {
    /// Its last character's byte offset.
    fn last_byte(&self) -> u32 {
        self.byte.saturating_add(
            self.count
                .saturating_sub(1)
                .saturating_mul(u32::from(self.stride)),
        )
    }

    /// Where its character `index` starts in the data: for its count,
    /// where its last ends.
    fn start_of(&self, index: u32) -> u32 {
        self.start
            .saturating_add(index.saturating_mul(u32::from(self.units)))
    }

    fn end(&self) -> u32 {
        self.start_of(self.count)
    }
}

/// A run's text node and the part of its data the run stands for
/// (`TextFragment::source`).
type RunSource = Option<(NodeId, std::ops::Range<u32>)>;

impl TextSource {
    /// Of `node`, whose data is `length` UTF-16 units, with no character
    /// kept yet.
    pub(super) fn new(node: NodeId, length: u32) -> Self {
        Self {
            node,
            kept: Vec::new(),
            length,
        }
    }

    /// Keeps a character at `byte`, after those kept, which stands for
    /// `from..to` of the data: one more of the last stretch when it follows
    /// that one's last as they follow one another.
    pub(super) fn push(&mut self, byte: u32, from: u32, to: u32) {
        // A character is one or two units of the data.
        let units: u16 = base::numerics::saturated_cast(to.saturating_sub(from));
        if let Some(last) = self.kept.last_mut()
            && last.units == units
            && last.end() == from
            && let Some(stride) = byte
                .checked_sub(last.last_byte())
                .and_then(|stride| u16::try_from(stride).ok())
            && stride != 0
            && (last.count == 1 || last.stride == stride)
        {
            last.stride = stride;
            last.count = last.count.saturating_add(1);
            return;
        }
        self.kept.push(Kept {
            byte,
            start: from,
            count: 1,
            stride: 0,
            units,
        });
    }

    /// Keeps `count` ASCII characters, the first at `byte` of the processed
    /// text for unit `from` of the data: what [`Self::push`] does given
    /// each in turn.
    pub(super) fn push_ascii(&mut self, byte: u32, from: u32, count: u32) {
        // The first two as any character is. After them the last stretch
        // is of characters a byte and a unit apart, or is the second alone:
        // either way the rest go on with it.
        let singly = count.min(2);
        for nth in 0..singly {
            let unit = from.saturating_add(nth);
            self.push(byte.saturating_add(nth), unit, unit.saturating_add(1));
        }
        let rest = count.saturating_sub(singly);
        if rest != 0
            && let Some(last) = self.kept.last_mut()
        {
            last.stride = 1;
            last.count = last.count.saturating_add(rest);
        }
    }

    /// Takes the last kept character away.
    pub(super) fn pop(&mut self) {
        if let Some(last) = self.kept.last_mut() {
            last.count = last.count.saturating_sub(1);
            match last.count {
                0 => {
                    self.kept.pop();
                }
                // As one kept alone is, so that the same characters are
                // the same stretches however they came to be kept.
                1 => last.stride = 0,
                _ => {}
            }
        }
    }

    /// The same characters, each moved `by` of its byte further into the
    /// text (bytes were inserted before them): kept again one at a time,
    /// as those moved apart are stretches of their own.
    pub(super) fn moved(&self, mut by: impl FnMut(u32) -> u32) -> Self {
        let mut moved = Self::new(self.node, self.length);
        moved.kept.reserve(self.kept.len());
        for of in &self.kept {
            for index in 0..of.count {
                let byte = of
                    .byte
                    .saturating_add(index.saturating_mul(u32::from(of.stride)));
                moved.push(
                    byte.saturating_add(by(byte)),
                    of.start_of(index),
                    of.start_of(index.saturating_add(1)),
                );
            }
        }
        moved
    }

    /// A glyph run's part of the data, in UTF-16, from where its clusters'
    /// text is (`GlyphSpan::text_range`: logical byte range; `None` without
    /// clusters). A node's runs cover all of its data: what collapsed away
    /// before a character goes with the run before it, before the first with
    /// the first, after the last with the last.
    #[expect(
        clippy::cast_possible_truncation,
        reason = "byte offsets into the text: past u32 only past 4 GB of it"
    )]
    pub(super) fn run_source(
        &self,
        text: Option<std::ops::Range<usize>>,
        hint: &mut usize,
    ) -> RunSource {
        let range = text?;
        // From where the node's run before this one was looked for
        // (`hint`): a line's run starts where the last line's ended.
        let first = self.start_at(range.start as u32, hint);
        let start = if self.kept.first().is_some_and(|of| of.start == first) {
            0
        } else {
            first
        };
        // The next character kept after the run, else the data's end.
        let end = self.start_at(range.end as u32, hint);
        Some((self.node, start..end))
    }

    /// The clusters of `span` of `shaped`, in its data (UTF-16), placed
    /// from the run's start (`TextFragment::clusters`).
    pub(crate) fn clusters(
        &self,
        span: &text::GlyphSpan,
        shaped: &text::ShapedText,
    ) -> Box<[TextCluster]> {
        let mut at = 0.0;
        // Where the last lookup ended: the clusters come in visual order, so
        // in left-to-right text each one starts where the one before ended.
        let mut hint = 0;
        let mut out = Vec::with_capacity(shaped.cluster_count_at_most(&span.cluster_range));
        span.for_each_cluster(shaped, |cluster| {
            #[expect(
                clippy::cast_possible_truncation,
                reason = "byte offsets into the text: past u32 only past 4 GB of it"
            )]
            let (first, last) = (
                cluster.text_range.start as u32,
                cluster.text_range.end as u32,
            );
            out.push(TextCluster {
                start: self.start_at(first, &mut hint),
                end: self.end_before(last, &mut hint),
                x: at,
            });
            at += cluster.advance;
        });
        out.into_boxed_slice()
    }

    /// Where `clusters`' first would start, working out that one alone.
    pub(crate) fn first_cluster_start(
        &self,
        span: &text::GlyphSpan,
        shaped: &text::ShapedText,
    ) -> Option<u32> {
        let cluster = span.first_cluster(shaped)?;
        #[expect(
            clippy::cast_possible_truncation,
            reason = "byte offsets into the text: past u32 only past 4 GB of it"
        )]
        let first = cluster.text_range.start as u32;
        Some(self.start_at(first, &mut 0))
    }

    /// Where the first character kept at or after `byte` starts in the
    /// data: the data's end past the last. Looked for from `hint`
    /// ([`Self::place_from`]).
    pub(crate) fn start_at(&self, byte: u32, hint: &mut usize) -> u32 {
        let (stretch, index) = self.place_from(byte, hint);
        self.kept
            .get(stretch)
            .map_or(self.length, |of| of.start_of(index))
    }

    /// Where the last character kept before `byte` ends in the data: the
    /// data's end when none is. Looked for from `hint`
    /// ([`Self::place_from`]).
    pub(crate) fn end_before(&self, byte: u32, hint: &mut usize) -> u32 {
        let (stretch, index) = self.place_from(byte, hint);
        match self.kept.get(stretch) {
            Some(of) if index > 0 => of.start_of(index),
            _ => stretch
                .checked_sub(1)
                .and_then(|before| self.kept.get(before))
                .map_or(self.length, Kept::end),
        }
    }

    /// UTF-16 boundary offsets of every kept character whose processed-text byte
    /// lies in `byte_start..byte_end`, followed by the cluster's ending UTF-16
    /// offset (used to subdivide multi-character ligature clusters without
    /// splitting UTF-16 surrogate pairs).
    pub(crate) fn char_offsets_in(
        &self,
        byte_start: u32,
        byte_end: u32,
    ) -> smallvec::SmallVec<[u32; 4]> {
        let mut offsets = smallvec::SmallVec::new();
        let mut hint = 0;
        let (mut stretch, mut idx) = self.place_from(byte_start, &mut hint);
        while let Some(of) = self.kept.get(stretch) {
            while idx < of.count {
                let ch_byte = of
                    .byte
                    .saturating_add(idx.saturating_mul(u32::from(of.stride)));
                if ch_byte >= byte_end {
                    break;
                }
                offsets.push(of.start_of(idx));
                idx = idx.saturating_add(1);
            }
            if idx < of.count {
                break;
            }
            stretch = stretch.saturating_add(1);
            idx = 0;
        }
        let end = self.end_before(byte_end, &mut hint);
        if offsets.is_empty() {
            offsets.push(self.start_at(byte_start, &mut 0));
        }
        if offsets.last().copied() != Some(end) {
            offsets.push(end);
        }
        offsets
    }

    /// Returns the processed-text UTF-8 byte subrange within `run_byte_range`
    /// whose source characters intersect DOM UTF-16 range
    /// `utf16_start..utf16_end`, or `None` when no kept character falls in that
    /// range.
    pub(crate) fn byte_range_for_utf16(
        &self,
        utf16_start: u32,
        utf16_end: u32,
        text: &str,
        run_byte_range: std::ops::Range<usize>,
    ) -> Option<std::ops::Range<usize>> {
        if utf16_start >= utf16_end || run_byte_range.is_empty() {
            return None;
        }
        if utf16_start == 0 && utf16_end >= self.length {
            return Some(run_byte_range);
        }
        let mut first_byte: Option<usize> = None;
        let mut last_byte_end: usize = 0;
        for of in &self.kept {
            if of.start >= utf16_end {
                break;
            }
            if of.end() <= utf16_start {
                continue;
            }
            for idx in 0..of.count {
                let ch_start = of.start_of(idx);
                if ch_start >= utf16_end {
                    break;
                }
                let ch_end = of.start_of(idx.saturating_add(1));
                let intersects = if ch_start == ch_end {
                    ch_start >= utf16_start && ch_start < utf16_end
                } else {
                    ch_start < utf16_end && ch_end > utf16_start
                };
                if !intersects {
                    continue;
                }
                let byte = usize::try_from(
                    of.byte
                        .saturating_add(idx.saturating_mul(u32::from(of.stride))),
                )
                .ok()?;
                if byte < run_byte_range.start || byte >= run_byte_range.end {
                    continue;
                }
                let ch_len = text.get(byte..)?.chars().next()?.len_utf8();
                let ch_byte_end = byte.saturating_add(ch_len).min(run_byte_range.end);
                if first_byte.is_none() {
                    first_byte = Some(byte);
                }
                last_byte_end = last_byte_end.max(ch_byte_end);
            }
        }
        first_byte.and_then(|start| (start < last_byte_end).then_some(start..last_byte_end))
    }

    /// The first character kept at or after `byte`: the stretch it is in
    /// (their number, past the last) and which of the stretch's it is.
    /// Looked for from `hint`, the stretch the last lookup found, which
    /// this one's then becomes: a line's run starts where the last line's
    /// ended, and a cluster where the one before did. A binary search of
    /// all of a long text node's characters, twice a run and twice a
    /// cluster, was most of the time its fragments and its clusters took.
    fn place_from(&self, byte: u32, hint: &mut usize) -> (usize, u32) {
        let (place, _) = self.place_and_searched(byte, *hint);
        *hint = place.0;
        place
    }

    /// [`Self::place_from`] `from`, and how many stretches were searched
    /// for it: none when it is in the one looked at first or the next.
    #[expect(
        clippy::arithmetic_side_effects,
        reason = "from - 1 only when from > 0, from + 1 and from + 2 at most a `Vec`'s length \
                  and one more, and a range's start plus a point in it"
    )]
    fn place_and_searched(&self, byte: u32, from: usize) -> ((usize, u32), usize) {
        let kept = &self.kept;
        let search = |range: std::ops::Range<usize>| {
            let searched = range.len();
            let stretch = range.start + kept[range].partition_point(|of| of.last_byte() < byte);
            (stretch, searched)
        };
        // A hint from a longer text is its end.
        let from = from.min(kept.len());
        let (stretch, searched) = match kept.get(from) {
            // Past this one: the next has it, where the lookups go on
            // through the text, or one after is searched for.
            Some(of) if of.last_byte() < byte => match kept.get(from + 1) {
                Some(next) if next.last_byte() < byte => search(from + 2..kept.len()),
                _ => (from + 1, 0),
            },
            // This one, or past the last, unless the one before has it
            // (right-to-left text): those before are searched then.
            _ if from > 0 && kept[from - 1].last_byte() >= byte => search(0..from),
            _ => (from, 0),
        };
        // A stretch's characters are its stride apart: one past its first
        // is as many strides on as cover the bytes between, and a stretch
        // of one has none past its first.
        let index = kept
            .get(stretch)
            .and_then(|of| byte.checked_sub(of.byte).map(|past| (past, of.stride)))
            .map_or(0, |(past, stride)| past.div_ceil(u32::from(stride.max(1))));
        ((stretch, index), searched)
    }

    /// Each kept character: its byte offset, and where it starts and ends
    /// in the data.
    #[cfg(test)]
    pub(super) fn kept_chars(&self) -> Vec<(u32, u32, u32)> {
        let mut chars = Vec::new();
        for of in &self.kept {
            for index in 0..of.count {
                chars.push((
                    of.byte + index * u32::from(of.stride),
                    of.start_of(index),
                    of.start_of(index + 1),
                ));
            }
        }
        chars
    }

    /// Of `node`, with `chars` kept ([`Self::kept_chars`]).
    #[cfg(test)]
    pub(super) fn of(node: NodeId, chars: &[(u32, u32, u32)], length: u32) -> Self {
        let mut source = Self::new(node, length);
        for &(byte, from, to) in chars {
            source.push(byte, from, to);
        }
        source
    }
}

#[cfg(test)]
mod tests {
    use crate::inline::collect::InlineItem;
    use computed_style::ComputedStyle;

    use std::sync::Arc;

    use super::*;
    use crate::inline::collect::collapse_white_space;

    /// Kept characters of several kinds, each by its byte offset and its
    /// part of the data: a byte each from byte 5; ones of a byte, of three
    /// and after a gap; none; one; ones white space collapsed away between;
    /// one a case mapping made two of; and ones of two units of the data.
    fn kept_of_several_kinds() -> Vec<Vec<(u32, u32, u32)>> {
        let each_a_unit = |bytes: &[u32]| -> Vec<(u32, u32, u32)> {
            (0..)
                .zip(bytes)
                .map(|(at, &byte)| (byte, at, at + 1))
                .collect()
        };
        vec![
            each_a_unit(&(5..25).collect::<Vec<_>>()),
            each_a_unit(&[5, 6, 7, 10, 13, 16, 17, 30, 31]),
            Vec::new(),
            each_a_unit(&[9]),
            vec![(0, 0, 1), (1, 1, 2), (2, 5, 6), (3, 6, 7), (4, 9, 10)],
            vec![(0, 0, 1), (1, 1, 2), (2, 1, 2), (3, 2, 3)],
            vec![(0, 0, 2), (4, 2, 4), (8, 4, 6), (12, 6, 7), (13, 7, 8)],
        ]
    }

    fn source_of(chars: &[(u32, u32, u32)]) -> TextSource {
        TextSource::of(NodeId::from_raw(1), chars, 99)
    }

    /// Each stretch's first byte, where it starts in the data, how many
    /// characters it is, how far apart and of how many units each.
    fn stretches(source: &TextSource) -> Vec<(u32, u32, u32, u16, u16)> {
        source
            .kept
            .iter()
            .map(|of| (of.byte, of.start, of.count, of.stride, of.units))
            .collect()
    }

    /// A text of text node `node`, under the initial `white-space`.
    fn node_text(data: &str, node: u32) -> InlineItem {
        let style = Arc::new(ComputedStyle::initial());
        InlineItem::Text(data.into(), style, None, Some(NodeId::from_raw(node)))
    }

    #[test]
    fn kept_characters_that_follow_one_another_alike_are_one_stretch() {
        let kinds = kept_of_several_kinds();
        let kept: Vec<_> = kinds
            .iter()
            .map(|chars| stretches(&source_of(chars)))
            .collect();
        // All of a text of a byte and a unit each.
        assert_eq!(kept[0], [(5, 0, 20, 1, 1)]);
        // Ones as far apart as one another, whatever is between them: the
        // one after two is theirs when it is as far on.
        assert_eq!(
            kept[1],
            [
                (5, 0, 3, 1, 1),
                (10, 3, 3, 3, 1),
                (17, 6, 2, 13, 1),
                (31, 8, 1, 0, 1)
            ]
        );
        assert_eq!(kept[2], []);
        assert_eq!(kept[3], [(9, 0, 1, 0, 1)]);
        // What collapsed away is between two stretches.
        assert_eq!(kept[4], [(0, 0, 2, 1, 1), (2, 5, 2, 1, 1), (4, 9, 1, 0, 1)]);
        // The second of the two a character became starts where the first
        // does in the data, not after it.
        assert_eq!(kept[5], [(0, 0, 2, 1, 1), (2, 1, 2, 1, 1)]);
        // Two units of the data each, then one each.
        assert_eq!(kept[6], [(0, 0, 3, 4, 2), (12, 6, 2, 1, 1)]);
        for chars in &kinds {
            assert_eq!(source_of(chars).kept_chars(), *chars);
        }
        // Two at one byte, which no text has, aren't a stretch: its
        // characters are told apart by their bytes.
        assert_eq!(stretches(&source_of(&[(5, 0, 1), (5, 1, 2)])).len(), 2);
        // Too far apart for a stretch to say: on its own.
        let far = [(0, 0, 1), (70_000, 1, 2), (140_000, 2, 3)];
        assert_eq!(stretches(&source_of(&far)).len(), 3);
        assert_eq!(source_of(&far).kept_chars(), far);
        // A text node's own, through collecting the text: its data kept as
        // it is, with white space collapsed, and of three bytes each.
        let kept_of = |data: &str| {
            let items = [node_text(data, 1)];
            let (_, runs, _) = collapse_white_space(&items).unwrap();
            stretches(runs[0].3.as_ref().unwrap())
        };
        assert_eq!(kept_of("hello world"), [(0, 0, 11, 1, 1)]);
        assert_eq!(
            kept_of("  hello   world "),
            [(0, 2, 6, 1, 1), (6, 10, 5, 1, 1)]
        );
        assert_eq!(kept_of("日本語"), [(0, 0, 3, 3, 1)]);
        assert_eq!(
            kept_of("a𝄞𝄞b"),
            [(0, 0, 1, 0, 1), (1, 1, 2, 4, 2), (9, 5, 1, 0, 1)]
        );
    }

    #[test]
    fn a_run_s_part_of_the_data_takes_in_what_collapsed_away_around_it() {
        // "hello world", of data with spaces that collapse away before,
        // between and after.
        let items = [node_text("  hello   world  ", 4)];
        let (text, runs, _) = collapse_white_space(&items).unwrap();
        assert_eq!(text, "hello world");
        let source = runs[0].3.as_ref().unwrap();
        let node = NodeId::from_raw(4);
        let part = |bytes: std::ops::Range<usize>| source.run_source(Some(bytes), &mut 0);
        // A run of all of it is all of the data.
        assert_eq!(part(0..11), Some((node, 0..17)));
        // Of two, the first goes up to the next character kept, past the
        // spaces that collapsed away after its own, and the second from
        // there to the data's end.
        assert_eq!(part(0..6), Some((node, 0..10)));
        assert_eq!(part(6..11), Some((node, 10..17)));
        // Inside the text, from a character to the next kept after it.
        assert_eq!(part(1..5), Some((node, 3..7)));
        assert_eq!(part(1..6), Some((node, 3..10)));
        // A run of no cluster has no part of it.
        assert_eq!(source.run_source(None, &mut 0), None);
        // Looked for from where the last run was: the hint is left at the
        // stretch its end is in.
        let mut hint = 0;
        assert_eq!(
            source.run_source(Some(0..6), &mut hint),
            Some((node, 0..10))
        );
        assert_eq!(hint, 1);
        assert_eq!(
            source.run_source(Some(6..11), &mut hint),
            Some((node, 10..17))
        );
        assert_eq!(hint, 2);
    }

    #[test]
    fn a_character_taken_away_leaves_the_stretches_of_those_before() {
        for chars in kept_of_several_kinds() {
            for left in 0..=chars.len() {
                let mut source = source_of(&chars);
                for _ in left..chars.len() {
                    source.pop();
                }
                // The same as those kept alone: equal, to compare two
                // fragments' sources by.
                assert!(source == source_of(&chars[..left]), "{chars:?} {left}");
                assert_eq!(source.kept_chars(), chars[..left]);
            }
        }
        // Nothing to take away.
        let mut none = source_of(&[]);
        none.pop();
        assert!(none == source_of(&[]));
    }

    #[test]
    fn characters_moved_apart_are_stretches_of_their_own() {
        for chars in kept_of_several_kinds() {
            // Three bytes inserted before byte 10, and two more before 16.
            let by = |byte: u32| match byte {
                0..10 => 0,
                10..16 => 3,
                _ => 5,
            };
            let moved: Vec<_> = chars
                .iter()
                .map(|&(byte, from, to)| (byte + by(byte), from, to))
                .collect();
            let source = source_of(&chars).moved(by);
            assert!(source == source_of(&moved), "{chars:?}");
            assert_eq!(source.kept_chars(), moved);
            assert_eq!((source.node, source.length), (NodeId::from_raw(1), 99));
        }
        let ascii = &kept_of_several_kinds()[0];
        let by = |byte: u32| if byte < 10 { 0 } else { 3 };
        assert_eq!(
            stretches(&source_of(ascii).moved(by)),
            [(5, 0, 5, 1, 1), (13, 5, 15, 1, 1)]
        );
    }

    /// A kept character is found from the last lookup's stretch: the same
    /// one a search of every character finds, and with no search when it
    /// is in that stretch or the next.
    #[test]
    fn a_text_sources_characters_are_looked_for_from_the_last() {
        for chars in kept_of_several_kinds() {
            let source = source_of(&chars);
            let count = source.kept.len();
            // The number of the stretch each character is in.
            let stretch_of: Vec<usize> = source
                .kept
                .iter()
                .enumerate()
                .flat_map(|(number, of)| std::iter::repeat_n(number, of.count as usize))
                .collect();
            for from in 0..=count + 2 {
                for byte in 0..40 {
                    let before = chars.partition_point(|&(b, ..)| b < byte);
                    let want = stretch_of.get(before).copied().unwrap_or(count);
                    let ((stretch, index), searched) = source.place_and_searched(byte, from);
                    assert_eq!(stretch, want, "{chars:?} {byte} from {from}");
                    // Which of the stretch's it is.
                    let first = stretch_of.partition_point(|&number| number < stretch);
                    assert_eq!(
                        first + index as usize,
                        before,
                        "{chars:?} {byte} from {from}"
                    );
                    let near = from.min(count);
                    let most = if want == near || want == near + 1 {
                        0
                    } else if want < near {
                        near
                    } else {
                        count - near - 2
                    };
                    assert_eq!(searched, most, "{chars:?} {byte} from {from}");
                    let (mut hint, mut other) = (from, from);
                    assert_eq!(
                        source.start_at(byte, &mut hint),
                        chars.get(before).map_or(99, |&(_, start, _)| start)
                    );
                    assert_eq!(hint, want);
                    assert_eq!(
                        source.end_before(byte, &mut other),
                        before.checked_sub(1).map_or(99, |last| chars[last].2)
                    );
                    assert_eq!(other, want);
                }
            }
        }
        // A byte inside a character is the next character's.
        let source = source_of(&kept_of_several_kinds()[1]);
        assert_eq!(source.place_and_searched(11, 0), ((1, 1), 0));
        assert_eq!(source.place_and_searched(14, 1), ((1, 2), 0));
        // Before the hint: the stretches before it are searched, all of
        // them; and after the next, those after that.
        assert_eq!(source.place_and_searched(6, 3), ((0, 1), 3));
        assert_eq!(source.place_and_searched(6, 99), ((0, 1), 4));
        assert_eq!(source.place_and_searched(31, 0), ((3, 0), 2));
        assert_eq!(source.place_and_searched(99, 0), ((4, 0), 2));
        assert_eq!(source.place_and_searched(99, 99), ((4, 0), 0));
    }

    #[test]
    fn char_offsets_in_subdivides_ligatures_without_splitting_surrogates() {
        // ASCII "fi" (bytes 0..2, UTF-16 0..2), then emoji (bytes 2..6, UTF-16 2..4),
        // then ASCII 'x' (bytes 6..7, UTF-16 4..5).
        let mut source = TextSource::new(NodeId::from_raw(1), 5);
        source.push(0, 0, 1);
        source.push(1, 1, 2);
        source.push(2, 2, 4);
        source.push(6, 4, 5);

        // 2-char ligature "fi" exposes the inner UTF-16 boundary at 1.
        assert_eq!(source.char_offsets_in(0, 2).as_slice(), &[0, 1, 2]);
        // Single emoji cluster keeps surrogate pair atomic (0 boundaries inside 2..4).
        assert_eq!(source.char_offsets_in(2, 6).as_slice(), &[2, 4]);
        // Multi-char stretch spanning ASCII + emoji + ASCII keeps every char boundary intact.
        assert_eq!(source.char_offsets_in(0, 7).as_slice(), &[0, 1, 2, 4, 5]);
    }
}
