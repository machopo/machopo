//! How far OpenType shaping with a font reaches across a space (`U+0020`), so
//! text can be shaped a word at a time and produce the exact same glyphs and
//! positions as shaping the whole run at once.

use read_fonts::tables::gpos::{
    CursivePos, MarkBasePos, MarkLigPos, MarkMarkPos, PairPos, PositionLookup, PositionSubtables,
    ValueFormat, ValueRecord,
};
use read_fonts::tables::gsub::{
    AlternateSubst, LigatureSubst, MultipleSubst, ReverseChainSingleSubst, SingleSubst,
    SubstitutionLookup, SubstitutionLookupList, SubstitutionSubtables,
};
use read_fonts::tables::kern::SubtableKind;
use read_fonts::tables::layout::{
    ChainedSequenceContext, ClassDef, CoverageTable, Feature, FeatureList, FeatureVariations,
    LookupFlag, SequenceContext, SequenceLookupRecord,
};
use read_fonts::types::{BigEndian, GlyphId, Tag};
use read_fonts::{FontRef, ReadError, ResolveOffset, TableProvider};
use skrifa::MetadataProvider;

use super::FontFeature;

/// A subtable in a format for glyph IDs past 16 bits, which aren't looked
/// into: text in a font with one is shaped whole, as with an unreadable table.
const NOT_LOOKED_INTO: ReadError = ReadError::InvalidFormat(-1);

/// The most non-mark glyphs beside a space on either side that shaping takes
/// together with it for word-by-word shaping to stay worthwhile: with more,
/// most words would have to be reshaped with their neighbors anyway.
const MAX_BESIDE: usize = 256;

/// How far shaping with a font reaches across a space.
#[derive(Debug, PartialEq, Eq)]
pub enum SpaceReach {
    /// Not at all: a word shapes identically on its own and within context.
    Apart,
    /// Only to the glyph immediately beside the space: a word shapes on its
    /// own except where a space and a glyph beside it match [`Beside`].
    Beside(Beside),
    /// Further, or in a way not inspected: text in the font is shaped whole.
    Across,
}

/// Glyphs that shaping takes together with an adjacent space.
#[derive(Debug, PartialEq, Eq)]
pub struct Beside {
    /// Positioning interactions: only placement/advance changes, so the word
    /// beside the space is reshaped together with the space.
    pub moved: Sides,
    /// Substitution interactions: the space may become another glyph that also
    /// interacts with the word on its other side, so words on both sides are
    /// reshaped together with the space.
    pub substituted: Sides,
    /// Whether a lookup taking a glyph and the following space skips marks
    /// between them: a word ending in a multi-character grapheme is reshaped
    /// with the adjacent space and following word.
    pub skips_marks: bool,
    /// Whether a ligature may start with a space: a space with combining marks
    /// in its grapheme is reshaped with its neighboring words.
    pub space_ligatures: bool,
}

/// Glyphs taken together with an adjacent space before or after them: a bit
/// for each glyph ID up to the last of them, as every word shaped on its own
/// asks of the glyphs at its ends.
#[derive(Debug, PartialEq, Eq)]
pub struct Sides {
    before: GlyphBits,
    after: GlyphBits,
}

impl Sides {
    /// Whether shaping may take `glyph` together with a following space.
    pub fn before(&self, glyph: u32) -> bool {
        self.before.has(glyph)
    }

    /// Whether shaping may take `glyph` together with a preceding space.
    pub fn after(&self, glyph: u32) -> bool {
        self.after.has(glyph)
    }
}

/// A set of glyph IDs, a bit each. No longer than its last glyph needs, so
/// that two of the same glyphs are equal.
#[derive(Debug, PartialEq, Eq)]
struct GlyphBits(Box<[u64]>);

impl GlyphBits {
    const WORD: u32 = u64::BITS;

    fn of(glyphs: &[u32]) -> Self {
        let words = glyphs.iter().max().map_or(0, |&last| {
            usize::try_from(last / Self::WORD)
                .unwrap_or(usize::MAX)
                .saturating_add(1)
        });
        let mut bits = vec![0u64; words];
        for &glyph in glyphs {
            if let Some(word) = usize::try_from(glyph / Self::WORD)
                .ok()
                .and_then(|index| bits.get_mut(index))
            {
                *word |= 1u64.wrapping_shl(glyph % Self::WORD);
            }
        }
        Self(bits.into_boxed_slice())
    }

    fn has(&self, glyph: u32) -> bool {
        usize::try_from(glyph / Self::WORD)
            .ok()
            .and_then(|index| self.0.get(index))
            .is_some_and(|word| word & 1u64.wrapping_shl(glyph % Self::WORD) != 0)
    }
}

