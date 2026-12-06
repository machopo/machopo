//! Synthetic OpenType font tests for `space_reach` and word-joining behavior,
//! verifying every GSUB, GPOS, `kern`, GDEF, and AAT table rule produces
//! bit-for-bit identical results when shaped a word at a time vs whole.

use text::{AnalysisOptions, BaseDirection, ShapeContext, ShapeInput, ShapeStyle};
use write_fonts::FontBuilder;
use write_fonts::tables::cmap::Cmap;
use write_fonts::tables::gdef::Gdef;
use write_fonts::tables::gpos::{
    AnchorTable, BaseArray, BaseRecord, Class1Record, Class2Record, ComponentRecord, CursivePos,
    EntryExitRecord, LigatureArray, LigatureAttach, Mark2Array, Mark2Record, MarkArray,
    MarkBasePos, MarkLigPos, MarkMarkPos, MarkRecord, PairPos, PairSet, PairValueRecord,
    PositionChainContext, PositionLookup, PositionSequenceContext, SinglePos, ValueRecord,
};
use write_fonts::tables::gsub::{
    Gsub, Ligature, LigatureSet, LigatureSubst, MultipleSubst, ReverseChainSingleSubst, Sequence,
    SingleSubst, SubstitutionChainContext, SubstitutionLookup, SubstitutionSequenceContext,
};
use write_fonts::tables::head::Head;
use write_fonts::tables::hhea::Hhea;
use write_fonts::tables::hmtx::{Hmtx, LongMetric};
use write_fonts::tables::layout::{
    ChainedClassSequenceRule, ChainedClassSequenceRuleSet, ChainedSequenceContext,
    ChainedSequenceRule, ChainedSequenceRuleSet, ClassDef, ClassSequenceRule, ClassSequenceRuleSet,
    CoverageTable, Feature, FeatureList, FeatureRecord, LangSys, Lookup, LookupFlag, LookupList,
    Script, ScriptList, ScriptRecord, SequenceContext, SequenceLookupRecord, SequenceRule,
    SequenceRuleSet,
};
use write_fonts::tables::maxp::Maxp;
use write_fonts::tables::name::{Name, NameRecord};
use write_fonts::tables::os2::Os2;
use write_fonts::tables::post::Post;
use write_fonts::types::{FWord, GlyphId, GlyphId16, NameId, Tag, UfWord};

use crate::shape_words::WordContexts;

const CHARS: [char; 5] = [' ', 'a', 'b', 'T', '\u{301}'];
const EXTRAS: u16 = 300;

pub(crate) fn g(ch: char) -> GlyphId16 {
    let index = CHARS.iter().position(|&c| c == ch).unwrap();
    GlyphId16::new(u16::try_from(index).unwrap() + 1)
}

pub(crate) fn extra(index: u16) -> GlyphId16 {
    assert!(index < EXTRAS);
    GlyphId16::new(u16::try_from(CHARS.len()).unwrap() + 1 + index)
}

#[derive(Default)]
pub(crate) struct Rules {
    pub(crate) gsub: Vec<SubstitutionLookup>,
    pub(crate) gpos: Vec<PositionLookup>,
    pub(crate) ccmp: Option<Vec<u16>>,
    pub(crate) dlig: Vec<u16>,
    pub(crate) kern: Vec<(GlyphId16, GlyphId16, i16)>,
    pub(crate) kern_classes: bool,
    pub(crate) marks: bool,
    pub(crate) aat: bool,
    /// One more character the font has, as its last extra glyph.
    pub(crate) also: Option<char>,
}

/// The glyph of a font's [`Rules::also`].
pub(crate) fn also() -> GlyphId16 {
    extra(EXTRAS - 1)
}

pub(crate) fn font(rules: Rules) -> Vec<u8> {
    font_named("Made", rules)
}

