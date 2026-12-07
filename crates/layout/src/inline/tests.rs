//! Unit tests of breaking lines, measuring widths and building line boxes,
//! which share the layouts they are run on.

use computed_style::{OverflowWrap, TextAlign};
use std::ops::Range;
use text::{
    AnalysisOptions, Attributes, BaseDirection, FamilyId, FontFamily, LineBreakRule, ShapeContext,
    ShapeInput, ShapeStyle,
};
use text::{FontContext, ScaledMetrics, ShapedText};

use super::break_lines::{CommittedLine, EndBefore, InlineLayout, WrapState};
use super::items::{
    BREAK_TOLERANCE, BreakReason, FloatTrial, InlineBreakToken, LaidOutItem, LineArgs,
    LineHeightSpec, LineMetrics, PreparedItem, SoftHyphens, SpanStyle, TabStops, TextStyles,
    TrialLine, VerticalAlign, tab_advance,
};
use super::line_box::{BoxMetrics, LineBoxMetrics, StyleMetrics, align_line, shift_from_parent};

/// What a span of Ahem at `size` is measured with: its first available
/// font's metrics.
fn ahem_metrics(fonts: &mut FontContext, ahem: &[FamilyId], size: f32) -> Option<ScaledMetrics> {
    fonts
        .first_available_font(ahem, Attributes::default())
        .map(|font| text::selected_font_metrics(&font, size, &[]))
}

/// Each `(first byte, style)`, in order.
fn styles_of(ranges: &[(usize, u32)]) -> TextStyles {
    let mut styles = TextStyles::default();
    for &(start, style) in ranges {
        styles.push(start, style);
    }
    styles
}

/// The text of `shaped`'s runs as items, cut where `styles` end.
fn text_items(shaped: &ShapedText, styles: &TextStyles) -> Vec<PreparedItem> {
    let mut items = Vec::new();
    for run in 0..shaped.runs.len() {
        styles.push_run(&mut items, shaped, run);
    }
    items
}

/// Run `run` of `shaped` as a text item, all in the first style.
fn text_item(shaped: &ShapedText, run: usize) -> PreparedItem {
    let mut items = Vec::new();
    TextStyles::default().push_run(&mut items, shaped, run);
    items.pop().unwrap()
}

/// Each text item's bytes, style, level and first run.
fn texts(items: &[PreparedItem]) -> Vec<(Range<usize>, u32, u8, usize)> {
    items
        .iter()
        .filter_map(|item| match *item {
            PreparedItem::Text {
                start,
                end,
                style,
                bidi_level,
                first_run,
            } => Some((start.byte()..end.byte(), style, bidi_level, first_run)),
            _ => None,
        })
        .collect()
}

/// A text is cut into items where its styles end, its levels change
/// and other items are, and nowhere else: not where its fonts change.
#[test]
fn a_text_s_items_are_its_stretches_in_one_style_at_one_level() {
    let styles = styles_of(&[(0, 4), (3, 5), (3, 5), (7, 4), (9, 6)]);
    // A style given again goes on: four ranges.
    let ranges: Vec<_> = styles.ranges().iter().map(|r| (r.start, r.style)).collect();
    assert_eq!(ranges, [(0, 4), (3, 5), (7, 4), (9, 6)]);

    // One run in four styles: an item for each, in order.
    let one = build_ahem_layout(
        "aaaaaaaaaaaa",
        10.0,
        test_span(10.0),
        LineBreakRule::Normal,
        BaseDirection::Ltr,
        false,
    );
    let shaped = &one.shaped;
    assert_eq!(shaped.runs.len(), 1);
    let items = text_items(shaped, &styles);
    assert_eq!(
        texts(&items),
        [
            (0..3, 4, 0, 0),
            (3..7, 5, 0, 0),
            (7..9, 4, 0, 0),
            (9..12, 6, 0, 0)
        ]
    );
    // Where each is cut is kept as the text gives a cluster's place:
    // giving it back is not a search.
    for item in &items {
        let PreparedItem::Text { start, end, .. } = *item else {
            unreachable!("a text item");
        };
        assert_eq!(shaped.index_and_searched_for_testing(start).1, None);
        assert_eq!(shaped.index_and_searched_for_testing(end).1, None);
    }
    // A text with no ranges is all in the first style, and one whose
    // first range starts late has that style before it.
    assert_eq!(
        texts(&text_items(shaped, &TextStyles::default())),
        [(0..12, 0, 0, 0)]
    );
    assert_eq!(
        texts(&text_items(shaped, &styles_of(&[(2, 7), (4, 8)]))),
        [(0..4, 7, 0, 0), (4..12, 8, 0, 0)]
    );
    // Two ranges that start at one byte: the first has no character.
    assert_eq!(
        texts(&text_items(shaped, &styles_of(&[(0, 1), (5, 2), (5, 3)]))),
        [(0..5, 1, 0, 0), (5..12, 3, 0, 0)]
    );

    // Five runs in one style are one item, from the first run on; cut
    // by a style in the middle of the third, they are two.
    let words = sized("ab cd ef", |ch| ch != ' ', (0.0, 0.0), test_span(10.0));
    let shaped = &words.shaped;
    assert_eq!(shaped.runs.len(), 5);
    assert_eq!(texts(&words.items), [(0..8, 0, 0, 0)]);
    assert_eq!(
        texts(&text_items(shaped, &styles_of(&[(0, 0), (4, 1)]))),
        [(0..4, 0, 0, 0), (4..8, 1, 0, 2)]
    );
    // A style that ends where a run does: the next item starts with
    // the next run.
    assert_eq!(
        texts(&text_items(shaped, &styles_of(&[(0, 0), (3, 1)]))),
        [(0..3, 0, 0, 0), (3..8, 1, 0, 2)]
    );
    // Another item between two runs: the text after it is its own
    // item, in the same style.
    let mut items = Vec::new();
    let none = TextStyles::default();
    none.push_run(&mut items, shaped, 0);
    none.push_run(&mut items, shaped, 1);
    items.push(PreparedItem::Float {
        index: 0,
        bidi_level: 0,
    });
    none.push_run(&mut items, shaped, 2);
    none.push_run(&mut items, shaped, 3);
    assert_eq!(texts(&items), [(0..3, 0, 0, 0), (3..6, 0, 0, 2)]);
    assert_eq!(items.len(), 3);
    // A run the text doesn't have adds nothing.
    none.push_run(&mut items, shaped, 5);
    assert_eq!(items.len(), 3);
    // An item goes on only into the text right after it.
    let mut items = Vec::new();
    none.push_run(&mut items, shaped, 0);
    none.push_run(&mut items, shaped, 2);
    assert_eq!(texts(&items), [(0..2, 0, 0, 0), (3..5, 0, 0, 2)]);

    // Runs at other levels are other items, in one style too: Latin,
    // Hebrew and Latin from the left.
    let mixed = build_ahem_layout(
        "ab \u{05D0}\u{05D1} cd",
        10.0,
        test_span(10.0),
        LineBreakRule::Normal,
        BaseDirection::Ltr,
        false,
    );
    let levels: Vec<u8> = texts(&mixed.items).iter().map(|item| item.2).collect();
    assert_eq!(levels, [0, 1, 0]);
    let bytes: Vec<Range<usize>> = texts(&mixed.items).into_iter().map(|item| item.0).collect();
    assert_eq!(bytes, [0..3, 3..7, 7..10]);
}

/// How many clusters the first line of `layout` in `room` takes on
/// their own, with stretches of plain ones taken at once and without,
/// and where the line ends.
fn singly(layout: &InlineLayout, room: Option<f32>) -> (usize, usize, InlineBreakToken) {
    let args = LineArgs {
        line_x: 0.0,
        line_y: 0.0,
        room,
        indent: 0.0,
        floats: None,
    };
    let (mut at_once, mut each) = (0, 0);
    let line = layout
        .try_line_by(
            InlineBreakToken::start(),
            &args,
            true,
            &mut at_once,
            &mut false,
        )
        .unwrap();
    let other = layout
        .try_line_by(
            InlineBreakToken::start(),
            &args,
            false,
            &mut each,
            &mut false,
        )
        .unwrap();
    assert_eq!(line, other);
    (at_once, each, line.end_token)
}