/// Analyzes how far shaping with `font` reaches across a space (`U+0020`).
///
/// A font without a space glyph never shapes one (the space falls back to
/// another font, splitting the run anyway), returning [`SpaceReach::Apart`].
/// AAT tables (`morx`, `mort`, `kerx`), unreadable tables, lookups skipping
/// base glyphs (but for positioning lookups that attach marks or adjust
/// single glyphs), and rules reaching further than a single neighbor return
/// [`SpaceReach::Across`].
pub fn space_reach(font: &FontRef<'_>) -> SpaceReach {
    let Some(space) = font.charmap().map(' ') else {
        return SpaceReach::Apart;
    };
    if [b"morx", b"mort", b"kerx"]
        .iter()
        .any(|tag| font.table_data(Tag::new(tag)).is_some())
    {
        return SpaceReach::Across;
    }
    reach(font, space).unwrap_or(SpaceReach::Across)
}

/// Whether `features` enables any OpenType feature that is off by default;
/// lookups belonging only to such features are skipped by [`space_reach`].
pub fn asks_for_rare_features(features: &[FontFeature]) -> bool {
    features
        .iter()
        .any(|feature| feature.value != 0 && off_by_default(feature.tag))
}

/// OpenType features HarfBuzz applies only when explicitly enabled (including
/// stylistic sets `ss00`–`ss99` and character variants `cv00`–`cv99`).
fn off_by_default(tag: [u8; 4]) -> bool {
    const OFF: &[&[u8; 4]] = &[
        b"aalt", b"afrc", b"c2pc", b"c2sc", b"case", b"cpct", b"cpsp", b"cswh", b"dlig", b"dnom",
        b"expt", b"falt", b"frac", b"fwid", b"halt", b"hist", b"hkna", b"hlig", b"hngl", b"hojo",
        b"hwid", b"ital", b"jalt", b"jp04", b"jp78", b"jp83", b"jp90", b"lfbd", b"lnum", b"mgrk",
        b"nalt", b"nlck", b"numr", b"onum", b"opbd", b"ordn", b"ornm", b"palt", b"pcap", b"pkna",
        b"pnum", b"pwid", b"qwid", b"rtbd", b"ruby", b"salt", b"sinf", b"smcp", b"smpl", b"subs",
        b"sups", b"swsh", b"titl", b"tnam", b"tnum", b"trad", b"twid", b"unic", b"valt", b"vhal",
        b"vkna", b"vkrn", b"vpal", b"vrt2", b"vrtr", b"vert", b"zero",
    ];
    let digits = tag[2].is_ascii_digit() && tag[3].is_ascii_digit();
    OFF.contains(&&tag) || (digits && (&tag[..2] == b"ss" || &tag[..2] == b"cv"))
}

fn reach(font: &FontRef<'_>, space: GlyphId) -> Result<SpaceReach, ReadError> {
    let marks = match font.gdef() {
        Ok(gdef) => gdef.glyph_class_def().transpose()?,
        Err(ReadError::TableIsMissing(_)) => None,
        Err(error) => return Err(error),
    };
    let gsub = match font.gsub() {
        Ok(gsub) => {
            let lookups = gsub.lookup_list()?;
            let on = lookups_on(
                &gsub.feature_list()?,
                gsub.feature_variations().transpose()?,
                lookups.lookups().len(),
                |index| nested_in_substitution(&lookups.lookups().get(index)?),
            )?;
            Some((lookups, on))
        }
        Err(ReadError::TableIsMissing(_)) => None,
        Err(error) => return Err(error),
    };

    let mut spaces = GlyphSet::default();
    spaces.insert(space);
    if let Some((lookups, on)) = &gsub {
        substituted(lookups, on, true, &mut spaces)?;
    }
    let font_space = FontSpace {
        spaces: spaces.iter().collect(),
        marks,
    };

    let mut by_substitution = Reached::default();
    let mut by_position = Reached::default();
    font_space.in_kern(font, &mut by_position)?;
    if let Some((lookups, on)) = &gsub {
        for (index, applied) in on.iter().enumerate() {
            if *applied != Applied::Not {
                font_space.substitution(&lookups.lookups().get(index)?, &mut by_substitution)?;
                if by_substitution.across {
                    return Ok(SpaceReach::Across);
                }
            }
        }
    }
    match font.gpos() {
        Ok(gpos) => {
            let lookups = gpos.lookup_list()?.lookups();
            let on = lookups_on(
                &gpos.feature_list()?,
                gpos.feature_variations().transpose()?,
                lookups.len(),
                |index| nested_in_position(&lookups.get(index)?),
            )?;
            for (index, applied) in on.into_iter().enumerate() {
                if applied != Applied::Not {
                    font_space.position(&lookups.get(index)?, &mut by_position)?;
                    if by_position.across {
                        return Ok(SpaceReach::Across);
                    }
                }
            }
        }
        Err(ReadError::TableIsMissing(_)) => {}
        Err(error) => return Err(error),
    }
    if by_position.across {
        return Ok(SpaceReach::Across);
    }

    if let Some((lookups, on)) = &gsub {
        substituted(lookups, on, false, &mut by_substitution.before)?;
        substituted(lookups, on, false, &mut by_substitution.after)?;
    }
    let space_ligatures = by_substitution.space_ligatures;
    if [&by_position, &by_substitution]
        .iter()
        .all(|reached| reached.before.is_empty() && reached.after.is_empty())
        && !space_ligatures
    {
        return Ok(SpaceReach::Apart);
    }
    let count = |a: &GlyphSet, b: &GlyphSet| {
        let mut set = GlyphSet::default();
        set.extend(a);
        set.extend(b);
        set.iter()
            .filter(|glyph| !font_space.is_mark(*glyph))
            .count()
    };
    if count(&by_position.before, &by_substitution.before) > MAX_BESIDE
        || count(&by_position.after, &by_substitution.after) > MAX_BESIDE
    {
        return Ok(SpaceReach::Across);
    }
    for reached in [&mut by_position, &mut by_substitution] {
        if reached.before_skips_marks
            && let Some(marks) = &font_space.marks
        {
            for (glyph, class) in marks.iter() {
                if class == 3 {
                    reached.before.insert(glyph);
                }
            }
        }
    }
    let bits =
        |glyphs: &GlyphSet| GlyphBits::of(&glyphs.iter().map(GlyphId::to_u32).collect::<Vec<_>>());
    let sides = |reached: &Reached| Sides {
        before: bits(&reached.before),
        after: bits(&reached.after),
    };
    Ok(SpaceReach::Beside(Beside {
        moved: sides(&by_position),
        substituted: sides(&by_substitution),
        skips_marks: by_position.before_skips_marks || by_substitution.before_skips_marks,
        space_ligatures,
    }))
}