pub(crate) fn font_named(name: &str, rules: Rules) -> Vec<u8> {
    let glyphs = u16::try_from(CHARS.len()).unwrap() + 1 + EXTRAS;
    let advance = |glyph: u16| {
        if glyph == 0 || usize::from(glyph) > CHARS.len() {
            300
        } else {
            1000
        }
    };
    let mut builder = FontBuilder::new();
    builder
        .add_table(&Head {
            units_per_em: 1000,
            ..Default::default()
        })
        .unwrap();
    builder
        .add_table(&Hhea {
            ascender: FWord::new(800),
            descender: FWord::new(-200),
            advance_width_max: UfWord::new(1000),
            number_of_h_metrics: glyphs,
            ..Default::default()
        })
        .unwrap()
        .add_table(&Maxp::new(glyphs))
        .unwrap()
        .add_table(&Hmtx::new(
            (0..glyphs)
                .map(|glyph| LongMetric::new(advance(glyph), 0))
                .collect(),
            Vec::new(),
        ))
        .unwrap()
        .add_table(
            &Cmap::from_mappings(
                CHARS
                    .iter()
                    .map(|&ch| (ch, GlyphId::from(g(ch))))
                    .chain(rules.also.map(|ch| (ch, GlyphId::from(also())))),
            )
            .unwrap(),
        )
        .unwrap()
        .add_table(&Name::new(
            [(1, name), (2, "Regular"), (4, name), (6, name)]
                .into_iter()
                .map(|(id, n)| NameRecord::new(3, 1, 0x409, NameId::new(id), n.to_owned().into()))
                .collect(),
        ))
        .unwrap()
        .add_table(&Os2 {
            us_weight_class: 400,
            us_width_class: 5,
            s_typo_ascender: 800,
            s_typo_descender: -200,
            us_win_ascent: 800,
            us_win_descent: 200,
            ..Default::default()
        })
        .unwrap()
        .add_table(&Post::default())
        .unwrap();
    if rules.marks {
        let classes = ClassDef::from_iter(
            CHARS
                .iter()
                .map(|&ch| (g(ch), if ch == '\u{301}' { 3 } else { 1 })),
        );
        builder
            .add_table(&Gdef::new(Some(classes), None, None, None))
            .unwrap();
    }
    if !rules.gsub.is_empty() {
        let count = u16::try_from(rules.gsub.len()).unwrap();
        let mut features = vec![(*b"ccmp", rules.ccmp.unwrap_or_else(|| (0..count).collect()))];
        if !rules.dlig.is_empty() {
            features.push((*b"dlig", rules.dlig));
        }
        builder
            .add_table(&Gsub::new(
                scripts(features.len()),
                feature_list(features),
                LookupList::new(rules.gsub),
            ))
            .unwrap();
    }
    if !rules.gpos.is_empty() {
        let count = u16::try_from(rules.gpos.len()).unwrap();
        builder
            .add_table(&write_fonts::tables::gpos::Gpos::new(
                scripts(1),
                feature_list(vec![(*b"kern", (0..count).collect())]),
                LookupList::new(rules.gpos),
            ))
            .unwrap();
    }
    if !rules.kern.is_empty() {
        builder.add_raw(Tag::new(b"kern"), kern_table(rules.kern));
    }
    if rules.kern_classes {
        builder.add_raw(Tag::new(b"kern"), kern_classes_table());
    }
    if rules.aat {
        builder.add_raw(Tag::new(b"morx"), vec![0, 2, 0, 0, 0, 0, 0, 0]);
    }
    builder.build()
}

fn scripts(count: usize) -> ScriptList {
    let features: Vec<u16> = (0..u16::try_from(count).unwrap()).collect();
    ScriptList::new(
        [*b"DFLT", *b"latn"]
            .into_iter()
            .map(|tag| {
                ScriptRecord::new(
                    Tag::new(&tag),
                    Script::new(Some(LangSys::new(features.clone())), Vec::new()),
                )
            })
            .collect(),
    )
}

fn feature_list(features: Vec<([u8; 4], Vec<u16>)>) -> FeatureList {
    FeatureList::new(
        features
            .into_iter()
            .map(|(tag, lookups)| FeatureRecord::new(Tag::new(&tag), Feature::new(None, lookups)))
            .collect(),
    )
}

fn kern_table(mut pairs: Vec<(GlyphId16, GlyphId16, i16)>) -> Vec<u8> {
    pairs.sort();
    let count = u16::try_from(pairs.len()).unwrap();
    let mut table = Vec::new();
    let mut push = |value: u16| table.extend_from_slice(&value.to_be_bytes());
    push(0);
    push(1);
    push(0);
    push(14 + 6 * count);
    push(1);
    push(count);
    let entry_selector = u16::try_from(count.max(1).ilog2()).unwrap();
    let search_range = 6 * (1 << entry_selector);
    push(search_range);
    push(entry_selector);
    push(6 * count - search_range);
    for (left, right, value) in pairs {
        push(left.to_u16());
        push(right.to_u16());
        push(u16::from_be_bytes(value.to_be_bytes()));
    }
    table
}

fn kern_classes_table() -> Vec<u8> {
    let mut table = Vec::new();
    let mut push = |value: u16| table.extend_from_slice(&value.to_be_bytes());
    push(0);
    push(1);
    push(0);
    push(30);
    push(0x0201);
    push(4);
    push(14);
    push(20);
    push(26);
    push(g('T').to_u16());
    push(1);
    push(26);
    push(g(' ').to_u16());
    push(1);
    push(2);
    push(0);
    push(u16::from_be_bytes((-300_i16).to_be_bytes()));
    table
}

fn coverage(glyphs: &[GlyphId16]) -> CoverageTable {
    let mut glyphs = glyphs.to_vec();
    glyphs.sort();
    CoverageTable::format_1(glyphs)
}

fn classes(classes: &[(GlyphId16, u16)]) -> ClassDef {
    ClassDef::from_iter(classes.iter().copied())
}