/// Ordinary text is broken a stretch at a time: no cluster is taken on
/// its own but a tab, a soft hyphen, a forced break, and what follows
/// once a line overflows with no opportunity behind it.
#[test]
fn plain_clusters_of_a_line_are_taken_at_once() {
    let ahem = |text: &str, span: SpanStyle| {
        build_ahem_layout(
            text,
            10.0,
            span,
            LineBreakRule::Normal,
            BaseDirection::Ltr,
            false,
        )
    };
    let end = |layout: &InlineLayout, room| {
        let (at_once, each, token) = singly(layout, room);
        let cluster = token
            .cluster_index
            .map(|at| layout.shaped.index_for_testing(at));
        (at_once, each, cluster)
    };

    // "aaa bbb" and the space that hangs fit in 75px; "c" doesn't. A
    // cluster at a time, that is the eight on the line and the one that
    // doesn't fit.
    let words = ahem("aaa bbb ccc ddd", test_span(10.0));
    assert_eq!(end(&words, Some(75.0)), (0, 9, Some(8)));
    // All of it, in room for it.
    assert_eq!(end(&words, None), (0, 15, None));
    assert_eq!(end(&words, Some(150.0)), (0, 15, None));
    // Exactly "aaa": the space hangs, the line ends before "bbb". And
    // with the third letter ending where the line's room does.
    assert_eq!(end(&words, Some(30.0)), (0, 5, Some(4)));
    assert_eq!(end(&words, Some(30.0 - BREAK_TOLERANCE)), (0, 5, Some(4)));

    // A tab, a soft hyphen and a forced break are taken on their own,
    // and the stretches between them at once.
    assert_eq!(end(&ahem("aa\tbb cc", test_span(10.0)), None).0, 1);
    assert_eq!(end(&ahem("aa\u{AD}bb cc", test_span(10.0)), None).0, 1);
    assert_eq!(
        end(&ahem("aa bb\ncc", test_span(10.0)), None),
        (1, 6, Some(6))
    );
    // After a soft hyphen that leaves a hyphen to remember, so is the
    // cluster after it.
    let hyphens = SpanStyle {
        soft_hyphens: SoftHyphens::Hyphen(10.0),
        ..test_span(10.0)
    };
    assert_eq!(end(&ahem("aa\u{AD}bb cc", hyphens), None).0, 2);

    // A word wider than the line, with no opportunity before it: the
    // line overflows to the next one, a cluster at a time.
    let long = ahem("aaaaaaaaaa bb", test_span(10.0));
    assert_eq!(end(&long, Some(35.0)), (12, 12, Some(11)));
    // With one before it, the line ends there, and the word is left.
    let after = ahem("a aaaaaaaaaa bb", test_span(10.0));
    assert_eq!(end(&after, Some(35.0)), (0, 4, Some(2)));

    // Text that doesn't wrap is taken at once too, after its first
    // cluster (a line may end before that one, after text that wraps):
    // nowhere in it a line ends, in whatever room.
    let nowrap = SpanStyle {
        wrap: false,
        ..test_span(10.0)
    };
    assert_eq!(end(&ahem("aaa bbb", nowrap.clone()), None), (1, 7, None));
    assert_eq!(end(&ahem("aaa bbb", nowrap), Some(35.0)), (1, 7, None));

    // A space that `break-spaces` keeps takes room: it fits in 45px and
    // the line ends after it; in 35px it doesn't, and with nowhere to
    // end before it the line overflows to the first place after it, a
    // cluster at a time.
    let break_spaces = SpanStyle {
        break_spaces: true,
        ..test_span(10.0)
    };
    let spaces = ahem("aaa bbb", break_spaces.clone());
    assert_eq!(end(&spaces, None), (0, 7, None));
    assert_eq!(end(&spaces, Some(45.0)), (0, 5, Some(4)));
    assert_eq!(end(&spaces, Some(35.0)), (5, 5, Some(4)));
    // And a line may start after it where none starts after an
    // ordinary space: before a closing bracket.
    assert_eq!(
        end(&ahem("aa )b", break_spaces.clone()), Some(35.0)),
        (0, 4, Some(3))
    );
    assert_eq!(
        end(&ahem("aa )b", test_span(10.0)), Some(35.0)),
        (5, 5, None)
    );

    // `overflow-wrap` ends a line inside a word that doesn't fit, when
    // there is no opportunity before it; with one, there.
    for overflow_wrap in [OverflowWrap::Anywhere, OverflowWrap::BreakWord] {
        let breaks_words = SpanStyle {
            overflow_wrap,
            ..test_span(10.0)
        };
        assert_eq!(
            end(&ahem("aaaaaa", breaks_words.clone()), Some(35.0)),
            (0, 4, Some(3))
        );
        assert_eq!(
            end(&ahem("a aaaaaa", breaks_words.clone()), Some(35.0)),
            (0, 4, Some(2))
        );
        // Nor inside a grapheme cluster: a Devanagari conjunct of three
        // clusters in Ahem. With a letter before it, the line ends
        // before the conjunct; alone, it overflows.
        let conjunct = "\u{0928}\u{094D}\u{0926}\u{0940}";
        assert_eq!(
            end(
                &ahem(&format!("a{conjunct}"), breaks_words.clone()),
                Some(25.0)
            ),
            (0, 3, Some(1))
        );
        assert_eq!(
            end(&ahem(conjunct, breaks_words.clone()), Some(15.0)),
            (3, 3, None)
        );
        // Not before the line's first cluster, however narrow the line:
        // that one overflows, a cluster at a time.
        assert_eq!(
            end(&ahem("aaaa", breaks_words.clone()), Some(5.0)),
            (2, 2, Some(1))
        );
    }
}

/// One run of Ahem at 10px in two styles: `first` to byte `at`, then
/// `second`.
fn two_styles(text: &str, first: SpanStyle, second: SpanStyle, at: usize) -> InlineLayout {
    let mut fonts = FontContext::new_test_fonts();
    let ahem = fonts.resolve_families_direct(&[FontFamily::named("Ahem")]);
    let shape_style = ShapeStyle::new(&ahem, 10.0);
    let shaped = ShapeContext::new().shape(
        &mut fonts,
        &ShapeInput::single(text, &shape_style, AnalysisOptions::default()),
    );
    assert_eq!(shaped.runs.len(), 1);
    let items = text_items(&shaped, &styles_of(&[(0, 0), (at, 1)]));
    let metrics = [
        ahem_metrics(&mut fonts, &ahem, first.font_size),
        ahem_metrics(&mut fonts, &ahem, second.font_size),
    ];
    InlineLayout::new(
        &mut fonts,
        text.to_owned(),
        shaped,
        vec![first, second],
        metrics.to_vec(),
        items,
        false,
    )
}

/// The cluster the first line of `layout` in `room` ends before.
fn end_of(layout: &InlineLayout, room: f32) -> Option<usize> {
    singly(layout, Some(room))
        .2
        .cluster_index
        .map(|at| layout.shaped.index_for_testing(at))
}

/// Text that doesn't wrap is taken a stretch at a time too: none of the
/// text's opportunities in it ends a line, no space of it hangs, and a
/// line it doesn't fit ends where it could before it. Where it meets
/// text that wraps, a cluster is taken on its own: a line may end
/// before the first that doesn't wrap, and not before the first that
/// does.
#[test]
fn text_that_does_not_wrap_is_taken_at_once() {
    let nowrap = SpanStyle {
        wrap: false,
        ..test_span(10.0)
    };
    let end = |text: &str, first: &SpanStyle, second: &SpanStyle, at: usize, room: f32| {
        let layout = two_styles(text, first.clone(), second.clone(), at);
        (singly(&layout, Some(room)).0, end_of(&layout, room))
    };
    let wraps = test_span(10.0);
    // "aa bb cc" fits after "a ", in just the room for it too: the
    // line ends with the text.
    assert_eq!(end("a aa bb cc", &wraps, &nowrap, 2, 105.0), (1, None));
    assert_eq!(
        end("a aa bb cc", &wraps, &nowrap, 2, 100.0 - BREAK_TOLERANCE),
        (1, None)
    );
    // It doesn't in 95px, nor "aa bb" in 65px: the line ends before
    // all of it, at none of its spaces.
    assert_eq!(end("a aa bb cc", &wraps, &nowrap, 2, 95.0), (1, Some(2)));
    assert_eq!(end("a aa bb cc", &wraps, &nowrap, 2, 65.0), (1, Some(2)));
    // With nowhere to end before it, the line goes on past its room.
    assert_eq!(end("aaa bb cc", &nowrap, &nowrap, 2, 35.0), (1, None));
    // Its space takes room at the end of a line as its letters do:
    // "a bb" fits in 45px, the space after doesn't.
    assert_eq!(end("a bb ", &wraps, &nowrap, 2, 45.0), (1, Some(2)));
    assert_eq!(end("a bb ", &wraps, &wraps, 2, 45.0), (0, None));
    // No line ends before the first cluster that wraps after one that
    // doesn't, whatever the text has there: "bbbb" overflows.
    // (With nowhere to end, the rest of it goes a cluster at a time.)
    assert_eq!(end("aa bbbb", &nowrap, &wraps, 3, 45.0), (5, None));
    // Nor inside a word of it, where `overflow-wrap` would have one.
    let breaks_words = SpanStyle {
        overflow_wrap: OverflowWrap::BreakWord,
        ..nowrap.clone()
    };
    assert_eq!(
        end("aaaaaa", &breaks_words, &breaks_words, 3, 35.0),
        (1, None)
    );

    // Measured, it is all one piece, its spaces too.
    let layout = two_styles("a aa bb ", wraps.clone(), nowrap.clone(), 2);
    let (mut at_once, mut each) = (0, 0);
    let widths = layout.content_widths_by(0.0, true, &mut at_once);
    assert_eq!(widths, layout.content_widths_by(0.0, false, &mut each));
    assert_eq!((widths, at_once, each), ((60.0, 80.0), 1, 8));
}