#[derive(Default)]
struct GlyphSet {
    bits: Vec<u64>,
    len: usize,
}

impl GlyphSet {
    const MAX_GLYPHS: usize = 1 << 24;

    fn place(glyph: GlyphId) -> Option<(usize, u64)> {
        let glyph = usize::try_from(glyph.to_u32()).ok()?;
        if glyph >= Self::MAX_GLYPHS {
            return None;
        }
        #[expect(
            clippy::cast_possible_truncation,
            reason = "glyph & 63 is at most 63, which fits in u32"
        )]
        let bit = 1_u64.wrapping_shl((glyph & 63) as u32);
        Some((glyph >> 6, bit))
    }

    fn insert(&mut self, glyph: GlyphId) -> bool {
        let Some((index, bit)) = Self::place(glyph) else {
            return false;
        };
        if self.bits.len() <= index {
            self.bits.resize(index.saturating_add(1).max(1 << 10), 0);
        }
        let word = &mut self.bits[index];
        let added = *word & bit == 0;
        *word |= bit;
        self.len = self.len.saturating_add(usize::from(added));
        added
    }

    fn contains(&self, glyph: GlyphId) -> bool {
        Self::place(glyph)
            .and_then(|(index, bit)| self.bits.get(index).map(|word| word & bit != 0))
            .unwrap_or(false)
    }

    fn is_empty(&self) -> bool {
        self.len == 0
    }

    fn extend(&mut self, other: &Self) {
        for glyph in other.iter() {
            self.insert(glyph);
        }
    }

    fn iter(&self) -> impl Iterator<Item = GlyphId> + '_ {
        self.bits.iter().enumerate().flat_map(|(index, &word)| {
            (0..64_u32)
                .filter(move |&bit| word & 1_u64.wrapping_shl(bit) != 0)
                .filter_map(move |bit| {
                    index
                        .checked_mul(64)
                        .and_then(|base| base.checked_add(bit as usize))
                        .and_then(|id| u32::try_from(id).ok())
                        .map(GlyphId::new)
                })
        })
    }
}