fn moved(x_advance: i16) -> ValueRecord {
    ValueRecord::new().with_x_advance(x_advance)
}

pub(crate) fn pair(first: GlyphId16, second: GlyphId16, flag: LookupFlag) -> PositionLookup {
    PositionLookup::Pair(Lookup::new(
        flag,
        vec![PairPos::format_1(
            coverage(&[first]),
            vec![PairSet::new(vec![PairValueRecord::new(
                second,
                moved(-300),
                ValueRecord::new(),
            )])],
        )],
    ))
}

fn single(from: GlyphId16, to: GlyphId16) -> SubstitutionLookup {
    SubstitutionLookup::Single(Lookup::new(
        LookupFlag::empty(),
        vec![SingleSubst::format_2(coverage(&[from]), vec![to])],
    ))
}

pub(crate) fn ligature(
    components: &[GlyphId16],
    to: GlyphId16,
    flag: LookupFlag,
) -> SubstitutionLookup {
    SubstitutionLookup::Ligature(Lookup::new(
        flag,
        vec![LigatureSubst::format_1(
            coverage(&components[..1]),
            vec![LigatureSet::new(vec![Ligature::new(
                to,
                components[1..].to_vec(),
            )])],
        )],
    ))
}

/// One glyph made into several.
pub(crate) fn multiple(from: GlyphId16, to: &[GlyphId16]) -> SubstitutionLookup {
    SubstitutionLookup::Multiple(Lookup::new(
        LookupFlag::empty(),
        vec![MultipleSubst::format_1(
            coverage(&[from]),
            vec![Sequence::new(to.to_vec())],
        )],
    ))
}

fn second_at(index: u16) -> Vec<SequenceLookupRecord> {
    vec![SequenceLookupRecord::new(index, 1)]
}

fn in_context(context: SubstitutionLookup) -> Rules {
    Rules {
        gsub: vec![context, single(g(' '), extra(0))],
        ccmp: Some(vec![0]),
        ..Default::default()
    }
}

fn substitution_context(context: SequenceContext) -> SubstitutionLookup {
    SubstitutionLookup::Contextual(Lookup::new(
        LookupFlag::empty(),
        vec![SubstitutionSequenceContext::from(context)],
    ))
}

fn substitution_chain(context: ChainedSequenceContext) -> SubstitutionLookup {
    SubstitutionLookup::ChainContextual(Lookup::new(
        LookupFlag::empty(),
        vec![SubstitutionChainContext::from(context)],
    ))
}

fn anchor() -> AnchorTable {
    AnchorTable::format_1(0, 0)
}

fn joined(rules: Rules, texts: &[&str]) -> Vec<Option<usize>> {
    let mut cx = WordContexts::with_files(&[font(rules)]);
    let made = cx.family("Made");
    let style = ShapeStyle::new(&made, 20.0);

    let mut whole = ShapeContext::new();
    whole.set_shape_words(false);

    texts
        .iter()
        .map(|text| {
            let before = cx.shaper.stats();
            let input = ShapeInput {
                text,
                styles: std::slice::from_ref(&style),
                char_style_indices: &[],
                out_of_flow_boxes: &[],
                scale: 1.0,
                analysis: AnalysisOptions {
                    base_direction: BaseDirection::Ltr,
                    ..AnalysisOptions::default()
                },
                produce_unsafe_to_concat: false,
            };
            let by_words = cx.shaper.shape(&mut cx.fonts, &input);
            let by_whole = whole.shape(&mut cx.fonts, &input);
            assert_eq!(by_words.runs, by_whole.runs, "{text:?} runs diverged");
            assert_eq!(
                by_words.clusters_for_testing(),
                by_whole.clusters_for_testing(),
                "{text:?} clusters diverged"
            );
            assert_eq!(
                by_words.glyphs_for_testing(),
                by_whole.glyphs_for_testing(),
                "{text:?} glyphs diverged"
            );
            let after = cx.shaper.stats();
            let used_words = (after.words_reused, after.words_shaped)
                != (before.words_reused, before.words_shaped);
            used_words.then(|| after.words_joined - before.words_joined)
        })
        .collect()
}

const WHOLE: [Option<usize>; 2] = [None, None];

#[test]
fn a_font_without_rules_for_a_space_shapes_words_on_their_own() {
    assert_eq!(
        joined(Rules::default(), &["aa bb aa", "a\u{301} \u{301}b"]),
        [Some(0), Some(0)]
    );
}