/// A stretch that fits leaves the line the places it could end at: the
/// last opportunity, and the last place inside a word after it. What
/// follows, in a style that doesn't wrap, ends the line there when it
/// doesn't fit.
#[test]
fn a_stretch_that_fits_leaves_where_the_line_could_end() {
    let nowrap = SpanStyle {
        wrap: false,
        ..test_span(10.0)
    };
    let breaks_words = SpanStyle {
        overflow_wrap: OverflowWrap::BreakWord,
        ..test_span(10.0)
    };
    let end = |text: &str, first: SpanStyle, at: usize, room: f32| {
        let layout = two_styles(text, first, nowrap.clone(), at);
        let (at_once, _, token) = singly(&layout, Some(room));
        let cluster = token
            .cluster_index
            .map(|at| layout.shaped.index_for_testing(at));
        (at_once, cluster)
    };
    // "aaaa" fits, "bbbb" after it doesn't: the line ends inside "aaaa",
    // before its last letter. The first `b` is taken on its own.
    assert_eq!(end("aaaabbbb", breaks_words.clone(), 4, 55.0), (1, Some(3)));
    // With an opportunity before, there: after "a ".
    assert_eq!(end("a aabbbb", breaks_words.clone(), 4, 55.0), (1, Some(2)));
    assert_eq!(end("a aabbbb", test_span(10.0), 4, 55.0), (1, Some(2)));
    // An opportunity after a place inside a word: at the opportunity.
    assert_eq!(
        end("aaa abbbb", breaks_words.clone(), 5, 65.0),
        (1, Some(4))
    );
    // Without `overflow-wrap`, and no opportunity, nowhere.
    assert_eq!(end("aaaabbbb", test_span(10.0), 4, 55.0), (1, None));
    // A word that goes on in a style with `overflow-wrap` and doesn't
    // fit: the line ends at the opportunity before the word, not
    // inside it.
    let (at_once, _, token) = singly(
        &two_styles("a aaaaaa", test_span(10.0), breaks_words.clone(), 4),
        Some(55.0),
    );
    assert_eq!((at_once, token.cluster_index.is_some()), (0, true));
    assert_eq!(
        end_of(
            &two_styles("a aaaaaa", test_span(10.0), breaks_words.clone(), 4),
            55.0
        ),
        Some(2)
    );
    // And a word that started in such a style: inside it, where that
    // style ended it could.
    let layout = two_styles("aaaaaaa", breaks_words.clone(), test_span(10.0), 3);
    assert_eq!(singly(&layout, Some(35.0)).0, 0);
    assert_eq!(end_of(&layout, 35.0), Some(2));
    // After a space `break-spaces` keeps at the stretch's end, a line
    // may start with what follows.
    let break_spaces = SpanStyle {
        break_spaces: true,
        ..test_span(10.0)
    };
    assert_eq!(end("aa )bbb", break_spaces.clone(), 3, 45.0), (1, Some(3)));
    assert_eq!(end("aa )bbb", test_span(10.0), 3, 45.0), (1, None));
}

/// A stretch ends where its style does, in the middle of a run too:
/// what follows in a style that doesn't wrap has no opportunities.
#[test]
fn a_stretch_of_plain_clusters_ends_with_its_style() {
    let nowrap = SpanStyle {
        wrap: false,
        ..test_span(10.0)
    };
    let layout = two_styles("aaa bbb ccc", test_span(10.0), nowrap, 4);
    // "aaa bbb " fits in 80px and "c" doesn't: the line ends before
    // "bbb", the only opportunity. Each style's clusters are taken at
    // once, but for the first that doesn't wrap, which the line may
    // end before.
    let (at_once, each, token) = singly(&layout, Some(80.0));
    assert_eq!((at_once, each), (1, 9));
    assert_eq!(
        token
            .cluster_index
            .map(|at| layout.shaped.index_for_testing(at)),
        Some(4)
    );
    let (mut at_once, mut each) = (0, 0);
    let widths = layout.content_widths_by(0.0, true, &mut at_once);
    assert_eq!(widths, layout.content_widths_by(0.0, false, &mut each));
    assert_eq!((widths, at_once, each), ((70.0, 110.0), 1, 11));
}

/// Before a cluster a line may end at an opportunity of the text or
/// after a space `break-spaces` keeps, and inside a word where the
/// style has it; not inside a grapheme cluster, nor after a cluster
/// that doesn't wrap.
#[test]
fn a_line_may_end_before_a_cluster_by_one_set_of_rules() {
    let mut wrap = WrapState::new();
    assert_eq!(
        wrap.before_cluster(true, true, true),
        EndBefore::Opportunity(SoftHyphens::Break)
    );
    wrap.after_cluster(false, SoftHyphens::Break);
    assert_eq!(wrap.before_cluster(true, false, true), EndBefore::InWord);
    wrap.after_cluster(false, SoftHyphens::Break);
    // Inside a grapheme cluster, whatever the text says.
    assert_eq!(wrap.before_cluster(false, true, true), EndBefore::No);
    wrap.after_cluster(false, SoftHyphens::Break);

    // After a cluster that doesn't wrap, and no further.
    assert_eq!(
        wrap.before_cluster(true, true, false),
        EndBefore::Opportunity(SoftHyphens::Break)
    );
    wrap.after_cluster(false, SoftHyphens::Break);
    assert_eq!(wrap.before_cluster(true, true, true), EndBefore::No);
    wrap.after_cluster(false, SoftHyphens::Break);
    assert_eq!(
        wrap.before_cluster(true, true, true),
        EndBefore::Opportunity(SoftHyphens::Break)
    );

    // After a space `break-spaces` keeps, once, and not inside a
    // grapheme cluster.
    wrap.after_cluster(true, SoftHyphens::Break);
    assert_eq!(
        wrap.before_cluster(true, false, true),
        EndBefore::Opportunity(SoftHyphens::Break)
    );
    wrap.after_cluster(false, SoftHyphens::Break);
    assert_eq!(wrap.before_cluster(true, false, true), EndBefore::InWord);
    wrap.after_cluster(true, SoftHyphens::Break);
    assert_eq!(wrap.before_cluster(false, false, true), EndBefore::No);
    wrap.after_cluster(false, SoftHyphens::Break);
    assert_eq!(wrap.before_cluster(true, false, true), EndBefore::InWord);

    // A soft hyphen has its say over the opportunity after it, and
    // over that one only.
    wrap.after_cluster(false, SoftHyphens::Hyphen(5.0));
    assert_eq!(
        wrap.before_cluster(true, true, true),
        EndBefore::Opportunity(SoftHyphens::Hyphen(5.0))
    );
    wrap.after_cluster(false, SoftHyphens::NoBreak);
    assert_eq!(wrap.before_cluster(true, true, true), EndBefore::InWord);
    wrap.after_cluster(false, SoftHyphens::Break);
    assert_eq!(
        wrap.before_cluster(true, true, true),
        EndBefore::Opportunity(SoftHyphens::Break)
    );
}

/// An atomic inline's opportunities are its own: no soft hyphen before
/// it has a say, there or after.
#[test]
fn a_line_may_end_before_an_atomic_inline_by_the_same_rules() {
    let mut wrap = WrapState::new();
    assert!(wrap.before_atomic(true, true));
    // The text starts with it: nowhere a line ends.
    assert!(!wrap.before_atomic(false, true));
    // After one that doesn't wrap, and no further.
    assert!(wrap.before_atomic(true, false));
    assert!(!wrap.before_atomic(true, true));
    assert!(wrap.before_atomic(true, true));

    // After a space `break-spaces` keeps, once.
    wrap.after_cluster(true, SoftHyphens::Break);
    assert!(wrap.before_atomic(false, true));
    assert!(!wrap.before_atomic(false, true));

    // A soft hyphen has no say, before it or after.
    wrap.after_cluster(false, SoftHyphens::NoBreak);
    assert!(wrap.before_atomic(true, true));
    wrap.after_cluster(false, SoftHyphens::Hyphen(5.0));
    assert!(wrap.before_atomic(true, true));
    assert_eq!(
        wrap.before_cluster(true, true, true),
        EndBefore::Opportunity(SoftHyphens::Break)
    );
}