fn substituted(
    lookups: &SubstitutionLookupList<'_>,
    applied: &[Applied],
    of_space: bool,
    set: &mut GlyphSet,
) -> Result<(), ReadError> {
    if set.is_empty() {
        return Ok(());
    }
    loop {
        let mut added = false;
        for (index, applied) in applied.iter().enumerate() {
            if *applied == Applied::Not || (of_space && *applied != Applied::ByFeature) {
                continue;
            }
            match lookups.lookups().get(index)?.subtables()? {
                SubstitutionSubtables::Single(subtables) => {
                    for table in subtables.iter() {
                        match table? {
                            SingleSubst::Format1(table) => {
                                let delta = table.delta_glyph_id();
                                for glyph in table.coverage()?.iter() {
                                    if set.contains(glyph) {
                                        let to = glyph.to_u32().wrapping_add_signed(delta.into());
                                        added |= set.insert(GlyphId::new(to & 0xFFFF));
                                    }
                                }
                            }
                            SingleSubst::Format2(table) => {
                                let to = table.substitute_glyph_ids();
                                for (glyph, to) in table.coverage()?.iter().zip(to) {
                                    if set.contains(glyph) {
                                        added |= set.insert(to.get().into());
                                    }
                                }
                            }
                            SingleSubst::Format3(_) | SingleSubst::Format4(_) => {
                                return Err(NOT_LOOKED_INTO);
                            }
                        }
                    }
                }
                SubstitutionSubtables::Multiple(subtables) => {
                    for table in subtables.iter() {
                        let MultipleSubst::Format1(table) = table? else {
                            return Err(NOT_LOOKED_INTO);
                        };
                        for (glyph, sequence) in
                            table.coverage()?.iter().zip(table.sequences().iter())
                        {
                            if set.contains(glyph) {
                                for to in sequence?.substitute_glyph_ids() {
                                    added |= set.insert(to.get().into());
                                }
                            }
                        }
                    }
                }
                SubstitutionSubtables::Alternate(subtables) => {
                    for table in subtables.iter() {
                        let AlternateSubst::Format1(table) = table? else {
                            return Err(NOT_LOOKED_INTO);
                        };
                        let sets = table.alternate_sets();
                        for (glyph, alternates) in table.coverage()?.iter().zip(sets.iter()) {
                            if set.contains(glyph) {
                                for to in alternates?.alternate_glyph_ids() {
                                    added |= set.insert(to.get().into());
                                }
                            }
                        }
                    }
                }
                SubstitutionSubtables::Ligature(subtables) if !of_space => {
                    for table in subtables.iter() {
                        let LigatureSubst::Format1(table) = table? else {
                            return Err(NOT_LOOKED_INTO);
                        };
                        let sets = table.ligature_sets();
                        for (first, ligatures) in table.coverage()?.iter().zip(sets.iter()) {
                            for ligature in ligatures?.ligatures().iter() {
                                let ligature = ligature?;
                                if set.contains(first)
                                    || ligature
                                        .component_glyph_ids()
                                        .iter()
                                        .any(|glyph| set.contains(glyph.get().into()))
                                {
                                    added |= set.insert(ligature.ligature_glyph().into());
                                }
                            }
                        }
                    }
                }
                SubstitutionSubtables::Reverse(subtables) => {
                    for table in subtables.iter() {
                        let ReverseChainSingleSubst::Format1(table) = table? else {
                            return Err(NOT_LOOKED_INTO);
                        };
                        let to = table.substitute_glyph_ids();
                        for (glyph, to) in table.coverage()?.iter().zip(to) {
                            if set.contains(glyph) {
                                added |= set.insert(to.get().into());
                            }
                        }
                    }
                }
                SubstitutionSubtables::Ligature(_)
                | SubstitutionSubtables::Contextual(_)
                | SubstitutionSubtables::ChainContextual(_)
                | SubstitutionSubtables::EmptyExtension => {}
            }
        }
        if !added {
            return Ok(());
        }
    }
}

#[derive(Default)]
struct Reached {
    across: bool,
    before: GlyphSet,
    after: GlyphSet,
    before_skips_marks: bool,
    space_ligatures: bool,
}

struct FontSpace<'a> {
    spaces: Vec<GlyphId>,
    marks: Option<ClassDef<'a>>,
}

enum Position<'a> {
    Glyph(GlyphId),
    Class(&'a ClassDef<'a>, u32, Option<&'a CoverageTable<'a>>),
    Coverage(CoverageTable<'a>),
}