#[test]
fn a_kerning_pair_with_a_space_joins_the_word_beside_it() {
    let none = LookupFlag::empty();
    let rules = Rules {
        gpos: vec![pair(g('T'), g(' '), none)],
        ..Default::default()
    };
    assert_eq!(joined(rules, &["aT bb aT", "aa bb"]), [Some(1), Some(0)]);

    let rules = Rules {
        gpos: vec![pair(g(' '), g('T'), none)],
        ..Default::default()
    };
    assert_eq!(joined(rules, &["aa Tb", "Ta bb"]), [Some(1), Some(0)]);

    let rules = Rules {
        kern: vec![(g('T'), g(' '), -300)],
        ..Default::default()
    };
    assert_eq!(joined(rules, &["aT bb", "aa bb"]), [Some(1), Some(0)]);

    let rules = Rules {
        kern: vec![(g(' '), g('T'), -300)],
        ..Default::default()
    };
    assert_eq!(joined(rules, &["aa Tb", "Ta bb"]), [Some(1), Some(0)]);
}

#[test]
fn a_kerning_pair_of_classes_with_a_space_joins_the_word_beside_it() {
    let class_pair = |values: [i16; 2], first: ClassDef| {
        PositionLookup::Pair(Lookup::new(
            LookupFlag::empty(),
            vec![PairPos::format_2(
                coverage(&[g('T'), g('a')]),
                first,
                classes(&[(g(' '), 1)]),
                vec![
                    Class1Record::new(vec![
                        Class2Record::new(moved(0), ValueRecord::new()),
                        Class2Record::new(moved(0), ValueRecord::new()),
                    ]),
                    Class1Record::new(vec![
                        Class2Record::new(moved(values[0]), ValueRecord::new()),
                        Class2Record::new(moved(values[1]), ValueRecord::new()),
                    ]),
                ],
            )],
        ))
    };
    let rules = Rules {
        gpos: vec![class_pair([0, -300], classes(&[(g('T'), 1)]))],
        ..Default::default()
    };
    assert_eq!(joined(rules, &["aT bb", "aa bb"]), [Some(1), Some(0)]);

    let rules = Rules {
        gpos: vec![class_pair([0, 0], classes(&[(g('T'), 1)]))],
        ..Default::default()
    };
    assert_eq!(joined(rules, &["aT bb", "aa bb"]), [Some(0), Some(0)]);

    let rules = Rules {
        gpos: vec![PositionLookup::Pair(Lookup::new(
            LookupFlag::empty(),
            vec![PairPos::format_2(
                coverage(&[g('T'), g('a')]),
                classes(&[(g('T'), 1)]),
                classes(&[(g(' '), 1)]),
                vec![
                    Class1Record::new(vec![
                        Class2Record::new(moved(0), ValueRecord::new()),
                        Class2Record::new(moved(-300), ValueRecord::new()),
                    ]),
                    Class1Record::new(vec![
                        Class2Record::new(moved(0), ValueRecord::new()),
                        Class2Record::new(moved(0), ValueRecord::new()),
                    ]),
                ],
            )],
        ))],
        ..Default::default()
    };
    assert_eq!(joined(rules, &["Ta bb", "aT bb"]), [Some(1), Some(0)]);

    let rules = Rules {
        gpos: vec![PositionLookup::Pair(Lookup::new(
            LookupFlag::empty(),
            vec![PairPos::format_2(
                coverage(&[g(' ')]),
                classes(&[(g(' '), 1)]),
                classes(&[(g('T'), 1)]),
                vec![
                    Class1Record::new(vec![
                        Class2Record::new(moved(0), ValueRecord::new()),
                        Class2Record::new(moved(0), ValueRecord::new()),
                    ]),
                    Class1Record::new(vec![
                        Class2Record::new(moved(-300), ValueRecord::new()),
                        Class2Record::new(moved(0), ValueRecord::new()),
                    ]),
                ],
            )],
        ))],
        ..Default::default()
    };
    assert_eq!(joined(rules, &["aa bb", "aT bb"]), WHOLE);
}

#[test]
fn a_space_and_marks_take_their_neighbours_where_marks_are_skipped() {
    let skip = LookupFlag::IGNORE_MARKS;
    let rules = Rules {
        gpos: vec![pair(g('T'), g(' '), skip)],
        marks: true,
        ..Default::default()
    };
    assert_eq!(
        joined(rules, &["aT\u{301} bb", "aa\u{301} bb"]),
        [Some(2), Some(2)]
    );
    // A character of two bytes before the space is no mark for that.
    let rules = Rules {
        gpos: vec![pair(g('T'), g(' '), skip)],
        marks: true,
        also: Some('\u{E9}'),
        ..Default::default()
    };
    assert_eq!(joined(rules, &["a\u{E9} bb"]), [Some(0)]);

    let rules = Rules {
        kern: vec![(g('T'), g(' '), -300)],
        marks: true,
        ..Default::default()
    };
    assert_eq!(
        joined(rules, &["aT\u{301} bb", "aa bb"]),
        [Some(2), Some(0)]
    );

    let rules = Rules {
        gsub: vec![SubstitutionLookup::Multiple(Lookup::new(
            LookupFlag::empty(),
            vec![MultipleSubst::format_1(
                coverage(&[g('T')]),
                vec![Sequence::new(vec![g('T'), g('\u{301}')])],
            )],
        ))],
        gpos: vec![pair(g('T'), g(' '), skip)],
        marks: true,
        ..Default::default()
    };
    assert_eq!(joined(rules, &["aT bb", "aa bb"]), [Some(1), Some(0)]);

    let rules = Rules {
        gpos: vec![pair(g(' '), g('\u{301}'), LookupFlag::empty())],
        marks: true,
        ..Default::default()
    };
    assert_eq!(
        joined(rules, &["aa \u{301}bb", "aa bb"]),
        [Some(0), Some(0)]
    );

    let rules = Rules {
        kern: vec![(g(' '), g('\u{301}'), -300)],
        marks: true,
        ..Default::default()
    };
    assert_eq!(
        joined(rules, &["aa \u{301}bb", "aa bb"]),
        [Some(0), Some(0)]
    );
}