/// An open tag takes the opportunity before what follows it: a line
/// ends before the tag, and not between it and that content.
#[test]
fn an_open_tag_takes_the_opportunity_before_what_follows_it() {
    // No opportunity after it: nothing is taken.
    let mut wrap = WrapState::new();
    assert_eq!(wrap.before_open_tag(|_| false), None);
    assert_eq!(
        wrap.before_cluster(true, true, true),
        EndBefore::Opportunity(SoftHyphens::Break)
    );

    // One after it: a line may end before the tag, with what the soft
    // hyphen before it does there, and not before what follows.
    wrap.after_cluster(false, SoftHyphens::Hyphen(5.0));
    assert_eq!(
        wrap.before_open_tag(|_| true),
        Some(SoftHyphens::Hyphen(5.0))
    );
    // A tag right after it finds the opportunity taken, and doesn't ask.
    assert_eq!(wrap.before_open_tag(|_| panic!("asked again")), None);
    assert_eq!(wrap.before_cluster(true, true, true), EndBefore::No);
    wrap.after_cluster(false, SoftHyphens::Break);
    assert_eq!(
        wrap.before_cluster(true, true, true),
        EndBefore::Opportunity(SoftHyphens::Break)
    );
    // An atomic inline is held as a cluster is.
    wrap.after_cluster(false, SoftHyphens::Break);
    assert_eq!(wrap.before_open_tag(|_| true), Some(SoftHyphens::Break));
    assert!(!wrap.before_atomic(true, true));
    assert!(wrap.before_atomic(true, true));

    // What follows is asked about with the space before the tag, which
    // is still the space before that content.
    wrap.after_cluster(true, SoftHyphens::Break);
    let mut asked = None;
    assert_eq!(
        wrap.before_open_tag(|after_space| {
            asked = Some(after_space);
            false
        }),
        None
    );
    assert_eq!(asked, Some(true));
    assert_eq!(
        wrap.before_cluster(true, false, true),
        EndBefore::Opportunity(SoftHyphens::Break)
    );
    wrap.after_cluster(false, SoftHyphens::Break);
    assert_eq!(
        wrap.before_open_tag(|after_space| {
            asked = Some(after_space);
            false
        }),
        None
    );
    assert_eq!(asked, Some(false));

    // After a cluster that doesn't wrap no line ends before the tag,
    // and none between it and what follows.
    let mut wrap = WrapState::new();
    assert_eq!(
        wrap.before_cluster(true, true, false),
        EndBefore::Opportunity(SoftHyphens::Break)
    );
    wrap.after_cluster(false, SoftHyphens::Break);
    assert_eq!(wrap.before_open_tag(|_| true), None);
    assert_eq!(wrap.before_open_tag(|_| panic!("asked again")), None);
}

/// Lines as short as they can be end inside a word only under
/// `overflow-wrap: anywhere`.
#[test]
fn the_narrowest_lines_end_inside_a_word_only_where_anywhere() {
    let hyphen = SoftHyphens::Hyphen(5.0);
    assert_eq!(
        EndBefore::Opportunity(hyphen).at_the_narrowest(false),
        Some(hyphen)
    );
    assert_eq!(
        EndBefore::Opportunity(hyphen).at_the_narrowest(true),
        Some(hyphen)
    );
    assert_eq!(EndBefore::InWord.at_the_narrowest(false), None);
    assert_eq!(
        EndBefore::InWord.at_the_narrowest(true),
        Some(SoftHyphens::Break)
    );
    assert_eq!(EndBefore::No.at_the_narrowest(false), None);
    assert_eq!(EndBefore::No.at_the_narrowest(true), None);
}

/// And measured a stretch at a time, to the same widths.
#[test]
fn plain_clusters_are_measured_at_once() {
    let widths = |text: &str, span: SpanStyle| {
        let layout = build_ahem_layout(
            text,
            10.0,
            span,
            LineBreakRule::Normal,
            BaseDirection::Ltr,
            false,
        );
        let (mut at_once, mut each) = (0, 0);
        let widths = layout.content_widths_by(0.0, true, &mut at_once);
        assert_eq!(widths, layout.content_widths_by(0.0, false, &mut each));
        (widths, at_once, each)
    };
    // The widest word, and all of it (a space at the end hangs only
    // when there is no room for it).
    assert_eq!(
        widths("aaa bbbbb cc ", test_span(10.0)),
        ((50.0, 130.0), 0, 13)
    );
    assert_eq!(
        widths("aa\tbbb\nc d", test_span(10.0)),
        ((30.0, 60.0), 2, 10)
    );
    let nowrap = SpanStyle {
        wrap: false,
        ..test_span(10.0)
    };
    assert_eq!(widths("aaa bbbbb", nowrap), ((90.0, 90.0), 1, 9));
    // Every letter is a place to break with `overflow-wrap: anywhere`,
    // none more with `break-word`.
    let anywhere = SpanStyle {
        overflow_wrap: OverflowWrap::Anywhere,
        ..test_span(10.0)
    };
    assert_eq!(widths("aaa bbbbb", anywhere.clone()), ((10.0, 90.0), 0, 9));
    // But not inside a grapheme cluster: a Devanagari conjunct of three
    // clusters in Ahem.
    assert_eq!(
        widths("a\u{0928}\u{094D}\u{0926}\u{0940}", anywhere),
        ((40.0, 50.0), 0, 4)
    );
    let break_word = SpanStyle {
        overflow_wrap: OverflowWrap::BreakWord,
        ..test_span(10.0)
    };
    assert_eq!(widths("aaa bbbbb", break_word), ((50.0, 90.0), 0, 9));
    // A space `break-spaces` keeps is part of its line, and a line may
    // start after it, before a closing bracket too.
    let break_spaces = SpanStyle {
        break_spaces: true,
        ..test_span(10.0)
    };
    assert_eq!(
        widths("aaa bb ", break_spaces.clone()),
        ((40.0, 70.0), 0, 7)
    );
    assert_eq!(
        widths("aa )bbbb", break_spaces.clone()),
        ((50.0, 80.0), 0, 8)
    );
    assert_eq!(widths("aa )bbbb", test_span(10.0)), ((80.0, 80.0), 0, 8));

    // Spaces hang at the end of a line in the block's direction only:
    // Latin words in a block from the right keep theirs.
    let from_right = build_ahem_layout(
        "aaa bbbbb cc",
        10.0,
        test_span(10.0),
        LineBreakRule::Normal,
        BaseDirection::Rtl,
        false,
    );
    assert!(from_right.shaped.runs.iter().all(|run| run.bidi_level == 2));
    let widths = from_right.content_widths_by(0.0, true, &mut 0);
    assert_eq!(widths, from_right.content_widths_by(0.0, false, &mut 0));
    assert_eq!(widths, (60.0, 120.0));

    // Spaces that hang are the ones a line ends with, whichever
    // stretch each is of: here a style ends between two.
    let between = two_styles("a  b", test_span(10.0), test_span(10.0), 2);
    let widths = between.content_widths_by(0.0, true, &mut 0);
    assert_eq!(widths, between.content_widths_by(0.0, false, &mut 0));
    assert_eq!(widths, (10.0, 40.0));
}

/// Ahem shaped at 20px where `big` says, with the letter and word
/// spacing of `spaced`, and at 10px elsewhere: a run for each stretch
/// of a size. All one item in one style, `span`, when nothing is
/// spaced; a style's spacing is all its text's, so with one the
/// stretches of each size are in a style of their own, and each an
/// item.
fn sized(
    text: &str,
    big: impl Fn(char) -> bool,
    spaced: (f32, f32),
    span: SpanStyle,
) -> InlineLayout {
    let mut fonts = FontContext::new_test_fonts();
    let ahem = fonts.resolve_families_direct(&[FontFamily::named("Ahem")]);
    let shape_styles = [
        ShapeStyle::new(&ahem, 10.0),
        ShapeStyle {
            letter_spacing: spaced.0,
            word_spacing: spaced.1,
            ..ShapeStyle::new(&ahem, 20.0)
        },
    ];
    let mut sizes = TextStyles::default();
    for (byte, ch) in text.char_indices() {
        sizes.push(byte, u32::from(big(ch)));
    }
    let shaped = ShapeContext::new().shape(
        &mut fonts,
        &ShapeInput {
            text,
            styles: &shape_styles,
            style_ranges: sizes.ranges(),
            out_of_flow_boxes: &[],
            scale: 1.0,
            analysis: AnalysisOptions::default(),
            produce_unsafe_to_concat: false,
        },
    );
    let mut styles = TextStyles::default();
    if spaced != (0.0, 0.0) {
        for (byte, ch) in text.char_indices() {
            styles.push(byte, u32::from(big(ch)));
        }
    }
    let items = text_items(&shaped, &styles);
    let metrics = ahem_metrics(&mut fonts, &ahem, span.font_size);
    InlineLayout::new(
        &mut fonts,
        text.to_owned(),
        shaped,
        vec![span.clone(), span],
        vec![metrics, metrics],
        items,
        false,
    )
}

/// The text of each line of `layout` broken in `room`.
fn lines_of(layout: &mut InlineLayout, room: f32) -> Vec<Range<usize>> {
    break_all(layout, Some(room), 0.0, TextAlign::Start);
    layout
        .lines()
        .iter()
        .map(|line| line.text_range.clone())
        .collect()
}