impl FontSpace<'_> {
    fn is_mark(&self, glyph: GlyphId) -> bool {
        self.marks
            .as_ref()
            .is_some_and(|marks| marks.get(glyph) == 3)
    }

    fn is_space(&self, glyph: GlyphId) -> bool {
        self.spaces.contains(&glyph)
    }

    fn may_be_space(&self, position: &Position<'_>) -> bool {
        self.spaces.iter().any(|&space| match position {
            Position::Glyph(glyph) => *glyph == space,
            Position::Class(class_def, class, coverage) => {
                class_def.get(space) == *class
                    && coverage.is_none_or(|coverage| coverage.get(space).is_some())
            }
            Position::Coverage(coverage) => coverage.get(space).is_some(),
        })
    }

    fn only_marks(&self, position: &Position<'_>) -> bool {
        match position {
            Position::Glyph(glyph) => self.is_mark(*glyph),
            Position::Class(class_def, class, _) => {
                *class != 0
                    && class_def
                        .iter()
                        .filter(|(_, c)| c == class)
                        .all(|(glyph, _)| self.is_mark(glyph))
            }
            Position::Coverage(coverage) => coverage.iter().all(|glyph| self.is_mark(glyph)),
        }
    }

    fn rule(&self, positions: &[Position<'_>], flag: LookupFlag, reached: &mut Reached) {
        let skips_marks = flag.contains(LookupFlag::IGNORE_MARKS)
            || flag.contains(LookupFlag::USE_MARK_FILTERING_SET)
            || flag.mark_attachment_class().is_some();
        for (index, position) in positions.iter().enumerate() {
            if !self.may_be_space(position) {
                continue;
            }
            let next = index.checked_add(1).and_then(|i| positions.get(i));
            if index == 0 && !next.is_some_and(|next| skips_marks || !self.only_marks(next)) {
                continue;
            }
            let [first, second] = positions else {
                reached.across = true;
                return;
            };
            let added = if index == 0 {
                self.add_glyphs(second, &mut reached.after)
            } else {
                reached.before_skips_marks |= skips_marks;
                self.add_glyphs(first, &mut reached.before)
            };
            if !added {
                reached.across = true;
                return;
            }
        }
    }

    fn add_glyphs(&self, position: &Position<'_>, set: &mut GlyphSet) -> bool {
        match position {
            Position::Glyph(glyph) => {
                set.insert(*glyph);
            }
            Position::Class(class_def, class, coverage) => match (*class, coverage) {
                (0, None) => return false,
                (0, Some(coverage)) => {
                    for glyph in coverage.iter() {
                        if class_def.get(glyph) == 0 {
                            set.insert(glyph);
                        }
                    }
                }
                (class, coverage) => {
                    for (glyph, _) in class_def.iter().filter(|&(_, c)| c == class) {
                        if coverage.is_none_or(|coverage| coverage.get(glyph).is_some()) {
                            set.insert(glyph);
                        }
                    }
                }
            },
            Position::Coverage(coverage) => {
                for glyph in coverage.iter() {
                    set.insert(glyph);
                }
            }
        }
        true
    }

    fn in_kern(&self, font: &FontRef<'_>, reached: &mut Reached) -> Result<(), ReadError> {
        let kern = match font.kern() {
            Ok(kern) => kern,
            Err(ReadError::TableIsMissing(_)) => return Ok(()),
            Err(error) => return Err(error),
        };
        for subtable in kern.subtables() {
            match subtable?.kind()? {
                SubtableKind::Format0(pairs) => {
                    for pair in pairs.pairs() {
                        let (left, right) = (pair.left().into(), pair.right().into());
                        if self.is_space(right) {
                            reached.before_skips_marks = true;
                            reached.before.insert(left);
                        }
                        if self.is_space(left) && !self.is_mark(right) {
                            reached.after.insert(right);
                        }
                    }
                }
                _ => reached.across = true,
            }
        }
        Ok(())
    }

    fn substitution(
        &self,
        lookup: &SubstitutionLookup<'_>,
        reached: &mut Reached,
    ) -> Result<(), ReadError> {
        let flag = lookup.lookup_flag();
        if skips_bases(flag) {
            reached.across = true;
            return Ok(());
        }
        match lookup.subtables()? {
            SubstitutionSubtables::Single(_)
            | SubstitutionSubtables::Multiple(_)
            | SubstitutionSubtables::Alternate(_)
            | SubstitutionSubtables::EmptyExtension => {}
            SubstitutionSubtables::Ligature(subtables) => {
                for table in subtables.iter() {
                    let LigatureSubst::Format1(table) = table? else {
                        return Err(NOT_LOOKED_INTO);
                    };
                    let coverage = table.coverage()?;
                    for (first, set) in coverage.iter().zip(table.ligature_sets().iter()) {
                        reached.space_ligatures |= self.is_space(first);
                        for ligature in set?.ligatures().iter() {
                            let components = ligature?.component_glyph_ids();
                            let positions: Vec<Position<'_>> = core::iter::once(first)
                                .chain(components.iter().map(|glyph| glyph.get().into()))
                                .map(Position::Glyph)
                                .collect();
                            self.rule(&positions, flag, reached);
                        }
                    }
                }
            }
            SubstitutionSubtables::Contextual(subtables) => {
                for context in subtables.iter() {
                    self.context(&context?, flag, reached)?;
                }
            }
            SubstitutionSubtables::ChainContextual(subtables) => {
                for context in subtables.iter() {
                    self.chained(&context?, flag, reached)?;
                }
            }
            SubstitutionSubtables::Reverse(subtables) => {
                for table in subtables.iter() {
                    let ReverseChainSingleSubst::Format1(table) = table? else {
                        return Err(NOT_LOOKED_INTO);
                    };
                    let mut positions: Vec<Position<'_>> = table
                        .backtrack_coverages()
                        .iter()
                        .map(|coverage| coverage.map(Position::Coverage))
                        .collect::<Result<_, _>>()?;
                    positions.reverse();
                    positions.push(Position::Coverage(table.coverage()?));
                    for coverage in table.lookahead_coverages().iter() {
                        positions.push(Position::Coverage(coverage?));
                    }
                    self.rule(&positions, flag, reached);
                }
            }
        }
        Ok(())
    }

    fn position(
        &self,
        lookup: &PositionLookup<'_>,
        reached: &mut Reached,
    ) -> Result<(), ReadError> {
        let flag = lookup.lookup_flag();
        let subtables = lookup.subtables()?;
        // A lookup that skips base glyphs takes glyphs together across the
        // bases between them, a space among them. Not one that attaches
        // marks: the shaper finds what a mark attaches to its own way (back
        // past marks alone for a base or a ligature, past none that the
        // lookup's mark filter keeps for a mark), whatever the lookup's flag
        // skips. Nor one that adjusts single glyphs, which looks at no other.
        let alone = matches!(
            subtables,
            PositionSubtables::Single(_)
                | PositionSubtables::EmptyExtension
                | PositionSubtables::MarkToBase(_)
                | PositionSubtables::MarkToLig(_)
                | PositionSubtables::MarkToMark(_)
        );
        if skips_bases(flag) && !alone {
            reached.across = true;
            return Ok(());
        }
        let has_space = |coverage: CoverageTable<'_>| {
            self.spaces
                .iter()
                .any(|&space| coverage.get(space).is_some())
        };
        match subtables {
            PositionSubtables::Single(_) | PositionSubtables::EmptyExtension => {}
            PositionSubtables::Pair(subtables) => {
                for table in subtables.iter() {
                    match table? {
                        PairPos::Format1(table) => {
                            let coverage = table.coverage()?;
                            for (first, set) in coverage.iter().zip(table.pair_sets().iter()) {
                                for record in set?.pair_value_records().iter() {
                                    let positions = [
                                        Position::Glyph(first),
                                        Position::Glyph(record?.second_glyph().into()),
                                    ];
                                    self.rule(&positions, flag, reached);
                                }
                            }
                        }
                        PairPos::Format2(table) => {
                            let coverage = table.coverage()?;
                            let (class_def1, class_def2) =
                                (table.class_def1()?, table.class_def2()?);
                            for (class1, record) in table.class1_records().iter().enumerate() {
                                let record = record?;
                                for (class2, pair) in record.class2_records().iter().enumerate() {
                                    let pair = pair?;
                                    if !moves(pair.value_record1()) && !moves(pair.value_record2())
                                    {
                                        continue;
                                    }
                                    let (Ok(class1), Ok(class2)) =
                                        (u32::try_from(class1), u32::try_from(class2))
                                    else {
                                        reached.across = true;
                                        return Ok(());
                                    };
                                    let positions = [
                                        Position::Class(&class_def1, class1, Some(&coverage)),
                                        Position::Class(&class_def2, class2, None),
                                    ];
                                    self.rule(&positions, flag, reached);
                                }
                            }
                        }
                        PairPos::Format3(_) | PairPos::Format4(_) => {
                            return Err(NOT_LOOKED_INTO);
                        }
                    }
                }
            }
            PositionSubtables::Cursive(subtables) => {
                for table in subtables.iter() {
                    let CursivePos::Format1(table) = table? else {
                        return Err(NOT_LOOKED_INTO);
                    };
                    reached.across |= has_space(table.coverage()?);
                }
            }
            PositionSubtables::MarkToBase(subtables) => {
                for table in subtables.iter() {
                    let MarkBasePos::Format1(table) = table? else {
                        return Err(NOT_LOOKED_INTO);
                    };
                    reached.across |= has_space(table.mark_coverage()?);
                }
            }
            PositionSubtables::MarkToLig(subtables) => {
                for table in subtables.iter() {
                    let MarkLigPos::Format1(table) = table? else {
                        return Err(NOT_LOOKED_INTO);
                    };
                    reached.across |= has_space(table.mark_coverage()?);
                }
            }
            PositionSubtables::MarkToMark(subtables) => {
                for table in subtables.iter() {
                    let MarkMarkPos::Format1(table) = table? else {
                        return Err(NOT_LOOKED_INTO);
                    };
                    reached.across |=
                        has_space(table.mark1_coverage()?) || has_space(table.mark2_coverage()?);
                }
            }
            PositionSubtables::Contextual(subtables) => {
                for context in subtables.iter() {
                    self.context(&context?, flag, reached)?;
                }
            }
            PositionSubtables::ChainContextual(subtables) => {
                for context in subtables.iter() {
                    self.chained(&context?, flag, reached)?;
                }
            }
        }
        Ok(())
    }

    fn context(
        &self,
        context: &SequenceContext<'_>,
        flag: LookupFlag,
        reached: &mut Reached,
    ) -> Result<(), ReadError> {
        match context {
            SequenceContext::Format1(table) => {
                let coverage = table.coverage()?;
                for (first, set) in coverage.iter().zip(table.seq_rule_sets().iter()) {
                    let Some(set) = set else { continue };
                    for rule in set?.seq_rules().iter() {
                        let input = rule?.input_sequence();
                        let positions: Vec<Position<'_>> = core::iter::once(first)
                            .chain(input.iter().map(|glyph| glyph.get().into()))
                            .map(Position::Glyph)
                            .collect();
                        self.rule(&positions, flag, reached);
                    }
                }
            }
            SequenceContext::Format2(table) => {
                let coverage = table.coverage()?;
                let class_def = table.class_def()?;
                for (first, set) in table.class_seq_rule_sets().iter().enumerate() {
                    let Some(set) = set else { continue };
                    let Ok(first) = u32::try_from(first) else {
                        reached.across = true;
                        return Ok(());
                    };
                    for rule in set?.class_seq_rules().iter() {
                        let positions: Vec<Position<'_>> =
                            core::iter::once(Position::Class(&class_def, first, Some(&coverage)))
                                .chain(rule?.input_sequence().iter().map(|class| {
                                    Position::Class(&class_def, class.get().into(), None)
                                }))
                                .collect();
                        self.rule(&positions, flag, reached);
                    }
                }
            }
            SequenceContext::Format3(table) => {
                let positions: Vec<Position<'_>> = table
                    .coverages()
                    .iter()
                    .map(|coverage| coverage.map(Position::Coverage))
                    .collect::<Result<_, _>>()?;
                self.rule(&positions, flag, reached);
            }
            SequenceContext::Format4(_)
            | SequenceContext::Format5(_)
            | SequenceContext::Format6(_) => return Err(NOT_LOOKED_INTO),
        }
        Ok(())
    }

    fn chained(
        &self,
        context: &ChainedSequenceContext<'_>,
        flag: LookupFlag,
        reached: &mut Reached,
    ) -> Result<(), ReadError> {
        match context {
            ChainedSequenceContext::Format1(table) => {
                let coverage = table.coverage()?;
                for (first, set) in coverage.iter().zip(table.chained_seq_rule_sets().iter()) {
                    let Some(set) = set else { continue };
                    for rule in set?.chained_seq_rules().iter() {
                        let rule = rule?;
                        let glyph = |glyph: &BigEndian<_>| GlyphId::from(glyph.get());
                        let positions: Vec<Position<'_>> = rule
                            .backtrack_sequence()
                            .iter()
                            .rev()
                            .map(glyph)
                            .chain([first])
                            .chain(rule.input_sequence().iter().map(glyph))
                            .chain(rule.lookahead_sequence().iter().map(glyph))
                            .map(Position::Glyph)
                            .collect();
                        self.rule(&positions, flag, reached);
                    }
                }
            }
            ChainedSequenceContext::Format2(table) => {
                let coverage = table.coverage()?;
                let backtrack = table.backtrack_class_def()?;
                let input = table.input_class_def()?;
                let lookahead = table.lookahead_class_def()?;
                for (first, set) in table.chained_class_seq_rule_sets().iter().enumerate() {
                    let Some(set) = set else { continue };
                    let Ok(first) = u32::try_from(first) else {
                        reached.across = true;
                        return Ok(());
                    };
                    for rule in set?.chained_class_seq_rules().iter() {
                        let rule = rule?;
                        let positions: Vec<Position<'_>> =
                            rule.backtrack_sequence()
                                .iter()
                                .rev()
                                .map(|class| Position::Class(&backtrack, class.get().into(), None))
                                .chain([Position::Class(&input, first, Some(&coverage))])
                                .chain(
                                    rule.input_sequence().iter().map(|class| {
                                        Position::Class(&input, class.get().into(), None)
                                    }),
                                )
                                .chain(rule.lookahead_sequence().iter().map(|class| {
                                    Position::Class(&lookahead, class.get().into(), None)
                                }))
                                .collect();
                        self.rule(&positions, flag, reached);
                    }
                }
            }
            ChainedSequenceContext::Format3(table) => {
                let mut positions: Vec<Position<'_>> = table
                    .backtrack_coverages()
                    .iter()
                    .map(|coverage| coverage.map(Position::Coverage))
                    .collect::<Result<_, _>>()?;
                positions.reverse();
                for coverages in [table.input_coverages(), table.lookahead_coverages()] {
                    for coverage in coverages.iter() {
                        positions.push(Position::Coverage(coverage?));
                    }
                }
                self.rule(&positions, flag, reached);
            }
            ChainedSequenceContext::Format4(_) | ChainedSequenceContext::Format5(_) => {
                return Err(NOT_LOOKED_INTO);
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Applied {
    Not,
    InContext,
    ByFeature,
}

fn lookups_on(
    features: &FeatureList<'_>,
    variations: Option<FeatureVariations<'_>>,
    count: usize,
    mut nested: impl FnMut(usize) -> Result<Vec<u16>, ReadError>,
) -> Result<Vec<Applied>, ReadError> {
    let mut applied = vec![Applied::Not; count];
    let mut pending: Vec<u16> = Vec::new();
    let records = features.feature_records();
    for record in records {
        if !off_by_default(record.feature_tag().to_be_bytes()) {
            let feature = record.feature(features.offset_data())?;
            pending.extend(feature.lookup_list_indices().iter().map(BigEndian::get));
        }
    }
    if let Some(variations) = variations {
        for record in variations.feature_variation_records() {
            let Some(substitution) = record.feature_table_substitution(variations.offset_data())
            else {
                continue;
            };
            let substitution = substitution?;
            for alternate in substitution.substitutions() {
                let tag = records
                    .get(usize::from(alternate.feature_index()))
                    .map_or(Tag::new(&[0; 4]), |record| record.feature_tag());
                if off_by_default(tag.to_be_bytes()) {
                    continue;
                }
                let feature: Feature<'_> = alternate
                    .alternate_feature_offset()
                    .resolve_with_args(substitution.offset_data(), tag)?;
                pending.extend(feature.lookup_list_indices().iter().map(BigEndian::get));
            }
        }
    }
    for &index in &pending {
        *applied
            .get_mut(usize::from(index))
            .ok_or(ReadError::OutOfBounds)? = Applied::ByFeature;
    }
    let mut seen = vec![false; count];
    while let Some(index) = pending.pop() {
        let index = usize::from(index);
        match seen.get_mut(index) {
            Some(seen) if !*seen => *seen = true,
            Some(_) => continue,
            None => return Err(ReadError::OutOfBounds),
        }
        if applied[index] == Applied::Not {
            applied[index] = Applied::InContext;
        }
        pending.extend(nested(index)?);
    }
    Ok(applied)
}

fn nested_in_substitution(lookup: &SubstitutionLookup<'_>) -> Result<Vec<u16>, ReadError> {
    let mut nested = Vec::new();
    match lookup.subtables()? {
        SubstitutionSubtables::Contextual(subtables) => {
            for context in subtables.iter() {
                context_lookups(&context?, &mut nested)?;
            }
        }
        SubstitutionSubtables::ChainContextual(subtables) => {
            for context in subtables.iter() {
                chained_lookups(&context?, &mut nested)?;
            }
        }
        _ => {}
    }
    Ok(nested)
}

fn nested_in_position(lookup: &PositionLookup<'_>) -> Result<Vec<u16>, ReadError> {
    let mut nested = Vec::new();
    match lookup.subtables()? {
        PositionSubtables::Contextual(subtables) => {
            for context in subtables.iter() {
                context_lookups(&context?, &mut nested)?;
            }
        }
        PositionSubtables::ChainContextual(subtables) => {
            for context in subtables.iter() {
                chained_lookups(&context?, &mut nested)?;
            }
        }
        _ => {}
    }
    Ok(nested)
}

fn add_records(records: &[SequenceLookupRecord], nested: &mut Vec<u16>) {
    nested.extend(records.iter().map(SequenceLookupRecord::lookup_list_index));
}

fn context_lookups(context: &SequenceContext<'_>, nested: &mut Vec<u16>) -> Result<(), ReadError> {
    match context {
        SequenceContext::Format1(table) => {
            for set in table.seq_rule_sets().iter().flatten() {
                for rule in set?.seq_rules().iter() {
                    add_records(rule?.seq_lookup_records(), nested);
                }
            }
        }
        SequenceContext::Format2(table) => {
            for set in table.class_seq_rule_sets().iter().flatten() {
                for rule in set?.class_seq_rules().iter() {
                    add_records(rule?.seq_lookup_records(), nested);
                }
            }
        }
        SequenceContext::Format3(table) => add_records(table.seq_lookup_records(), nested),
        SequenceContext::Format4(_) | SequenceContext::Format5(_) | SequenceContext::Format6(_) => {
            return Err(NOT_LOOKED_INTO);
        }
    }
    Ok(())
}

fn chained_lookups(
    context: &ChainedSequenceContext<'_>,
    nested: &mut Vec<u16>,
) -> Result<(), ReadError> {
    match context {
        ChainedSequenceContext::Format1(table) => {
            for set in table.chained_seq_rule_sets().iter().flatten() {
                for rule in set?.chained_seq_rules().iter() {
                    add_records(rule?.seq_lookup_records(), nested);
                }
            }
        }
        ChainedSequenceContext::Format2(table) => {
            for set in table.chained_class_seq_rule_sets().iter().flatten() {
                for rule in set?.chained_class_seq_rules().iter() {
                    add_records(rule?.seq_lookup_records(), nested);
                }
            }
        }
        ChainedSequenceContext::Format3(table) => add_records(table.seq_lookup_records(), nested),
        ChainedSequenceContext::Format4(_) | ChainedSequenceContext::Format5(_) => {
            return Err(NOT_LOOKED_INTO);
        }
    }
    Ok(())
}

fn skips_bases(flag: LookupFlag) -> bool {
    flag.contains(LookupFlag::IGNORE_BASE_GLYPHS)
}

fn moves(value: &ValueRecord<'_>) -> bool {
    [
        value.x_placement(),
        value.y_placement(),
        value.x_advance(),
        value.y_advance(),
    ]
    .iter()
    .any(|v| v.is_some_and(|v| v != 0))
        || [
            ValueFormat::X_PLACEMENT_DEVICE,
            ValueFormat::Y_PLACEMENT_DEVICE,
            ValueFormat::X_ADVANCE_DEVICE,
            ValueFormat::Y_ADVANCE_DEVICE,
        ]
        .into_iter()
        .any(|device| {
            value
                .device_offset(device)
                .is_some_and(|offset| !offset.is_null())
        })
}

#[cfg(test)]
mod tests {
    use super::GlyphBits;

    #[test]
    fn glyph_bits_have_the_glyphs_they_are_made_of() {
        let glyphs = [0u32, 1, 63, 64, 65, 127, 128, 2619, 65535];
        let bits = GlyphBits::of(&glyphs);
        for glyph in 0..=70_000 {
            assert_eq!(bits.has(glyph), glyphs.contains(&glyph), "{glyph}");
        }
        assert!(!bits.has(u32::MAX));
        // The same glyphs in another order are the same set; none is empty.
        let mut backwards = glyphs;
        backwards.reverse();
        assert_eq!(bits, GlyphBits::of(&backwards));
        let none = GlyphBits::of(&[]);
        assert!(none.0.is_empty() && !none.has(0));
        // One glyph short of a second word is one word.
        assert_eq!(GlyphBits::of(&[63]).0.len(), 1);
        assert_eq!(GlyphBits::of(&[64]).0.len(), 2);
    }
}