#[test]
fn a_substitution_with_a_space_joins_the_words_on_both_sides() {
    let none = LookupFlag::empty();
    let rules = Rules {
        gsub: vec![ligature(&[g('T'), g(' ')], extra(0), none)],
        gpos: vec![pair(extra(0), g('b'), none)],
        ..Default::default()
    };
    assert_eq!(joined(rules, &["aT bb", "aa bb"]), [Some(2), Some(0)]);

    let rules = Rules {
        gsub: vec![ligature(&[g(' '), g('T')], extra(0), none)],
        gpos: vec![pair(g('a'), extra(0), none)],
        ..Default::default()
    };
    assert_eq!(joined(rules, &["aa Tb", "aa bb"]), [Some(1), Some(0)]);

    let mut rules = in_context(substitution_chain(ChainedSequenceContext::format_3(
        Vec::new(),
        vec![coverage(&[g(' ')])],
        vec![coverage(&[g('T')])],
        second_at(0),
    )));
    rules.gpos = vec![pair(g('a'), extra(0), none)];
    assert_eq!(joined(rules, &["aa Tb", "aa bb"]), [Some(1), Some(0)]);
}

#[test]
fn what_substitutions_make_of_the_glyph_beside_a_space_counts_too() {
    let rules = Rules {
        gsub: vec![
            substitution_chain(ChainedSequenceContext::format_3(
                vec![coverage(&[g('a')])],
                vec![coverage(&[g(' ')])],
                Vec::new(),
                second_at(0),
            )),
            single(g(' '), extra(0)),
            single(g('a'), extra(1)),
        ],
        ccmp: Some(vec![0, 2]),
        ..Default::default()
    };
    assert_eq!(joined(rules, &["a bb", "bb bb"]), [Some(2), Some(0)]);

    let rules = Rules {
        gsub: vec![
            substitution_chain(ChainedSequenceContext::format_3(
                Vec::new(),
                vec![coverage(&[g(' ')])],
                vec![coverage(&[g('b')])],
                second_at(0),
            )),
            single(g(' '), extra(0)),
            single(g('b'), extra(1)),
        ],
        ccmp: Some(vec![0, 2]),
        ..Default::default()
    };
    assert_eq!(joined(rules, &["aa b", "aa aa"]), [Some(1), Some(0)]);
}

#[test]
fn a_space_in_a_context_of_two_joins_the_words_on_both_sides() {
    let space_at = second_at(1);
    for (idx, context) in [
        substitution_context(SequenceContext::format_1(
            coverage(&[g('T')]),
            vec![Some(SequenceRuleSet::new(vec![SequenceRule::new(
                vec![g(' ')],
                space_at.clone(),
            )]))],
        )),
        substitution_context(SequenceContext::format_2(
            coverage(&[g('T')]),
            classes(&[(g('T'), 1), (g(' '), 2)]),
            vec![
                None,
                Some(ClassSequenceRuleSet::new(vec![ClassSequenceRule::new(
                    vec![2],
                    space_at.clone(),
                )])),
            ],
        )),
        substitution_context(SequenceContext::format_3(
            vec![coverage(&[g('T')]), coverage(&[g(' ')])],
            space_at.clone(),
        )),
        substitution_chain(ChainedSequenceContext::format_1(
            coverage(&[g(' ')]),
            vec![Some(ChainedSequenceRuleSet::new(vec![
                ChainedSequenceRule::new(vec![g('T')], Vec::new(), Vec::new(), second_at(0)),
            ]))],
        )),
        substitution_chain(ChainedSequenceContext::format_2(
            coverage(&[g(' ')]),
            classes(&[(g('T'), 1)]),
            classes(&[(g(' '), 1)]),
            ClassDef::from_iter::<[(GlyphId16, u16); 0]>([]),
            vec![
                None,
                Some(ChainedClassSequenceRuleSet::new(vec![
                    ChainedClassSequenceRule::new(vec![1], Vec::new(), Vec::new(), second_at(0)),
                ])),
            ],
        )),
        substitution_chain(ChainedSequenceContext::format_3(
            vec![coverage(&[g('T')])],
            vec![coverage(&[g(' ')])],
            Vec::new(),
            second_at(0),
        )),
    ]
    .into_iter()
    .enumerate()
    {
        let mut rules = in_context(context);
        rules.gpos = vec![pair(extra(0), g('b'), LookupFlag::empty())];
        assert_eq!(
            joined(rules, &["aT bb", "aa bb"]),
            [Some(2), Some(0)],
            "{idx}"
        );
    }

    let mut rules = in_context(SubstitutionLookup::Reverse(Lookup::new(
        LookupFlag::empty(),
        vec![ReverseChainSingleSubst::format_1(
            coverage(&[g(' ')]),
            vec![coverage(&[g('T')])],
            Vec::new(),
            vec![extra(0)],
        )],
    )));
    rules.gpos = vec![pair(extra(0), g('b'), LookupFlag::empty())];
    assert_eq!(
        joined(rules, &["aT bb", "aa bb", "aa aa"]),
        [Some(2), Some(1), Some(0)]
    );
}