/// A stretch is of every run of its item: a line of several is taken at
/// once, and ends in whichever its room does.
#[test]
fn a_stretch_goes_on_through_the_runs_of_its_item() {
    let end = |layout: &InlineLayout, room| {
        let (at_once, each, token) = singly(layout, room);
        let cluster = token
            .cluster_index
            .map(|at| layout.shaped.index_for_testing(at));
        (at_once, each, token.item_index, cluster)
    };
    // The words at 20px and the spaces at 10px: five runs, one item.
    let mut words = sized("ab cd ef", |ch| ch != ' ', (0.0, 0.0), test_span(10.0));
    assert_eq!(words.shaped.runs.len(), 5);
    assert_eq!(words.items.len(), 1);
    assert_eq!(end(&words, None), (0, 8, 1, None));
    assert_eq!(end(&words, Some(140.0)), (0, 8, 1, None));
    // "ab " comes to 50 and `c` to 70; `d` ends past 75. The line ends
    // before "cd", the third run's first cluster.
    assert_eq!(end(&words, Some(75.0)), (0, 5, 0, Some(3)));
    // Before "ef", past a space that hangs and is a run of its own.
    assert_eq!(end(&words, Some(95.0)), (0, 7, 0, Some(6)));
    assert_eq!(end(&words, Some(139.0)), (0, 8, 0, Some(6)));
    // The lines after the first start inside the item, at a run's
    // first cluster.
    assert_eq!(lines_of(&mut words, 75.0), [0..3, 3..6, 6..8]);
    assert_eq!(lines_of(&mut words, 95.0), [0..6, 6..8]);
    assert_eq!(lines_of(&mut words, 45.0), [0..3, 3..6, 6..8]);
    assert_eq!(lines_of(&mut words, 140.0), vec![0..8]);

    // Inside a word of three runs, where `overflow-wrap` lets it: in
    // the second run, and at the third's first cluster.
    let breaks_words = SpanStyle {
        overflow_wrap: OverflowWrap::Anywhere,
        ..test_span(10.0)
    };
    let mut word = sized("abcdef", |ch| "cd".contains(ch), (0.0, 0.0), breaks_words);
    assert_eq!((word.shaped.runs.len(), word.items.len()), (3, 1));
    assert_eq!(end(&word, Some(45.0)), (0, 4, 0, Some(3)));
    assert_eq!(end(&word, Some(65.0)), (0, 5, 0, Some(4)));
    assert_eq!(end(&word, Some(25.0)), (0, 3, 0, Some(2)));
    assert_eq!(lines_of(&mut word, 45.0), [0..3, 3..6]);
    assert_eq!(lines_of(&mut word, 25.0), [0..2, 2..3, 3..4, 4..6]);

    // A tab in a later run: the stretch stops at it, and the one
    // after it starts there.
    let mut tabbed = sized("ab CD\tef GH", |ch| ch.is_ascii_uppercase(), (0.0, 0.0), {
        test_span(10.0)
    });
    assert_eq!((tabbed.shaped.runs.len(), tabbed.items.len()), (4, 1));
    assert_eq!(end(&tabbed, None), (1, 11, 1, None));
    assert_eq!(end(&tabbed, Some(125.0)), (1, 10, 0, Some(9)));
    assert_eq!(lines_of(&mut tabbed, 125.0), [0..9, 9..11]);

    // The item's text on a line is one run of it, through the shaped
    // runs it is in: the first line of the words is of four, and as
    // wide as they come to.
    break_all(&mut words, Some(95.0), 0.0, TextAlign::Start);
    let runs: Vec<Vec<usize>> = words.lines()[0]
        .items
        .iter()
        .filter_map(|item| match item {
            LaidOutItem::GlyphRun(run) => Some(
                words
                    .shaped
                    .run_parts(&run.span.cluster_range)
                    .map(|(run, _)| run)
                    .collect(),
            ),
            _ => None,
        })
        .collect();
    assert_eq!(runs, [[0, 1, 2, 3]]);
    assert_eq!(glyph_runs(&words), [(0, 0..6, 0.0, 100.0)]);

    // Items with spacing go a cluster at a time, and no stretch goes
    // on into one or out of one.
    for spaced in [(2.0, 0.0), (0.0, 2.0)] {
        let mut spaced = sized("ab cd ef", |ch| ch != ' ', spaced, test_span(10.0));
        assert_eq!(spaced.items.len(), 5);
        let (at_once, each, _) = singly(&spaced, None);
        assert_eq!((at_once, each), (6, 8));
        assert_eq!(lines_of(&mut spaced, 75.0).len(), 3);
    }
}

/// Each glyph run of the first line of `layout`: its brush, the bytes
/// of its clusters, where it starts and what it comes to.
fn glyph_runs(layout: &InlineLayout) -> Vec<(u32, Range<usize>, f32, f32)> {
    layout.lines()[0]
        .items
        .iter()
        .filter_map(|item| match item {
            LaidOutItem::GlyphRun(run) => Some((
                run.brush,
                run.span.text_range(&layout.shaped).unwrap(),
                run.offset,
                run.advance,
            )),
            _ => None,
        })
        .collect()
}

/// The clusters of a run a line takes are a slice for each item they
/// are of, so each style's are laid out as its own, in its brush; from
/// the right, the later style's first.
#[test]
fn a_line_s_text_is_laid_out_an_item_at_a_time() {
    let second = SpanStyle {
        brush: 7,
        ..test_span(10.0)
    };
    let mut layout = two_styles("aaa bbb", test_span(10.0), second.clone(), 4);
    break_all(&mut layout, None, 0.0, TextAlign::Start);
    assert_eq!(
        glyph_runs(&layout),
        [(0, 0..4, 0.0, 40.0), (7, 4..7, 40.0, 30.0)]
    );
    // On two lines, the second style's is the second line's.
    break_all(&mut layout, Some(45.0), 0.0, TextAlign::Start);
    assert_eq!(layout.line_count(), 2);
    assert_eq!(glyph_runs(&layout), [(0, 0..4, 0.0, 40.0)]);

    // Four Hebrew letters, a run from the right, the last two in the
    // second style: those are laid out first.
    let hebrew = "\u{05D0}\u{05D1}\u{05D2}\u{05D3}";
    let mut layout = two_styles(hebrew, test_span(10.0), second, 4);
    assert_eq!(layout.shaped.runs[0].bidi_level, 1);
    break_all(&mut layout, None, 0.0, TextAlign::Start);
    let runs = glyph_runs(&layout);
    assert_eq!(runs.len(), 2);
    assert_eq!((runs[0].0, runs[0].1.clone()), (7, 4..8));
    assert_eq!((runs[1].0, runs[1].1.clone()), (0, 0..4));
    assert_eq!(runs[0].2, 0.0);
    assert_eq!(runs[1].2, runs[0].3);
    assert!(runs[0].3 > 0.0 && runs[1].3 > 0.0);
}

/// Whether a space at a line's end hangs is its own style's to say.
#[test]
fn a_space_at_a_line_s_end_hangs_by_its_own_style() {
    let break_spaces = SpanStyle {
        break_spaces: true,
        ..test_span(10.0)
    };
    let hanging = |first: SpanStyle, second: SpanStyle| {
        let mut layout = two_styles("aa ", first, second, 2);
        break_all(&mut layout, Some(20.0), 0.0, TextAlign::Start);
        assert_eq!(layout.line_count(), 1);
        layout.lines()[0].metrics.hanging_advance
    };
    // The space is past the room, in a style that lets it hang, after
    // text in one that doesn't; and the other way around it doesn't
    // hang (it is past the room with nowhere to end the line before
    // it).
    let hangs = hanging(break_spaces.clone(), test_span(10.0));
    assert!((hangs - 10.0).abs() <= 2.0 * BREAK_TOLERANCE, "{hangs}");
    assert_eq!(hanging(test_span(10.0), break_spaces), 0.0);
}

/// What measures a text reads the stretches breaking its lines does,
/// through the runs that follow too.
#[test]
fn plain_clusters_of_several_runs_are_measured_at_once() {
    let widths = |layout: &InlineLayout| {
        let (mut at_once, mut each) = (0, 0);
        let widths = layout.content_widths_by(0.0, true, &mut at_once);
        assert_eq!(widths, layout.content_widths_by(0.0, false, &mut each));
        (widths, at_once, each)
    };
    let words = sized("ab cd ef", |ch| ch != ' ', (0.0, 0.0), test_span(10.0));
    assert_eq!(widths(&words), ((40.0, 140.0), 0, 8));
    // The first line is the widest: 50, a tab of 10, 40 and 30. The
    // tab and the forced break are taken on their own.
    let lines = sized(
        "ab cd\tEF gh\nij",
        |ch| ch.is_ascii_uppercase(),
        (0.0, 0.0),
        test_span(10.0),
    );
    assert_eq!(lines.shaped.runs.len(), 3);
    assert_eq!(widths(&lines), ((40.0, 130.0), 2, 14));
    // And the second, which starts in the middle of a run.
    let lines = sized(
        "ab\ncd EF GH ij",
        |ch| ch.is_ascii_uppercase(),
        (0.0, 0.0),
        test_span(10.0),
    );
    assert_eq!(widths(&lines), ((40.0, 150.0), 1, 14));
    // With an indent, which the first line starts at.
    let (mut at_once, mut each) = (0, 0);
    let indented = words.content_widths_by(25.0, true, &mut at_once);
    assert_eq!(indented, words.content_widths_by(25.0, false, &mut each));
    assert_eq!(indented, (65.0, 165.0));
}