#[test]
fn a_space_in_a_longer_context_shapes_text_whole() {
    for context in [
        substitution_chain(ChainedSequenceContext::format_3(
            vec![coverage(&[g('T')]), coverage(&[g('a')])],
            vec![coverage(&[g(' ')])],
            Vec::new(),
            second_at(0),
        )),
        substitution_chain(ChainedSequenceContext::format_3(
            Vec::new(),
            vec![coverage(&[g(' ')])],
            vec![coverage(&[g('T')]), coverage(&[g('b')])],
            second_at(0),
        )),
        substitution_context(SequenceContext::format_3(
            vec![
                coverage(&[g('a')]),
                coverage(&[g('T')]),
                coverage(&[g(' ')]),
            ],
            second_at(2),
        )),
    ] {
        assert_eq!(joined(in_context(context), &["aT bb", "aa Tb"]), WHOLE);
    }

    let rules = Rules {
        gsub: vec![
            substitution_context(SequenceContext::format_3(
                vec![coverage(&[g('T')]), coverage(&[g(' ')])],
                second_at(1),
            )),
            ligature(&[g(' '), g('a'), g('b')], extra(0), LookupFlag::empty()),
        ],
        ccmp: Some(vec![0]),
        ..Default::default()
    };
    assert_eq!(joined(rules, &["aT bb", "aa bb"]), WHOLE);

    let rules = Rules {
        gsub: vec![ligature(
            &[g('a'), g(' '), g('b')],
            extra(0),
            LookupFlag::empty(),
        )],
        ..Default::default()
    };
    assert_eq!(joined(rules, &["aa bb", "Ta Tb"]), WHOLE);
}

#[test]
fn what_a_feature_makes_of_a_space_is_a_space() {
    let rules = Rules {
        gsub: vec![single(g(' '), extra(0))],
        gpos: vec![pair(extra(0), g('T'), LookupFlag::empty())],
        ..Default::default()
    };
    assert_eq!(joined(rules, &["aa Tb", "aa bb"]), [Some(1), Some(0)]);
}

#[test]
fn a_ligature_of_a_space_and_its_mark_joins_the_words_on_both_sides() {
    let rules = Rules {
        gsub: vec![ligature(
            &[g(' '), g('\u{301}')],
            extra(0),
            LookupFlag::empty(),
        )],
        gpos: vec![pair(extra(0), g('b'), LookupFlag::empty())],
        marks: true,
        ..Default::default()
    };
    assert_eq!(
        joined(rules, &["aa \u{301}bb cc", "aa bb", " \u{301}bb cc"]),
        [Some(2), Some(0), Some(1)]
    );
}