/// What two ways of adding up a line's advances may differ in, and
/// nothing else.
#[cfg(debug_assertions)]
#[test]
fn lines_about_the_same_differ_only_in_what_advances_come_to() {
    let tabbed = SpanStyle {
        tab_stops: Some(TabStops {
            interval: 40.0,
            min_advance: 0.0,
        }),
        ..test_span(10.0)
    };
    let layout = build_ahem_layout(
        "aaa bbb\tccc ddd",
        10.0,
        tabbed,
        LineBreakRule::Normal,
        BaseDirection::Ltr,
        false,
    );
    let line = |room: f32| {
        let args = LineArgs {
            line_x: 0.0,
            line_y: 0.0,
            room: Some(room),
            indent: 0.0,
            floats: None,
        };
        layout.try_line(InlineBreakToken::start(), args).unwrap()
    };
    let next = |value: f32| f32::from_bits(value.to_bits().wrapping_add(1));
    let whole = line(125.0);
    assert!(whole.is_about(&line(125.0)));
    assert_eq!(whole.tab_overrides.len(), 1);
    // The last bits of what its advances come to.
    let mut other = line(125.0);
    other.content_advance = next(other.content_advance);
    other.committed.metrics.advance = next(other.committed.metrics.advance);
    other.committed.metrics.inline_max_coord = next(other.committed.metrics.inline_max_coord);
    other.tab_overrides[0].1 = next(other.tab_overrides[0].1);
    assert!(whole != other);
    assert!(whole.is_about(&other) && other.is_about(&whole));
    // More than those isn't about the same.
    let changed = |change: &dyn Fn(&mut TrialLine)| {
        let mut other = line(125.0);
        change(&mut other);
        whole.is_about(&other) || other.is_about(&whole)
    };
    assert!(changed(&|_| {}));
    assert!(!changed(&|line| line.content_advance += 0.02));
    assert!(!changed(&|line| line.tab_overrides[0].1 += 0.02));
    assert!(!changed(&|line| line.tab_overrides.clear()));
    assert!(!changed(&|line| line.committed.metrics.advance += 0.02));
    assert!(!changed(&|line| line.committed.metrics.baseline += 0.02));
    assert!(!changed(&|line| line.committed.metrics.line_height += 0.02));
    assert!(!changed(
        &|line| line.committed.metrics.inline_max_coord += 0.02
    ));
    assert!(!changed(
        &|line| line.committed.metrics.block_max_coord += 0.02
    ));
    assert!(!changed(&|line| line.height += 0.02));
    assert!(!changed(&|line| line.line_y_end += 0.02));
    assert!(!changed(&|line| line.remaining_room += 0.02));
    assert!(!changed(&|line| line.end_token.item_index += 1));
    assert!(!changed(&|line| line.committed.text_range.end += 1));
    assert!(!changed(
        &|line| line.committed.break_reason = BreakReason::Explicit
    ));
    assert!(!changed(&|line| {
        line.committed.slices.pop();
    }));
    // Nor is a line that ends elsewhere.
    assert!(!whole.is_about(&line(75.0)));
}

fn test_span(font_size: f32) -> SpanStyle {
    SpanStyle {
        parent: 0,
        font_size,
        line_height: LineHeightSpec::Normal,
        vertical_align: VerticalAlign::Baseline,
        wrap: true,
        break_spaces: false,
        overflow_wrap: OverflowWrap::Normal,
        tab_stops: None,
        soft_hyphens: SoftHyphens::Break,
        brush: 0,
    }
}

fn build_ahem_layout(
    text: &str,
    font_size: f32,
    span_style: SpanStyle,
    line_break: LineBreakRule,
    base_direction: BaseDirection,
    line_after_final_break: bool,
) -> InlineLayout {
    let mut fonts = FontContext::new_test_fonts();
    let ahem = fonts.resolve_families_direct(&[FontFamily::named("Ahem")]);
    let mut shaper = ShapeContext::new();
    let shape_style = ShapeStyle::new(&ahem, font_size);
    let shaped = shaper.shape(
        &mut fonts,
        &ShapeInput::single(
            text,
            &shape_style,
            AnalysisOptions {
                base_direction,
                line_break,
                word_boundaries: false,
            },
        ),
    );
    let items = text_items(&shaped, &TextStyles::default());
    let metrics = ahem_metrics(&mut fonts, &ahem, span_style.font_size);
    InlineLayout::new(
        &mut fonts,
        text.to_owned(),
        shaped,
        vec![span_style],
        vec![metrics],
        items,
        line_after_final_break,
    )
}

fn break_all(layout: &mut InlineLayout, room: Option<f32>, indent: f32, align: TextAlign) {
    layout.begin_breaking();
    let mut token = InlineBreakToken::start();
    let mut line_y = 0.0_f64;
    while let Some(trial) = layout.try_line(
        token,
        LineArgs {
            line_x: 0.0,
            line_y,
            room,
            indent,
            floats: None,
        },
    ) {
        token = trial.end_token;
        line_y = trial.line_y_end;
        layout.commit_line(trial);
    }
    layout.finish_breaking(room.is_none(), align);
}

#[test]
fn tab_advance_snaps_to_stops_and_enforces_min_advance() {
    // Non-positive interval returns letter_spacing directly.
    let zero = TabStops {
        interval: 0.0,
        min_advance: 5.0,
    };
    assert_eq!(tab_advance(zero, 3.0, 12.0), 3.0);

    let stops = TabStops {
        interval: 40.0,
        min_advance: 10.0,
    };
    // At x = 0: full interval (40).
    assert!((tab_advance(stops, 0.0, 0.0) - 40.0).abs() < 1e-3);
    // At x = 15: 25px to next stop (>= 10px min_advance).
    assert!((tab_advance(stops, 0.0, 15.0) - 25.0).abs() < 1e-3);
    // At x = 35: only 5px to 40 (< 10px min_advance) -> jumps to 80 (45px).
    assert!((tab_advance(stops, 0.0, 35.0) - 45.0).abs() < 1e-3);
}

#[test]
fn box_metrics_and_vertical_align_shifts_match_formulas() {
    let font = ScaledMetrics {
        ascent: 16.0,
        descent: 4.0,
        leading: 2.0,
        x_height: Some(10.0),
        ..ScaledMetrics::default()
    };
    assert_eq!(LineHeightSpec::Normal.resolve(&font), 22.0);
    assert_eq!(LineHeightSpec::Absolute(25.0).resolve(&font), 25.0);

    // Odd leading (5px): floor(2.5) = 2 above, 3 below.
    let bm = BoxMetrics::from_font(&font, 25.0);
    assert_eq!((bm.over, bm.under), (18.0, 7.0));

    let parent = StyleMetrics {
        ascent: 16.0,
        descent: 4.0,
        x_height: 10.0,
        over: 18.0,
        under: 7.0,
        font_size: 20.0,
        ..StyleMetrics::default()
    };
    assert_eq!(
        shift_from_parent(VerticalAlign::Baseline, 8.0, 2.0, &parent),
        0.0
    );
    assert!((shift_from_parent(VerticalAlign::Sub, 8.0, 2.0, &parent) + 4.0).abs() < 1e-3);
    assert!((shift_from_parent(VerticalAlign::Super, 8.0, 2.0, &parent) - 20.0 / 3.0).abs() < 1e-3);
    assert_eq!(
        shift_from_parent(VerticalAlign::TextTop, 8.0, 2.0, &parent),
        8.0
    );
    assert_eq!(
        shift_from_parent(VerticalAlign::TextBottom, 8.0, 2.0, &parent),
        -2.0
    );
    assert_eq!(
        shift_from_parent(VerticalAlign::Middle, 8.0, 2.0, &parent),
        2.0
    );
    assert_eq!(
        shift_from_parent(VerticalAlign::Length(7.5), 8.0, 2.0, &parent),
        7.5
    );
}

#[test]
fn inline_break_token_rewinds_purely_without_mutating_layout() {
    // Ahem 10px: "hello" (50) + " " (10) + "world" (50) + " " (10) + "foo" (30).
    let mut layout = build_ahem_layout(
        "hello world foo",
        10.0,
        test_span(10.0),
        LineBreakRule::Normal,
        BaseDirection::Ltr,
        false,
    );
    let start = InlineBreakToken::start();

    // Trial 1 at narrow width 60px breaks after "hello ".
    let narrow = layout
        .try_line(
            start,
            LineArgs {
                line_x: 0.0,
                line_y: 0.0,
                room: Some(60.0),
                indent: 0.0,
                floats: None,
            },
        )
        .expect("first line");
    assert_eq!(narrow.committed.text_range, 0..6);
    assert_eq!(narrow.committed.break_reason, BreakReason::Regular);
    assert!((narrow.content_advance - 50.0).abs() < 1e-3);

    // Rewind to the exact same Copy token and retry at wider room 120px:
    // fits "hello world " (content 110px, trailing space hangs).
    let wide = layout
        .try_line(
            start,
            LineArgs {
                line_x: 0.0,
                line_y: 0.0,
                room: Some(120.0),
                indent: 0.0,
                floats: None,
            },
        )
        .expect("retried line");
    assert_eq!(wide.committed.text_range, 0..12);
    assert!((wide.content_advance - 110.0).abs() < 1e-3);

    layout.begin_breaking();
    let next = wide.end_token;
    layout.commit_line(wide);
    let second = layout
        .try_line(
            next,
            LineArgs {
                line_x: 0.0,
                line_y: 10.0,
                room: Some(120.0),
                indent: 0.0,
                floats: None,
            },
        )
        .expect("second line");
    assert_eq!(second.committed.text_range, 12..15);
    assert_eq!(second.committed.break_reason, BreakReason::None);
    let end = second.end_token;
    layout.commit_line(second);
    assert!(
        layout
            .try_line(
                end,
                LineArgs {
                    line_x: 0.0,
                    line_y: 20.0,
                    room: Some(120.0),
                    indent: 0.0,
                    floats: None,
                },
            )
            .is_none()
    );
    layout.finish_breaking(false, TextAlign::Start);
    assert_eq!(layout.line_count(), 2);
    assert!((layout.width() - 110.0).abs() < 1e-3);
    assert!((layout.height() - 20.0).abs() < 1e-3);
}

#[test]
fn open_and_close_tags_glue_edges_to_adjacent_words() {
    let mut fonts = FontContext::new_test_fonts();
    let ahem = fonts.resolve_families_direct(&[FontFamily::named("Ahem")]);
    let mut shaper = ShapeContext::new();
    // "aa bb" -> break opportunity before "bb".
    // Use two styles with a tiny letter-spacing difference so run 0 = "aa "
    // (30px) and run 1 = "bb" (20px) are separate items with OpenTag/CloseTag
    // around run 1.
    let text = "aa bb";
    let shaped = {
        let s0 = ShapeStyle::new(&ahem, 10.0);
        let s1 = ShapeStyle {
            letter_spacing: 0.0001,
            ..ShapeStyle::new(&ahem, 10.0)
        };
        shaper.shape(
            &mut fonts,
            &ShapeInput {
                text,
                styles: &[s0, s1],
                style_ranges: styles_of(&[(0, 0), (3, 1)]).ranges(),
                out_of_flow_boxes: &[],
                scale: 1.0,
                analysis: AnalysisOptions::default(),
                produce_unsafe_to_concat: false,
            },
        )
    };
    assert_eq!(shaped.runs.len(), 2);
    let items = vec![
        text_item(&shaped, 0),
        PreparedItem::OpenTag {
            element: 0,
            left: true,
            tag_index: 0,
            bidi_level: 0,
            width: 15.0,
        },
        text_item(&shaped, 1),
        PreparedItem::CloseTag {
            element: 0,
            left: false,
            tag_index: 1,
            bidi_level: 0,
            width: 15.0,
        },
    ];
    let metrics = ahem_metrics(&mut fonts, &ahem, 10.0);
    let mut layout = InlineLayout::new(
        &mut fonts,
        text.to_owned(),
        shaped,
        vec![test_span(10.0)],
        vec![metrics],
        items,
        false,
    );

    // Min-content width: "aa" (20) vs OpenTag(15) + "bb"(20) + CloseTag(15) = 50.
    let (min_w, max_w) = layout.compute_content_widths(0.0);
    assert!((min_w - 50.0).abs() < 0.05, "min_w={min_w}");
    assert!((max_w - 80.0).abs() < 0.05, "max_w={max_w}");

    // Available width 55px: "aa " (30) + OpenTag (15) = 45 fits, but adding
    // "bb" (20) overflows -> OpenTag MUST move to line 2 with "bb" instead
    // of stranding on line 1!
    break_all(&mut layout, Some(55.0), 0.0, TextAlign::Start);
    assert_eq!(layout.line_count(), 2);
    assert!(
        !layout.lines()[0]
            .items
            .iter()
            .any(|item| matches!(item, LaidOutItem::Edge { .. })),
        "OpenTag must not strand on line 1"
    );
    let line1_edges: Vec<(bool, f32)> = layout.lines()[1]
        .items
        .iter()
        .filter_map(|item| match *item {
            LaidOutItem::Edge { start, x, .. } => Some((start, x)),
            _ => None,
        })
        .collect();
    assert_eq!(line1_edges.len(), 2);
    assert!(line1_edges[0].0 && line1_edges[0].1.abs() < 0.05);
    assert!(!line1_edges[1].0 && (line1_edges[1].1 - 35.0).abs() < 0.05);
}

#[test]
fn soft_hyphen_handles_hyphen_fallback_and_no_break() {
    // "aa bb\u{00AD}cc": Ahem 10px -> "aa " (30), "bb" (20), SHY (0), "cc" (20).
    // With Hyphen(10.0), breaking at SHY takes 30 + 20 + 10 = 60px.
    let mut hyphen_style = test_span(10.0);
    hyphen_style.soft_hyphens = SoftHyphens::Hyphen(10.0);
    let mut layout = build_ahem_layout(
        "aa bb\u{00AD}cc",
        10.0,
        hyphen_style.clone(),
        LineBreakRule::Normal,
        BaseDirection::Ltr,
        false,
    );

    // Room 60px: "aa bb-" fits exactly at SHY!
    break_all(&mut layout, Some(60.0), 0.0, TextAlign::Start);
    assert_eq!(layout.line_count(), 2);
    assert!((layout.lines()[0].metrics.hyphen_advance - 10.0).abs() < 1e-3);
    assert!(layout.lines()[0].soft_hyphen_break.is_some());

    // Room 55px: "aa bb" (50) fits, but "aa bb-" (60) overflows -> must fall
    // back to the earlier space break after "aa "!
    break_all(&mut layout, Some(55.0), 0.0, TextAlign::Start);
    assert_eq!(layout.line_count(), 2);
    assert_eq!(layout.lines()[0].metrics.hyphen_advance, 0.0);
    assert_eq!(layout.lines()[0].text_range, 0..3);

    // Min-content width with Hyphen(10): max("aa"=20, "bb-"=30, "cc"=20) = 30.
    let (min_w, _) = layout.compute_content_widths(0.0);
    assert!((min_w - 30.0).abs() < 1e-3, "min_w={min_w}");

    // With SoftHyphens::NoBreak, "bb\u{00AD}cc" does not break at SHY.
    let mut no_break_style = test_span(10.0);
    no_break_style.soft_hyphens = SoftHyphens::NoBreak;
    let mut no_break = build_ahem_layout(
        "bb\u{00AD}cc",
        10.0,
        no_break_style,
        LineBreakRule::Normal,
        BaseDirection::Ltr,
        false,
    );
    let (nb_min, _) = no_break.compute_content_widths(0.0);
    assert!((nb_min - 40.0).abs() < 1e-3, "nb_min={nb_min}");
    break_all(&mut no_break, Some(25.0), 0.0, TextAlign::Start);
    assert_eq!(no_break.line_count(), 1);

    // `hyphens: none` (SoftHyphens::NoBreak) suppresses the soft-hyphen
    // break opportunity, but an `overflow-wrap: anywhere` span starting
    // immediately after `U+00AD` must still break across it for min-content.
    let mut fonts = FontContext::new_test_fonts();
    let ahem = fonts.resolve_families_direct(&[FontFamily::named("Ahem")]);
    let mut shaper = ShapeContext::new();
    let shape_style = ShapeStyle::new(&ahem, 10.0);
    let text = "b\u{00AD}c";
    let shaped = shaper.shape(
        &mut fonts,
        &ShapeInput::single(text, &shape_style, AnalysisOptions::default()),
    );
    let items = text_items(&shaped, &styles_of(&[(0, 0), (2, 1)]));
    let mut s0 = test_span(10.0);
    s0.soft_hyphens = SoftHyphens::NoBreak;
    let mut s1 = test_span(10.0);
    s1.overflow_wrap = OverflowWrap::Anywhere;
    let metrics = [
        ahem_metrics(&mut fonts, &ahem, s0.font_size),
        ahem_metrics(&mut fonts, &ahem, s1.font_size),
    ];
    let nb_any = InlineLayout::new(
        &mut fonts,
        text.to_owned(),
        shaped,
        vec![s0, s1],
        metrics.to_vec(),
        items,
        false,
    );
    let (nb_any_min, _) = nb_any.compute_content_widths(0.0);
    assert!((nb_any_min - 10.0).abs() < 1e-3, "nb_any_min={nb_any_min}");
}

#[test]
fn hanging_spaces_break_spaces_and_overflow_wrap_widths() {
    // Trailing spaces hang under normal wrap and are excluded from width.
    let mut layout = build_ahem_layout(
        "aa   bb",
        10.0,
        test_span(10.0),
        LineBreakRule::Normal,
        BaseDirection::Ltr,
        false,
    );
    break_all(&mut layout, Some(30.0), 0.0, TextAlign::Start);
    assert_eq!(layout.line_count(), 2);
    assert!((layout.lines()[0].metrics.hanging_advance - 30.0).abs() < 1e-3);
    assert!((layout.width() - 20.0).abs() < 1e-3);

    // Under `break-spaces`, trailing spaces do NOT hang and can wrap.
    let mut bs_style = test_span(10.0);
    bs_style.break_spaces = true;
    let mut bs = build_ahem_layout(
        "aa   bb",
        10.0,
        bs_style,
        LineBreakRule::Normal,
        BaseDirection::Ltr,
        false,
    );
    break_all(&mut bs, Some(30.0), 0.0, TextAlign::Start);
    assert_eq!(bs.lines()[0].metrics.hanging_advance, 0.0);
    assert!(bs.line_count() >= 3);

    // `overflow-wrap: break-word` does NOT shrink min-content width, whereas
    // `overflow-wrap: anywhere` shrinks min-content width to one grapheme.
    let mut bw_style = test_span(10.0);
    bw_style.overflow_wrap = OverflowWrap::BreakWord;
    let bw = build_ahem_layout(
        "abcdef",
        10.0,
        bw_style,
        LineBreakRule::Normal,
        BaseDirection::Ltr,
        false,
    );
    assert!((bw.compute_content_widths(0.0).0 - 60.0).abs() < 1e-3);

    let mut any_style = test_span(10.0);
    any_style.overflow_wrap = OverflowWrap::Anywhere;
    let mut any = build_ahem_layout(
        "abcdef",
        10.0,
        any_style,
        LineBreakRule::Normal,
        BaseDirection::Ltr,
        false,
    );
    assert!((any.compute_content_widths(0.0).0 - 10.0).abs() < 1e-3);
    break_all(&mut any, Some(25.0), 0.0, TextAlign::Start);
    assert_eq!(any.line_count(), 3);

    // `overflow-wrap: break-word` still emergency-breaks overflowing
    // `word-break: keep-all` CJK text.
    let mut keep_bw_style = test_span(10.0);
    keep_bw_style.overflow_wrap = OverflowWrap::BreakWord;
    let mut keep_bw = build_ahem_layout(
        "\u{4E2D}\u{6587}\u{6E2C}\u{8A66}",
        10.0,
        keep_bw_style,
        LineBreakRule::KeepAll,
        BaseDirection::Ltr,
        false,
    );
    break_all(&mut keep_bw, Some(20.0), 0.0, TextAlign::Start);
    assert_eq!(keep_bw.line_count(), 2);
}