#[test]
fn rules_reaching_further_shape_text_whole() {
    let rule_fonts = [
        Rules {
            gsub: vec![ligature(
                &[g('a'), g('b')],
                extra(0),
                LookupFlag::IGNORE_BASE_GLYPHS,
            )],
            ..Default::default()
        },
        Rules {
            gpos: vec![pair(g('a'), g('b'), LookupFlag::IGNORE_BASE_GLYPHS)],
            ..Default::default()
        },
        Rules {
            gpos: vec![PositionLookup::Cursive(Lookup::new(
                LookupFlag::empty(),
                vec![CursivePos::format_1(
                    coverage(&[g(' ')]),
                    vec![EntryExitRecord::new(Some(anchor()), Some(anchor()))],
                )],
            ))],
            ..Default::default()
        },
        Rules {
            gpos: vec![PositionLookup::MarkToBase(Lookup::new(
                LookupFlag::empty(),
                vec![MarkBasePos::format_1(
                    coverage(&[g(' ')]),
                    coverage(&[g('a')]),
                    MarkArray::new(vec![MarkRecord::new(0, anchor())]),
                    BaseArray::new(vec![BaseRecord::new(vec![Some(anchor())])]),
                )],
            ))],
            ..Default::default()
        },
        Rules {
            gpos: vec![PositionLookup::MarkToLig(Lookup::new(
                LookupFlag::empty(),
                vec![MarkLigPos::format_1(
                    coverage(&[g(' ')]),
                    coverage(&[g('a')]),
                    MarkArray::new(vec![MarkRecord::new(0, anchor())]),
                    LigatureArray::new(vec![LigatureAttach::new(vec![ComponentRecord::new(
                        vec![Some(anchor())],
                    )])]),
                )],
            ))],
            ..Default::default()
        },
        Rules {
            gpos: vec![PositionLookup::MarkToMark(Lookup::new(
                LookupFlag::empty(),
                vec![MarkMarkPos::format_1(
                    coverage(&[g(' ')]),
                    coverage(&[g('\u{301}')]),
                    MarkArray::new(vec![MarkRecord::new(0, anchor())]),
                    Mark2Array::new(vec![Mark2Record::new(vec![Some(anchor())])]),
                )],
            ))],
            ..Default::default()
        },
        Rules {
            gpos: vec![PositionLookup::MarkToMark(Lookup::new(
                LookupFlag::empty(),
                vec![MarkMarkPos::format_1(
                    coverage(&[g('\u{301}')]),
                    coverage(&[g(' ')]),
                    MarkArray::new(vec![MarkRecord::new(0, anchor())]),
                    Mark2Array::new(vec![Mark2Record::new(vec![Some(anchor())])]),
                )],
            ))],
            ..Default::default()
        },
        Rules {
            gpos: vec![
                PositionLookup::Contextual(Lookup::new(
                    LookupFlag::empty(),
                    vec![PositionSequenceContext::from(SequenceContext::format_3(
                        vec![
                            coverage(&[g('a')]),
                            coverage(&[g(' ')]),
                            coverage(&[g('b')]),
                        ],
                        second_at(1),
                    ))],
                )),
                pair(g(' '), g('b'), LookupFlag::empty()),
            ],
            ..Default::default()
        },
        Rules {
            gpos: vec![PositionLookup::ChainContextual(Lookup::new(
                LookupFlag::empty(),
                vec![PositionChainContext::from(
                    ChainedSequenceContext::format_3(
                        vec![coverage(&[g('a')])],
                        vec![coverage(&[g(' ')])],
                        vec![coverage(&[g('b')])],
                        Vec::new(),
                    ),
                )],
            ))],
            ..Default::default()
        },
        Rules {
            kern_classes: true,
            ..Default::default()
        },
        Rules {
            aat: true,
            ..Default::default()
        },
        // Lookups that skip base glyphs and take two glyphs together: the
        // two marks around a space are as good as side by side.
        Rules {
            gpos: vec![pair(
                g('\u{301}'),
                g('\u{301}'),
                LookupFlag::IGNORE_BASE_GLYPHS,
            )],
            marks: true,
            ..Default::default()
        },
        Rules {
            gpos: vec![PositionLookup::Cursive(Lookup::new(
                LookupFlag::IGNORE_BASE_GLYPHS,
                vec![CursivePos::format_1(
                    coverage(&[g('\u{301}')]),
                    vec![EntryExitRecord::new(Some(anchor()), Some(anchor()))],
                )],
            ))],
            marks: true,
            ..Default::default()
        },
        Rules {
            gpos: vec![
                PositionLookup::Contextual(Lookup::new(
                    LookupFlag::IGNORE_BASE_GLYPHS,
                    vec![PositionSequenceContext::from(SequenceContext::format_3(
                        vec![coverage(&[g('\u{301}')]), coverage(&[g('\u{301}')])],
                        second_at(1),
                    ))],
                )),
                pair(g('a'), g('b'), LookupFlag::empty()),
            ],
            marks: true,
            ..Default::default()
        },
        Rules {
            gpos: vec![PositionLookup::ChainContextual(Lookup::new(
                LookupFlag::IGNORE_BASE_GLYPHS,
                vec![PositionChainContext::from(
                    ChainedSequenceContext::format_3(
                        vec![coverage(&[g('\u{301}')])],
                        vec![coverage(&[g('\u{301}')])],
                        Vec::new(),
                        Vec::new(),
                    ),
                )],
            ))],
            marks: true,
            ..Default::default()
        },
    ];
    for rules in rule_fonts {
        assert_eq!(joined(rules, &["aa bb", "aT Tb"]), WHOLE);
    }
}