#[test]
fn independent_aligned_subtrees_and_text_align_modes() {
    // Root span: over 8, under 2 (height 10).
    // Span 1 (`top`): over 20, under 10 (height 30) -> expands root `under` by 20.
    // Span 2 (`bottom`): over 30, under 10 (height 40) -> expands root `over` by 10.
    let style_metrics = vec![
        StyleMetrics {
            over: 8.0,
            under: 2.0,
            aligned_subtree_root: 0,
            ..StyleMetrics::default()
        },
        StyleMetrics {
            over: 20.0,
            under: 10.0,
            aligned_subtree_root: 1,
            parent: 0,
            vertical_align: VerticalAlign::Top,
            ..StyleMetrics::default()
        },
        StyleMetrics {
            over: 30.0,
            under: 10.0,
            aligned_subtree_root: 2,
            parent: 0,
            vertical_align: VerticalAlign::Bottom,
            ..StyleMetrics::default()
        },
    ];
    let mut lbm = LineBoxMetrics::new(&style_metrics);
    lbm.has_content = true;
    lbm.add_style(1, &style_metrics);
    lbm.add_style(2, &style_metrics);
    let (lh, baseline, top, bottom, offsets) = lbm.finish(0.0, false, &style_metrics);
    assert_eq!((lh, top, bottom), (40.0, 0.0, 40.0));
    // Root started over=8, under=2; top(30) grew under to 22 (total 30);
    // bottom(40) grew over to 18 (total 40) -> baseline = 18.
    assert_eq!(baseline, 18.0);
    // Top subtree offset: extents.over(18) - sub.over(20) = -2 -> baseline = 18 - (-2) = 20.
    // Bottom subtree offset: sub.under(10) - extents.under(22) = -12 -> baseline = 18 - (-12) = 30.
    let top_off = offsets.iter().find(|&&(r, _)| r == 1).unwrap().1;
    let bot_off = offsets.iter().find(|&&(r, _)| r == 2).unwrap().1;
    assert_eq!(top_off, -2.0);
    assert_eq!(bot_off, -12.0);

    // `align_line`: check LTR Start/End/Center and RTL Start + overflow.
    let make_line = |advance: f32, hanging: f32, indent: f32| CommittedLine {
        metrics: LineMetrics {
            inline_min_coord: 0.0,
            inline_max_coord: 100.0,
            advance,
            hanging_advance: hanging,
            indent,
            ..LineMetrics::default()
        },
        break_reason: BreakReason::None,
        text_range: 0..0,
        slices: Vec::new(),
        subtree_offsets: Vec::new(),
        break_run: None,
        soft_hyphen_style: None,
    };

    let mut ltr_center = make_line(40.0, 0.0, 10.0);
    align_line(&mut ltr_center, false, TextAlign::Center);
    // free = 100 - 10 - 40 = 50 -> offset = 10 + 25 = 35.
    assert_eq!(ltr_center.metrics.offset, 35.0);

    let mut rtl_start = make_line(40.0, 10.0, 10.0);
    align_line(&mut rtl_start, true, TextAlign::Start);
    // free = 100 - 10 - 40 + 10 = 60 -> offset = -10 + 60 = 50.
    assert_eq!(rtl_start.metrics.offset, 50.0);

    let mut rtl_overflow = make_line(120.0, 0.0, 0.0);
    align_line(&mut rtl_overflow, true, TextAlign::Start);
    // free = -20 -> RTL overflows to the left: offset = -20.
    assert_eq!(rtl_overflow.metrics.offset, -20.0);
}

#[test]
fn float_trial_tracks_beside_below_and_skipped_floats() {
    let mut fonts = FontContext::new_test_fonts();
    let ahem = fonts.resolve_families_direct(&[FontFamily::named("Ahem")]);
    let mut shaper = ShapeContext::new();
    let shape_style = ShapeStyle::new(&ahem, 10.0);
    let text = "aa bb";
    let shaped = shaper.shape(
        &mut fonts,
        &ShapeInput::single(text, &shape_style, AnalysisOptions::default()),
    );
    // Float 0 (width 40) before text, Float 1 (width 30) after text.
    let items = vec![
        PreparedItem::Float {
            index: 0,
            bidi_level: 0,
        },
        text_item(&shaped, 0),
        PreparedItem::Float {
            index: 1,
            bidi_level: 0,
        },
    ];
    let metrics = ahem_metrics(&mut fonts, &ahem, 10.0);
    let layout = InlineLayout::new(
        &mut fonts,
        text.to_owned(),
        shaped,
        vec![test_span(10.0)],
        vec![metrics],
        items,
        false,
    );

    let placed = [false, false];
    let widths = [40.0, 30.0];
    // Room 80px: Float 0 (40) fits beside (remaining 40), then "aa " (30) + "bb" (20)
    // breaks before "bb", so Float 1 is never reached on line 1.
    let trial = layout
        .try_line(
            InlineBreakToken::start(),
            LineArgs {
                line_x: 0.0,
                line_y: 0.0,
                room: Some(80.0),
                indent: 0.0,
                floats: Some(FloatTrial {
                    places: true,
                    placed: &placed,
                    widths: &widths,
                    skipped: &[],
                }),
            },
        )
        .expect("line 1");
    assert_eq!(trial.beside_floats, vec![(0, true)]);
    assert!(trial.below_floats.is_empty());
    assert!((trial.remaining_room - 40.0).abs() < 1e-3);

    // Skipping Float 0 pushes it into `below_floats`, leaving all 80px for text,
    // and then Float 1 (30) at advance 50 fits beside (50 + 30 <= 80).
    let trial_skip = layout
        .try_line(
            InlineBreakToken::start(),
            LineArgs {
                line_x: 0.0,
                line_y: 0.0,
                room: Some(80.0),
                indent: 0.0,
                floats: Some(FloatTrial {
                    places: true,
                    placed: &placed,
                    widths: &widths,
                    skipped: &[0],
                }),
            },
        )
        .expect("line 1 with skipped float 0");
    assert!(trial_skip.beside_floats.is_empty());
    // Because Float 0 went below, Float 1 also goes below (CSS 2 §9.5.1 rule 5).
    assert_eq!(trial_skip.below_floats, vec![(0, true), (1, true)]);
    assert!((trial_skip.remaining_room - 80.0).abs() < 1e-3);
}

#[test]
fn trailing_empty_line_emits_only_when_enabled() {
    let mut disabled = build_ahem_layout(
        "a\n",
        10.0,
        test_span(10.0),
        LineBreakRule::Normal,
        BaseDirection::Ltr,
        false,
    );
    break_all(&mut disabled, Some(100.0), 0.0, TextAlign::Start);
    assert_eq!(disabled.line_count(), 1);

    let mut enabled = build_ahem_layout(
        "a\n",
        10.0,
        test_span(10.0),
        LineBreakRule::Normal,
        BaseDirection::Ltr,
        true,
    );
    break_all(&mut enabled, Some(100.0), 0.0, TextAlign::Start);
    assert_eq!(enabled.line_count(), 2);
    assert_eq!(enabled.lines()[0].break_reason, BreakReason::Explicit);
    assert_eq!(enabled.lines()[1].break_reason, BreakReason::None);
    assert!((enabled.lines()[1].metrics.line_height - 10.0).abs() < 1e-3);
}

#[test]
fn break_all_never_splits_inside_a_grapheme_cluster() {
    // Devanagari conjunct "न्दी" (न + ् + द + ी): ICU BreakAll allows line
    // breaks between code points, but grapheme boundaries keep the conjunct
    // intact (CSS Text 3 §5.1). In Ahem, each code point shapes to its own
    // 10px `.notdef` cluster, so splitting inside the grapheme would wrap
    // into multiple lines at room = 15px.
    let mut layout = build_ahem_layout(
        "\u{0928}\u{094D}\u{0926}\u{0940}",
        10.0,
        test_span(10.0),
        LineBreakRule::BreakAll,
        BaseDirection::Ltr,
        false,
    );
    break_all(&mut layout, Some(15.0), 0.0, TextAlign::Start);
    assert_eq!(
        layout.line_count(),
        1,
        "BreakAll must not split inside a single grapheme cluster"
    );
}