#[test]
fn marks_attached_by_a_lookup_that_skips_bases_stay_with_their_word() {
    // The shaper looks back for what a mark attaches to past marks alone,
    // whatever the lookup skips: no further than with a lookup that skips
    // nothing, so words are shaped on their own all the same. A single
    // adjustment looks at one glyph.
    let skip = LookupFlag::IGNORE_BASE_GLYPHS;
    let mark = g('\u{301}');
    let marks = || MarkArray::new(vec![MarkRecord::new(0, anchor())]);
    let rule_fonts = [
        Rules {
            gpos: vec![PositionLookup::MarkToBase(Lookup::new(
                skip,
                vec![MarkBasePos::format_1(
                    coverage(&[mark]),
                    coverage(&[g(' '), g('a')]),
                    marks(),
                    BaseArray::new(vec![
                        BaseRecord::new(vec![Some(anchor())]),
                        BaseRecord::new(vec![Some(anchor())]),
                    ]),
                )],
            ))],
            marks: true,
            ..Default::default()
        },
        Rules {
            gpos: vec![PositionLookup::MarkToLig(Lookup::new(
                skip,
                vec![MarkLigPos::format_1(
                    coverage(&[mark]),
                    coverage(&[g(' '), g('a')]),
                    marks(),
                    LigatureArray::new(vec![
                        LigatureAttach::new(vec![ComponentRecord::new(vec![Some(anchor())])]),
                        LigatureAttach::new(vec![ComponentRecord::new(vec![Some(anchor())])]),
                    ]),
                )],
            ))],
            marks: true,
            ..Default::default()
        },
        Rules {
            gpos: vec![PositionLookup::MarkToMark(Lookup::new(
                skip,
                vec![MarkMarkPos::format_1(
                    coverage(&[mark]),
                    coverage(&[mark]),
                    marks(),
                    Mark2Array::new(vec![Mark2Record::new(vec![Some(anchor())])]),
                )],
            ))],
            marks: true,
            ..Default::default()
        },
        Rules {
            gpos: vec![PositionLookup::Single(Lookup::new(
                skip,
                vec![SinglePos::format_1(coverage(&[mark]), moved(-300))],
            ))],
            marks: true,
            ..Default::default()
        },
    ];
    for rules in rule_fonts {
        assert_eq!(
            joined(
                rules,
                &[
                    "aa\u{301} bb",
                    "a\u{301} \u{301}b",
                    "aa \u{301}\u{301}b",
                    "a\u{301}\u{301} a\u{301}"
                ]
            ),
            [Some(0); 4]
        );
    }
}

#[test]
fn a_feature_off_unless_asked_for_is_not_looked_into() {
    let rules = Rules {
        gsub: vec![
            single(g('b'), g('b')),
            ligature(&[g('a'), g(' '), g('b')], extra(0), LookupFlag::empty()),
        ],
        ccmp: Some(vec![0]),
        dlig: vec![1],
        ..Default::default()
    };
    assert_eq!(joined(rules, &["aa bb", "bb aa"]), [Some(0), Some(0)]);
}

#[test]
fn a_font_with_many_glyphs_beside_a_space_shapes_text_whole() {
    let kerned = |count: u16| Rules {
        kern: (0..count)
            .map(|index| (extra(index), g(' '), -100))
            .collect(),
        ..Default::default()
    };
    assert_eq!(joined(kerned(256), &["aa bb"]), [Some(0)]);
    assert_eq!(joined(kerned(257), &["aa bb"]), [None]);

    let kerned = |count: u16| Rules {
        kern: (0..count)
            .map(|index| (g(' '), extra(index), -100))
            .collect(),
        ..Default::default()
    };
    assert_eq!(joined(kerned(256), &["aa bb"]), [Some(0)]);
    assert_eq!(joined(kerned(257), &["aa bb"]), [None]);
}

#[test]
fn a_cluster_of_more_characters_is_what_all_of_them_are() {
    // A space and its mark as one glyph, and a soft hyphen and the letter
    // after it as another: a cluster each.
    let rules = Rules {
        gsub: vec![
            ligature(&[g(' '), g('\u{301}')], extra(0), LookupFlag::empty()),
            ligature(&[also(), g('a')], extra(1), LookupFlag::empty()),
        ],
        also: Some('\u{AD}'),
        ..Default::default()
    };
    let mut cx = WordContexts::with_files(&[font(rules)]);
    let made = cx.family("Made");
    let style = ShapeStyle::new(&made, 20.0);
    let shaped = cx.shaper.shape(
        &mut cx.fonts,
        &ShapeInput::single("b \u{301}\u{AD}ab ", &style, AnalysisOptions::default()),
    );
    let clusters = shaped.clusters_for_testing();
    let ranges: Vec<_> = clusters.iter().map(|c| c.text_range.clone()).collect();
    assert_eq!(ranges, [0..1, 1..4, 4..7, 7..8, 8..9]);
    // Whitespace and ignorable when every character is; a soft hyphen when
    // the last is.
    let space_and_mark = &clusters[1];
    assert!(!space_and_mark.is_whitespace());
    // Nor does a space with more in its cluster separate words.
    assert!(!space_and_mark.is_word_separator() && clusters[4].is_word_separator());
    let hyphen_and_letter = &clusters[2];
    assert!(!hyphen_and_letter.is_default_ignorable() && !hyphen_and_letter.is_soft_hyphen());
    assert!(clusters[4].is_whitespace() && !clusters[3].is_whitespace());
}
