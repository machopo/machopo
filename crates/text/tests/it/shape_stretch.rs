//! Clusters read as one: the piece of a line a run of them makes
//! ([`ShapedText::stretch`]), and the stretch of plain ones a line being
//! broken takes ([`Clusters::plain_stretch`]). Read off the glyphs kept, or
//! off where they end, each is what going over each cluster comes to.

use std::sync::Arc;

use text::{
    AnalysisOptions, Cluster, ClusterPosition, Clusters, FontContext, FontFamily, LineRoom,
    PlainEnd, PlainStretch, PlainWord, RunSpacing, ShapeContext, ShapeInput, ShapeStyle,
    ShapedText, Stretch, StretchPlace, WordRules,
};

use crate::shape_read::plain_from;
use crate::shape_words::{WordContexts, shaped_as_whole};
use write_fonts::tables::layout::LookupFlag;

use crate::shape_words_space::{Rules, extra, font, g, ligature, multiple};

/// `text` in Ahem, a glyph of one em for each character: the characters
/// `big` says at 20px, the others at 10px. A run ends where the size
/// changes, and every advance and sum of them is exact.
fn ahem(text: &str, big: impl Fn(char) -> bool) -> Arc<ShapedText> {
    let mut fonts = FontContext::new_test_fonts();
    let families = fonts.resolve_families_direct(&[FontFamily::named("Ahem")]);
    let styles = [
        ShapeStyle::new(&families, 10.0),
        ShapeStyle::new(&families, 20.0),
    ];
    let sizes: Vec<u32> = text.chars().map(|ch| u32::from(big(ch))).collect();
    ShapeContext::new().shape(
        &mut fonts,
        &ShapeInput {
            text,
            styles: &styles,
            char_style_indices: &sizes,
            out_of_flow_boxes: &[],
            scale: 1.0,
            analysis: AnalysisOptions::default(),
            produce_unsafe_to_concat: false,
        },
    )
}

fn room(advance: f32, max_advance: f32) -> LineRoom {
    LineRoom {
        advance,
        max_advance,
        after_space: false,
        break_spaces: false,
        breaks_words: false,
    }
}

/// A place by its byte, run and the line's advance there.
type Place = Option<(usize, usize, f32)>;

/// What a line takes of a text: why it went no further, the byte of the
/// first cluster left and its run, what the line comes to, whether it ends
/// with a space `break-spaces` keeps, and the two places it may end at.
#[derive(Debug, Clone, PartialEq)]
struct Taken {
    end: PlainEnd,
    stop: Option<(usize, usize)>,
    advance: f32,
    after_space: bool,
    last_break: Place,
    last_in_word: Place,
}

fn place(of: Option<StretchPlace>) -> Place {
    of.map(|place| (place.at.byte(), place.run, place.advance))
}

/// One stretch from cluster `from` of `shaped`.
fn stretch_from(
    shaped: &ShapedText,
    text: &str,
    from: usize,
    byte_end: usize,
    room: LineRoom,
) -> PlainStretch {
    let range = shaped.position_for_testing(from)..shaped.all_clusters().end;
    shaped.clusters(range).plain_stretch(text, byte_end, room)
}

fn taken_of(stretch: PlainStretch) -> Taken {
    Taken {
        end: stretch.end,
        stop: stretch.stop.map(|(at, run)| (at.byte(), run)),
        advance: stretch.advance,
        after_space: stretch.after_space,
        last_break: place(stretch.last_break),
        last_in_word: place(stretch.last_in_word),
    }
}

/// Stretch after stretch from cluster `from`, as a line takes them: until
/// one stops, or none is left before `byte_end`.
fn line_of(shaped: &ShapedText, text: &str, from: usize, byte_end: usize, room: LineRoom) -> Taken {
    let range = shaped.position_for_testing(from)..shaped.all_clusters().end;
    let mut clusters = shaped.clusters(range);
    let mut room = room;
    let (mut last_break, mut last_in_word) = (None, None);
    loop {
        let before = clusters.position();
        let stretch = clusters.plain_stretch(text, byte_end, room);
        if stretch.last_break.is_some() {
            (last_break, last_in_word) = (place(stretch.last_break), None);
        }
        if stretch.last_in_word.is_some() {
            last_in_word = place(stretch.last_in_word);
        }
        room.advance = stretch.advance;
        room.after_space = stretch.after_space;
        let left = stretch.stop.filter(|(at, _)| at.byte() < byte_end);
        if stretch.end != PlainEnd::End || left.is_none() || clusters.position() == before {
            return Taken {
                last_break,
                last_in_word,
                ..taken_of(stretch)
            };
        }
    }
}

/// The same, going over each cluster.
fn walked(shaped: &ShapedText, text: &str, from: usize, byte_end: usize, room: LineRoom) -> Taken {
    let run_of = |byte: usize| {
        shaped
            .runs
            .iter()
            .position(|run| run.text_range.contains(&byte))
            .unwrap()
    };
    let range = shaped.position_for_testing(from)..shaped.all_clusters().end;
    let mut advance = room.advance;
    let mut after_space = room.after_space;
    let (mut last_break, mut last_in_word) = (None, None);
    let (stop, end) = plain_from(shaped, text, range.clone(), byte_end, |cluster| {
        let here = Some((cluster.byte(), run_of(cluster.byte()), advance));
        if cluster.breaks_before || (cluster.is_grapheme_start && after_space) {
            if advance != 0.0 {
                (last_break, last_in_word) = (here, None);
            }
        } else if room.breaks_words && advance != 0.0 && cluster.is_grapheme_start {
            last_in_word = here;
        }
        let next = advance + cluster.advance;
        if next > room.max_advance && (!cluster.is_space || room.break_spaces) {
            return false;
        }
        after_space = cluster.is_space && room.break_spaces;
        advance = next;
        true
    });
    Taken {
        end,
        stop: (stop < range.end).then(|| (stop.byte(), run_of(stop.byte()))),
        advance,
        after_space,
        last_break,
        last_in_word,
    }
}

#[test]
fn a_stretch_goes_as_far_as_the_line_has_room() {
    // A cluster a byte, 10px each.
    let text = "ab cd ef";
    let shaped = ahem(text, |_| false);
    assert_eq!(shaped.runs.len(), 1);
    let at = |from, room| taken_of(stretch_from(&shaped, text, from, usize::MAX, room));
    let stopped = |stop, advance, last_break: Place| Taken {
        end: PlainEnd::Stopped,
        stop: Some((stop, 0)),
        advance,
        after_space: false,
        last_break,
        last_in_word: None,
    };

    // `d` ends past 45: the line may end before `c`, where it is at 30.
    assert_eq!(at(0, room(0.0, 45.0)), stopped(4, 40.0, Some((3, 0, 30.0))));
    // A cluster that ends where the room does fits; the space after it
    // hangs past it, and the cluster it stops at is one the line may end
    // before.
    assert_eq!(at(0, room(0.0, 50.0)), stopped(6, 60.0, Some((6, 0, 60.0))));
    assert_eq!(at(0, room(0.0, 59.0)), stopped(6, 60.0, Some((6, 0, 60.0))));
    // The room is what the line may come to, not what the stretch may.
    assert_eq!(
        at(0, room(15.0, 60.0)),
        stopped(4, 55.0, Some((3, 0, 45.0)))
    );
    // Nothing fits: nothing is taken, and the line stays as it was.
    assert_eq!(at(0, room(0.0, 5.0)), stopped(0, 0.0, None));
    assert_eq!(at(1, room(7.0, 12.0)), stopped(1, 7.0, None));
    // All of it does: none is left.
    assert_eq!(
        at(0, room(0.0, 80.0)),
        Taken {
            end: PlainEnd::End,
            stop: None,
            advance: 80.0,
            after_space: false,
            last_break: Some((6, 0, 60.0)),
            last_in_word: None,
        }
    );
    assert_eq!(at(0, room(0.0, f32::MAX)), at(0, room(0.0, 80.0)));
    assert_eq!(at(0, room(0.0, 79.0)).end, PlainEnd::Stopped);

    // A line with nothing on it doesn't end: the first cluster is no place
    // to, until the line has something before it.
    assert_eq!(at(3, room(0.0, 12.0)), stopped(4, 10.0, None));
    assert_eq!(at(3, room(5.0, 12.0)), stopped(3, 5.0, Some((3, 0, 5.0))));
    assert_eq!(at(3, room(5.0, 16.0)), stopped(4, 15.0, Some((3, 0, 5.0))));
    assert_eq!(at(3, room(0.0, f32::MAX)).last_break, Some((6, 0, 30.0)));

    // Up to a byte of the text: a cluster that starts at it isn't taken,
    // and is the first left.
    let until = |from, byte_end, room| taken_of(stretch_from(&shaped, text, from, byte_end, room));
    let ended = |stop, advance, last_break| Taken {
        end: PlainEnd::End,
        ..stopped(stop, advance, last_break)
    };
    assert_eq!(until(0, 2, room(0.0, f32::MAX)), ended(2, 20.0, None));
    assert_eq!(
        until(0, 4, room(0.0, f32::MAX)),
        ended(4, 40.0, Some((3, 0, 30.0)))
    );
    assert_eq!(until(1, 2, room(4.0, f32::MAX)), ended(2, 14.0, None));
    // It stops for the room before that.
    assert_eq!(
        until(0, 7, room(0.0, 45.0)),
        stopped(4, 40.0, Some((3, 0, 30.0)))
    );
    // And a cluster past it isn't one the line may end before.
    assert_eq!(
        until(0, 6, room(0.0, 59.0)),
        ended(6, 60.0, Some((3, 0, 30.0)))
    );
}

#[test]
fn spaces_hang_or_take_room() {
    let text = "ab  cd\u{3000}ef";
    let shaped = ahem(text, |_| false);
    let at = |from, room| taken_of(stretch_from(&shaped, text, from, usize::MAX, room));
    let kept = |advance, max_advance, after_space| LineRoom {
        after_space,
        break_spaces: true,
        ..room(advance, max_advance)
    };

    // Both spaces hang past the room, and so does an ideographic one.
    let taken = at(0, room(0.0, 20.0));
    assert_eq!((taken.stop, taken.advance), (Some((4, 0)), 40.0));
    assert_eq!(taken.last_break, Some((4, 0, 40.0)));
    let taken = at(4, room(0.0, 20.0));
    assert_eq!((taken.stop, taken.advance), (Some((9, 0)), 30.0));
    assert!(!taken.after_space);

    // `break-spaces` keeps them: the first doesn't fit, and a line may
    // end after each, before the second too.
    let taken = at(0, kept(0.0, 20.0, false));
    assert_eq!((taken.end, taken.stop), (PlainEnd::Stopped, Some((2, 0))));
    assert_eq!((taken.advance, taken.last_break), (20.0, None));
    assert!(!taken.after_space);
    let taken = at(0, kept(0.0, 30.0, false));
    assert_eq!((taken.stop, taken.advance), (Some((3, 0)), 30.0));
    assert_eq!(taken.last_break, Some((3, 0, 30.0)));
    assert!(taken.after_space);
    let taken = at(0, kept(0.0, 45.0, false));
    assert_eq!((taken.stop, taken.advance), (Some((4, 0)), 40.0));
    assert_eq!(taken.last_break, Some((4, 0, 40.0)));
    assert!(taken.after_space);
    let taken = at(0, kept(0.0, 55.0, false));
    assert_eq!((taken.stop, taken.advance), (Some((5, 0)), 50.0));
    assert_eq!(taken.last_break, Some((4, 0, 40.0)));
    assert!(!taken.after_space);
    // After the ideographic space, which is three bytes.
    let taken = at(4, kept(0.0, 35.0, false));
    assert_eq!((taken.stop, taken.advance), (Some((9, 0)), 30.0));
    assert_eq!(taken.last_break, Some((9, 0, 30.0)));
    assert!(taken.after_space);
    let taken = at(4, kept(0.0, 25.0, false));
    assert_eq!((taken.stop, taken.advance), (Some((6, 0)), 20.0));
    assert_eq!(taken.last_break, None);
    // All of it: it ends with a letter.
    assert!(!at(0, kept(0.0, f32::MAX, false)).after_space);

    // A space before the stretch: the line may end before its first
    // cluster, whatever that is, with or without `break-spaces` now.
    for break_spaces in [false, true] {
        let after = LineRoom {
            after_space: true,
            break_spaces,
            ..room(8.0, 15.0)
        };
        let taken = at(1, after);
        assert_eq!((taken.stop, taken.advance), (Some((1, 0)), 8.0));
        assert_eq!(taken.last_break, Some((1, 0, 8.0)));
        // Nothing was taken: it is still after that space.
        assert!(taken.after_space);
        let none = LineRoom {
            after_space: false,
            ..after
        };
        assert_eq!(at(1, none).last_break, None);
        assert!(!at(1, none).after_space);
    }
    // Only the first cluster is after it.
    let after = LineRoom {
        after_space: true,
        ..room(8.0, 25.0)
    };
    assert_eq!(at(0, after).last_break, Some((0, 0, 8.0)));
    assert_eq!(at(0, after).stop, Some((1, 0)));
}

#[test]
fn a_line_that_breaks_words_may_end_inside_one() {
    let text = "abc def";
    let shaped = ahem(text, |_| false);
    let at = |from, advance, max_advance| {
        taken_of(stretch_from(
            &shaped,
            text,
            from,
            usize::MAX,
            LineRoom {
                breaks_words: true,
                ..room(advance, max_advance)
            },
        ))
    };
    // Before the cluster it stops at, when the line has something on it.
    let taken = at(0, 0.0, 15.0);
    assert_eq!((taken.stop, taken.advance), (Some((1, 0)), 10.0));
    assert_eq!(
        (taken.last_break, taken.last_in_word),
        (None, Some((1, 0, 10.0)))
    );
    let taken = at(0, 0.0, 5.0);
    assert_eq!((taken.last_break, taken.last_in_word), (None, None));
    let taken = at(0, 2.0, 5.0);
    assert_eq!(
        (taken.last_break, taken.last_in_word),
        (None, Some((0, 0, 2.0)))
    );
    // After the last place it may break at, not before it.
    let taken = at(0, 0.0, 55.0);
    assert_eq!(taken.stop, Some((5, 0)));
    assert_eq!(taken.last_break, Some((4, 0, 40.0)));
    assert_eq!(taken.last_in_word, Some((5, 0, 50.0)));
    let taken = at(0, 0.0, 45.0);
    assert_eq!(taken.stop, Some((4, 0)));
    assert_eq!(
        (taken.last_break, taken.last_in_word),
        (Some((4, 0, 40.0)), None)
    );
    // All of it fits: the last cluster is the last place.
    let taken = at(0, 0.0, f32::MAX);
    assert_eq!(taken.last_break, Some((4, 0, 40.0)));
    assert_eq!(taken.last_in_word, Some((6, 0, 60.0)));
    // A line that doesn't break words has none.
    let taken = taken_of(stretch_from(&shaped, text, 0, usize::MAX, room(0.0, 15.0)));
    assert_eq!((taken.last_break, taken.last_in_word), (None, None));

    // Inside a grapheme cluster no line ends. A Devanagari conjunct, which
    // Ahem has no glyphs for, is three clusters of its four characters and
    // one grapheme cluster: only its first is a place.
    let conjunct = "\u{0928}\u{094D}\u{0926}\u{0940}";
    let text = format!("a{conjunct}x");
    let shaped = ahem(&text, |_| false);
    let starts: Vec<usize> = shaped
        .clusters(shaped.all_clusters())
        .map(|cluster| cluster.byte_range().start)
        .collect();
    assert_eq!(starts.len(), 5);
    let (first, after) = (starts[1], starts[4]);
    let mut stopped_inside = 0;
    for step in 0..=80 {
        let room = LineRoom {
            breaks_words: true,
            ..room(0.0, step as f32)
        };
        let read = line_of(&shaped, &text, 0, usize::MAX, room);
        assert_eq!(read, walked(&shaped, &text, 0, usize::MAX, room));
        if let Some((byte, ..)) = read.last_in_word {
            assert!(byte == first || byte == after, "byte {byte} in {room:?}");
        }
        if read
            .stop
            .is_some_and(|(byte, _)| byte > first && byte < after)
        {
            assert_eq!(read.last_in_word.map(|(byte, ..)| byte), Some(first));
            stopped_inside += 1;
        }
    }
    assert!(stopped_inside > 0);
}

#[test]
fn a_stretch_goes_on_through_the_runs_that_follow() {
    // The words at 20px and the spaces at 10px: five runs.
    let text = "ab cd ef";
    let shaped = ahem(text, |ch| ch != ' ');
    let runs: Vec<_> = shaped
        .runs
        .iter()
        .map(|run| run.text_range.clone())
        .collect();
    assert_eq!(runs, [0..2, 2..3, 3..5, 5..6, 6..8]);
    let at = |from, room| taken_of(stretch_from(&shaped, text, from, usize::MAX, room));
    let stopped = |stop, advance, last_break: Place| Taken {
        end: PlainEnd::Stopped,
        stop: Some(stop),
        advance,
        after_space: false,
        last_break,
        last_in_word: None,
    };

    // All of them, as one.
    assert_eq!(
        at(0, room(0.0, f32::MAX)),
        Taken {
            end: PlainEnd::End,
            stop: None,
            advance: 140.0,
            after_space: false,
            last_break: Some((6, 4, 100.0)),
            last_in_word: None,
        }
    );
    assert_eq!(at(0, room(0.0, 140.0)).end, PlainEnd::End);
    // It stops in whichever run the room ends in: at a run's first
    // cluster, inside one, and past a space that is a run of its own.
    assert_eq!(
        at(0, room(0.0, 139.0)),
        stopped((7, 4), 120.0, Some((6, 4, 100.0)))
    );
    assert_eq!(
        at(0, room(0.0, 60.0)),
        stopped((3, 2), 50.0, Some((3, 2, 50.0)))
    );
    assert_eq!(
        at(0, room(0.0, 75.0)),
        stopped((4, 2), 70.0, Some((3, 2, 50.0)))
    );
    assert_eq!(
        at(0, room(0.0, 95.0)),
        stopped((6, 4), 100.0, Some((6, 4, 100.0)))
    );
    assert_eq!(
        at(0, room(0.0, 45.0)),
        stopped((3, 2), 50.0, Some((3, 2, 50.0)))
    );
    assert_eq!(at(0, room(0.0, 30.0)), stopped((1, 0), 20.0, None));
    // From inside a run, and from a later one.
    assert_eq!(
        at(1, room(1.0, 60.0)),
        stopped((4, 2), 51.0, Some((3, 2, 31.0)))
    );
    assert_eq!(
        at(4, room(0.0, 45.0)),
        stopped((6, 4), 30.0, Some((6, 4, 30.0)))
    );
    assert_eq!(
        at(4, room(0.0, 55.0)),
        stopped((7, 4), 50.0, Some((6, 4, 30.0)))
    );
    assert_eq!(
        at(5, room(3.0, 20.0)),
        stopped((6, 4), 13.0, Some((6, 4, 13.0)))
    );

    // `break-spaces`: the space that is the run before is looked at.
    let kept = |max_advance| LineRoom {
        break_spaces: true,
        ..room(0.0, max_advance)
    };
    let taken = at(0, kept(45.0));
    assert_eq!((taken.stop, taken.advance), (Some((2, 1)), 40.0));
    let taken = at(0, kept(55.0));
    assert_eq!((taken.stop, taken.advance), (Some((3, 2)), 50.0));
    assert!(taken.after_space);
    assert_eq!(taken.last_break, Some((3, 2, 50.0)));

    // Up to a byte: at the end of a run, the next run's first cluster is
    // the first left.
    let until = |byte_end| {
        taken_of(stretch_from(
            &shaped,
            text,
            0,
            byte_end,
            room(0.0, f32::MAX),
        ))
    };
    let taken = until(3);
    assert_eq!(
        (taken.end, taken.stop, taken.advance),
        (PlainEnd::End, Some((3, 2)), 50.0)
    );
    assert_eq!(taken.last_break, None);
    let taken = until(4);
    assert_eq!((taken.stop, taken.advance), (Some((4, 2)), 70.0));
    assert_eq!(taken.last_break, Some((3, 2, 50.0)));
    let taken = until(2);
    assert_eq!((taken.stop, taken.advance), (Some((2, 1)), 40.0));

    // No further than the clusters asked for, which end inside a run and
    // at a run's end here: none is left then.
    let between = |from: usize, to: usize| {
        shaped.clusters(shaped.position_for_testing(from)..shaped.position_for_testing(to))
    };
    for (from, to, advance) in [(0, 4, 70.0), (0, 3, 50.0), (1, 2, 20.0), (4, 7, 50.0)] {
        let mut clusters = between(from, to);
        let end = shaped.position_for_testing(to).byte();
        assert_eq!(
            clusters.plain_advance(text, usize::MAX, 0.0),
            Some((end, advance))
        );
        let taken = clusters.plain_stretch(text, usize::MAX, room(0.0, f32::MAX));
        assert_eq!((taken.end, taken.stop), (PlainEnd::End, None));
        assert_eq!(taken.advance, advance);
        assert_eq!(clusters.position(), None);
        // Stopped by the room, the cluster it stops at is the first left.
        let mut clusters = between(from, to);
        let taken = clusters.plain_stretch(text, usize::MAX, room(0.0, 15.0));
        assert_eq!(taken.end, PlainEnd::Stopped);
        assert_eq!(clusters.position(), taken.stop.map(|(at, _)| at));
    }

    // The places it gives say where their clusters are kept.
    let taken = stretch_from(&shaped, text, 0, usize::MAX, room(0.0, 125.0));
    let (stop, last_break) = (taken.stop.unwrap().0, taken.last_break.unwrap().at);
    assert_eq!(shaped.index_and_searched_for_testing(stop), (7, None));
    assert_eq!(shaped.index_and_searched_for_testing(last_break), (6, None));
    let taken = stretch_from(
        &shaped,
        text,
        1,
        usize::MAX,
        LineRoom {
            breaks_words: true,
            ..room(5.0, 60.0)
        },
    );
    let in_word = taken.last_in_word.unwrap().at;
    assert_eq!(shaped.index_and_searched_for_testing(in_word), (4, None));

    // What measures the text reads the same stretch.
    let clusters =
        |from: usize| shaped.clusters(shaped.position_for_testing(from)..shaped.all_clusters().end);
    assert_eq!(
        clusters(0).plain_advance(text, usize::MAX, 0.0),
        Some((8, 140.0))
    );
    assert_eq!(
        clusters(0).plain_advance(text, usize::MAX, 7.5),
        Some((8, 147.5))
    );
    assert_eq!(clusters(1).plain_advance(text, 4, 1.0), Some((4, 51.0)));
    assert_eq!(clusters(4).plain_advance(text, 6, 0.0), Some((6, 30.0)));
    assert_eq!(clusters(4).plain_advance(text, 4, 0.0), None);
    assert_eq!(clusters(8).plain_advance(text, usize::MAX, 0.0), None);
}

#[test]
fn clusters_a_line_takes_on_their_own_are_gone_over() {
    // The first run has a tab, the second a soft hyphen; the third is
    // simple, and the fourth has a forced break.
    let text = "ab\tcd EF\u{AD}GH ij kl MN\nOP";
    let shaped = ahem(text, |ch| {
        ch.is_ascii_uppercase() || ch == '\u{AD}' || ch == '\n'
    });
    let runs: Vec<_> = shaped
        .runs
        .iter()
        .map(|run| run.text_range.clone())
        .collect();
    assert_eq!(runs, [0..6, 6..12, 12..19, 19..24]);
    let cluster_at = |byte: usize| {
        Iterator::position(&mut shaped.clusters(shaped.all_clusters()), |cluster| {
            cluster.byte_range().start == byte
        })
        .unwrap()
    };
    let at = |byte, room| {
        taken_of(stretch_from(
            &shaped,
            text,
            cluster_at(byte),
            usize::MAX,
            room,
        ))
    };

    // To the tab, which isn't plain.
    let taken = at(0, room(0.0, f32::MAX));
    assert_eq!(
        (taken.end, taken.stop, taken.advance),
        (PlainEnd::NotPlain, Some((2, 0)), 20.0)
    );
    assert_eq!(at(2, room(0.0, f32::MAX)).stop, Some((2, 0)));
    // From after it through the next run, to the soft hyphen: the runs
    // that aren't simple are gone over as one.
    let taken = at(3, room(0.0, f32::MAX));
    assert_eq!(
        (taken.end, taken.stop, taken.advance),
        (PlainEnd::NotPlain, Some((8, 1)), 70.0)
    );
    assert_eq!(taken.last_break, Some((6, 1, 30.0)));
    // And stopped in by the room.
    let taken = at(3, room(0.0, 45.0));
    assert_eq!(
        (taken.end, taken.stop, taken.advance),
        (PlainEnd::Stopped, Some((6, 1)), 30.0)
    );
    assert_eq!(taken.last_break, Some((6, 1, 30.0)));
    // From after the soft hyphen, no further than the simple run: that is
    // read from its start, whatever is before it.
    let taken = at(10, room(0.0, f32::MAX));
    assert_eq!(
        (taken.end, taken.stop, taken.advance),
        (PlainEnd::End, Some((12, 2)), 40.0)
    );
    let taken = at(12, room(0.0, f32::MAX));
    assert_eq!(
        (taken.end, taken.stop, taken.advance),
        (PlainEnd::End, Some((19, 3)), 70.0)
    );
    assert_eq!(taken.last_break, Some((16, 2, 40.0)));
    // The simple run doesn't go on into the one that isn't.
    assert_eq!(at(13, room(0.0, 25.0)).stop, Some((16, 2)));
    let taken = at(13, room(0.0, f32::MAX));
    assert_eq!(
        (taken.end, taken.stop, taken.advance),
        (PlainEnd::End, Some((19, 3)), 60.0)
    );
    let taken = at(19, room(0.0, f32::MAX));
    assert_eq!(
        (taken.end, taken.stop, taken.advance),
        (PlainEnd::NotPlain, Some((21, 3)), 40.0)
    );
    let taken = at(22, room(0.0, f32::MAX));
    assert_eq!(
        (taken.end, taken.stop, taken.advance),
        (PlainEnd::End, None, 40.0)
    );

    // Only a simple run is measured off where its glyphs end.
    let clusters = |byte: usize| {
        shaped.clusters(shaped.position_for_testing(cluster_at(byte))..shaped.all_clusters().end)
    };
    assert_eq!(clusters(3).plain_advance(text, usize::MAX, 0.0), None);
    assert_eq!(clusters(10).plain_advance(text, usize::MAX, 0.0), None);
    assert_eq!(
        clusters(12).plain_advance(text, usize::MAX, 5.0),
        Some((19, 75.0))
    );
    assert_eq!(clusters(22).plain_advance(text, usize::MAX, 0.0), None);
}

/// Every stretch of `shaped`, from each cluster, up to each byte, in rooms
/// of every width and kind: the line it leaves is the one going over each
/// cluster does. The advances are whole numbers, exact however added up.
fn assert_stretches_are_as_gone_over(shaped: &ShapedText, text: &str) -> usize {
    let count = shaped.clusters(shaped.all_clusters()).count();
    let mut ends: Vec<usize> = text.char_indices().map(|(byte, _)| byte).collect();
    ends.extend([text.len(), usize::MAX]);
    let mut compared = 0;
    for from in 0..count {
        for &byte_end in &ends {
            for max_advance in (0..=64).map(|step| step as f32 * 5.0).chain([f32::MAX]) {
                for flags in 0..16 {
                    let room = LineRoom {
                        advance: if flags & 1 == 0 { 0.0 } else { 5.0 },
                        max_advance,
                        after_space: flags & 2 != 0,
                        break_spaces: flags & 4 != 0,
                        breaks_words: flags & 8 != 0,
                    };
                    assert_eq!(
                        line_of(shaped, text, from, byte_end, room),
                        walked(shaped, text, from, byte_end, room),
                        "{text:?} from cluster {from} before byte {byte_end} in {room:?}"
                    );
                    compared += 1;
                }
            }
        }
    }
    compared
}

#[test]
fn a_stretch_is_the_same_gone_over_or_not() {
    type Big = fn(char) -> bool;
    // A cluster a character, of one size or of two; spaces of both kinds,
    // before a closing bracket too, where only `break-spaces` breaks; a
    // conjunct of three clusters; and runs with what a line takes on its
    // own.
    let conjunct = "\u{0928}\u{094D}\u{0926}\u{0940}";
    let with_conjunct = format!("a{conjunct}\tb{conjunct} c");
    let texts: [(&str, Big); 8] = [
        ("ab cd  ef\u{3000}gh ij", |_| false),
        ("ab cd  ef\u{3000}gh ij", |ch| ch != ' '),
        ("ab cd\u{3000}\u{3000}ef  g", |ch| {
            ch == ' ' || ch == '\u{3000}'
        }),
        ("ae\u{301}x yz", |ch| ch == 'x'),
        ("ab cd\tef GH\u{AD}IJ kl\nmn OP", |ch| {
            ch.is_ascii_uppercase() || ch == '\u{AD}'
        }),
        ("ab )cd\u{3000})e )", |_| false),
        ("ab )cd\u{3000})e )", |ch| ch == ')'),
        (&with_conjunct, |ch| ch == 'b'),
    ];
    let mut compared = 0;
    for (text, big) in texts {
        compared += assert_stretches_are_as_gone_over(&ahem(text, big), text);
    }
    assert!(compared > 200_000);

    // Clusters of two glyphs, and of two characters: a `T` is made two
    // glyphs, as a `b` with a mark is, and "ab" one. The glyph a byte's
    // cluster starts with isn't the one as far into the run as the byte.
    let two = Rules {
        gsub: vec![multiple(g('T'), &[g('T'), extra(0)])],
        ..Default::default()
    };
    let text = "ab\u{301}Tb aTT b";
    let shaped = made(two, text, 20.0);
    assert!(
        all(&shaped)
            .iter()
            .any(|cluster| cluster.glyph_count() == 2)
    );
    assert!(assert_stretches_are_as_gone_over(&shaped, text) > 10_000);
    let joined = Rules {
        gsub: vec![ligature(&[g('a'), g('b')], extra(0), LookupFlag::empty())],
        ..Default::default()
    };
    let text = "aab ab bab";
    let shaped = made(joined, text, 20.0);
    assert_eq!(all(&shaped).len(), text.len() - 3);
    assert!(assert_stretches_are_as_gone_over(&shaped, text) > 10_000);
    // A space and the `b` after it are one cluster: a line may break
    // before that `b`, where no cluster starts, so it doesn't.
    let over_a_space = Rules {
        gsub: vec![ligature(&[g(' '), g('b')], extra(0), LookupFlag::empty())],
        ..Default::default()
    };
    let text = "aa bb a bab";
    let shaped = made(over_a_space, text, 20.0);
    assert_eq!(all(&shaped).len(), text.len() - 2);
    assert!(assert_stretches_are_as_gone_over(&shaped, text) > 10_000);
    let taken = line_of(&shaped, text, 0, usize::MAX, room(0.0, 60.0));
    assert_eq!(
        (taken.stop.map(|stop| stop.0), taken.last_break),
        (Some(4), None)
    );
}

#[test]
fn a_run_with_a_cluster_of_no_glyph_is_gone_over() {
    // The font takes a `T` away: in a run of its own it is a cluster of no
    // glyph, which a piece of a line doesn't count as one.
    let rules = Rules {
        gsub: vec![multiple(g('T'), &[])],
        ..Default::default()
    };
    let mut cx = WordContexts::with_files(&[font(rules)]);
    let family = cx.family("Made");
    let styles = [
        ShapeStyle::new(&family, 20.0),
        ShapeStyle::new(&family, 10.0),
    ];
    let text = "abTab";
    let (shaped, _) = shaped_as_whole(&mut cx, text, &styles, &[0, 0, 1, 0, 0]);
    assert_eq!(shaped.runs.len(), 3);
    let clusters = all(&shaped);
    assert_eq!(
        clusters
            .iter()
            .map(Cluster::glyph_count)
            .collect::<Vec<_>>(),
        [1, 1, 0, 1, 1]
    );
    // What is read as one ends before it.
    let measured = shaped
        .clusters(shaped.all_clusters())
        .plain_advance(text, usize::MAX, 0.0);
    assert_eq!(measured, Some((2, 40.0)));
    assert!(assert_stretches_are_as_gone_over(&shaped, text) > 100);
    // A line was broken in the text: where its glyphs end is kept, and the
    // run's piece is still one of no glyph.
    let none = RunSpacing::default();
    for backwards in [false, true] {
        let piece = shaped
            .stretch(shaped.runs[1].clusters(), |_| usize::MAX, none, backwards)
            .unwrap();
        assert_eq!((piece.advance, piece.has_glyphs), (0.0, false));
    }
    assert!(assert_stretches_are_their_clusters(&shaped, none) > 0);
}

#[test]
fn a_run_with_an_advance_below_zero_is_gone_over() {
    // A `T` is two glyphs, and an `a` and the `b` after it are each pulled
    // back by more than their own advance.
    let rules = |kern| Rules {
        gsub: vec![multiple(g('T'), &[g('T'), extra(0)])],
        kern,
        ..Default::default()
    };
    let style_of = |cx: &mut WordContexts| cx.family("Made");
    for (kern, simple) in [(vec![], true), (vec![(g('a'), g('b'), -2400)], false)] {
        let mut cx = WordContexts::with_files(&[font(rules(kern))]);
        let family = style_of(&mut cx);
        let style = ShapeStyle::new(&family, 20.0);
        let text = "aTb ab";
        let (shaped, _) = shaped_as_whole(&mut cx, text, &[style], &[]);
        let advances: Vec<f32> = shaped
            .glyphs_for_testing()
            .iter()
            .map(|g| g.advance)
            .collect();
        assert_eq!(
            advances.iter().any(|&advance| advance < 0.0),
            !simple,
            "{advances:?}"
        );
        let measured = shaped
            .clusters(shaped.all_clusters())
            .plain_advance(text, usize::MAX, 0.0);
        assert_eq!(measured.is_some(), simple);
        // Either way a line takes what going over each cluster comes to.
        for max_advance in [10.0, 30.0, 50.0, 70.0, 90.0, f32::MAX] {
            let (read, gone_over) = (
                line_of(&shaped, text, 0, usize::MAX, room(0.0, max_advance)),
                walked(&shaped, text, 0, usize::MAX, room(0.0, max_advance)),
            );
            assert_eq!((read.end, read.stop), (gone_over.end, gone_over.stop));
            assert!((read.advance - gone_over.advance).abs() < 1e-3);
            assert_eq!(
                read.last_break.map(|(byte, run, _)| (byte, run)),
                gone_over.last_break.map(|(byte, run, _)| (byte, run))
            );
        }
        // A cluster of two glyphs is stopped at as one: the `T` and what
        // it is made with come to 26, past the room after the `a`.
        let stop = line_of(&shaped, text, 0, usize::MAX, room(0.0, 45.0)).stop;
        assert_eq!(stop, Some((1, 0)), "{advances:?}");
        let stop = line_of(&shaped, text, 0, usize::MAX, room(0.0, 46.0)).stop;
        assert_eq!(stop, Some((2, 0)), "{advances:?}");
    }
}

#[test]
fn where_the_glyphs_end_follows_an_advance_that_is_set() {
    let text = "ab cd";
    let shaped = ahem(text, |_| false);
    let whole = |shaped: &ShapedText| {
        let all = shaped.all_clusters();
        (
            taken_of(stretch_from(
                shaped,
                text,
                0,
                usize::MAX,
                room(0.0, f32::MAX),
            ))
            .advance,
            shaped
                .stretch(all, |_| usize::MAX, RunSpacing::default(), false)
                .unwrap()
                .advance,
        )
    };
    assert_eq!(whole(&shaped), (50.0, 50.0));
    // The copy has where they ended; setting an advance makes it anew.
    let mut set = (*shaped).clone();
    set.set_cluster_advance(set.position_for_testing(1), 25.0);
    assert_eq!(whole(&set), (65.0, 65.0));
    assert_eq!(whole(&shaped), (50.0, 50.0));
    let taken = taken_of(stretch_from(&set, text, 0, usize::MAX, room(0.0, 40.0)));
    assert_eq!((taken.stop, taken.advance), (Some((3, 0)), 45.0));
}

/// `text` shaped whole with the font `rules` make, at `size` px.
fn made(rules: Rules, text: &str, size: f32) -> Arc<ShapedText> {
    let mut cx = WordContexts::with_files(&[font(rules)]);
    let family = cx.family("Made");
    let style = ShapeStyle::new(&family, size);
    shaped_as_whole(&mut cx, text, &[style], &[]).0
}

fn all(shaped: &ShapedText) -> Vec<Cluster<'_>> {
    shaped.clusters(shaped.all_clusters()).collect()
}

/// What a line comes to by adding each cluster's advance to nothing, in
/// logical order or from the last, and whether any has a glyph.
fn added_up(clusters: &[Cluster<'_>], spacing: RunSpacing, backwards: bool) -> (f32, bool) {
    let mut sum: Option<f32> = None;
    let mut has_glyphs = false;
    let mut add = |cluster: &Cluster<'_>| {
        if cluster.glyph_count() != 0 {
            has_glyphs = true;
            let advance = cluster.spaced_advance(spacing);
            sum = Some(sum.map_or(advance, |sum| sum + advance));
        }
    };
    if backwards {
        clusters.iter().rev().for_each(&mut add);
    } else {
        clusters.iter().for_each(&mut add);
    }
    (sum.unwrap_or(0.0), has_glyphs)
}

/// Every range of `shaped`'s clusters of one run, and every byte it may be
/// asked up to: the stretch is those of its clusters that start before the
/// byte, and the first, with what they come to to the bit.
fn assert_stretches_are_their_clusters(shaped: &ShapedText, spacing: RunSpacing) -> usize {
    let clusters = all(shaped);
    let mut asked = 0;
    for (number, run) in shaped.runs.iter().enumerate() {
        let of_run: Vec<&Cluster<'_>> = clusters
            .iter()
            .filter(|cluster| run.text_range.contains(&cluster.byte_range().start))
            .collect();
        for from in 0..of_run.len() {
            for to in from + 1..=of_run.len() {
                let range = of_run[from].position()..of_run[to - 1].next_position();
                let start = of_run[from].byte_range().start;
                for until in start.saturating_sub(1)..=run.text_range.end + 1 {
                    let taken: Vec<Cluster<'_>> = of_run[from..to]
                        .iter()
                        .enumerate()
                        .filter(|(index, cluster)| {
                            *index == 0 || cluster.byte_range().start < until
                        })
                        .map(|(_, cluster)| **cluster)
                        .collect();
                    for backwards in [false, true] {
                        let mut given = None;
                        let stretch = shaped
                            .stretch(
                                range.clone(),
                                |byte| {
                                    given = Some(byte);
                                    until
                                },
                                spacing,
                                backwards,
                            )
                            .unwrap();
                        assert_eq!(given, Some(start));
                        let (advance, has_glyphs) = added_up(&taken, spacing, backwards);
                        let last = taken.last().unwrap();
                        assert_eq!(
                            (
                                stretch.start.byte(),
                                stretch.end.byte(),
                                stretch.advance.to_bits(),
                                stretch.has_glyphs
                            ),
                            (start, last.byte_range().end, advance.to_bits(), has_glyphs),
                            "clusters {from}..{to} of run {number} before byte {until}, backwards: \
                             {backwards}",
                        );
                        // Its ends say where they are kept.
                        for at in [stretch.start, stretch.end] {
                            assert_eq!(shaped.index_and_searched_for_testing(at).1, None);
                        }
                        asked += 1;
                    }
                }
            }
        }
    }
    asked
}

#[test]
fn a_piece_of_a_line_is_its_clusters_read_as_one() {
    // Ahem: a cluster a record. With a tab and a forced break in the run,
    // which keeps what it comes to from being read off where glyphs end.
    let text = "ab c\u{3000}d\te\nfg";
    let shaped = ahem(text, |_| false);
    assert_eq!(shaped.runs.len(), 1);
    let none = RunSpacing::default();
    assert!(assert_stretches_are_their_clusters(&shaped, none) > 1000);
    let at = |index: usize| shaped.position_for_testing(index);
    let whole = |range, until: usize| shaped.stretch(range, |_| until, none, false);
    let all_of = shaped.all_clusters();
    let stretch = whole(all_of.clone(), usize::MAX).unwrap();
    assert_eq!((stretch.start, stretch.end), (all_of.start, all_of.end));
    // The forced break has no glyph and adds nothing.
    assert_eq!((stretch.advance, stretch.has_glyphs), (100.0, true));
    let stretch = whole(at(8)..at(9), usize::MAX).unwrap();
    assert_eq!((stretch.advance, stretch.has_glyphs), (0.0, false));
    assert_eq!((stretch.start, stretch.end), (at(8), at(9)));
    // Up to a byte: the clusters that start before it. Inside the
    // ideographic space (bytes 4 to 7), that one started before.
    let stretch = whole(at(1)..all_of.end, 3).unwrap();
    assert_eq!(
        (stretch.start, stretch.end, stretch.advance),
        (at(1), at(3), 20.0)
    );
    let stretch = whole(at(1)..all_of.end, 5).unwrap();
    assert_eq!((stretch.end, stretch.advance), (at(5), 40.0));
    // The first is one of them, whatever the byte.
    let stretch = whole(at(3)..all_of.end, 0).unwrap();
    assert_eq!(
        (stretch.start, stretch.end, stretch.advance),
        (at(3), at(4), 10.0)
    );
    // No further than the range, and none of an empty one.
    let stretch = whole(at(1)..at(3), usize::MAX).unwrap();
    assert_eq!((stretch.end, stretch.advance), (at(3), 20.0));
    assert_eq!(whole(at(3)..at(3), usize::MAX), None);
    assert_eq!(whole(all_of.end..all_of.end, usize::MAX), None);

    // With spacing: after each letter, and more after a space.
    let spacing = RunSpacing {
        letter_spacing: 1.5,
        word_spacing: 4.0,
        extra_word_spacing: 0.25,
    };
    assert!(assert_stretches_are_their_clusters(&shaped, spacing) > 1000);
    let spaced = shaped
        .stretch(at(0)..at(4), |_| usize::MAX, spacing, false)
        .unwrap();
    assert_eq!(spaced.advance, 40.0 + 4.0 * 1.5 + 4.0 + 0.25);

    // Of one run: the stretch ends with the run's last cluster, and the
    // next starts the run after.
    let text = "ab cd ef";
    let shaped = ahem(text, |ch| ch != ' ');
    assert_eq!(shaped.runs.len(), 5);
    assert!(assert_stretches_are_their_clusters(&shaped, none) > 20);
    let all_of = shaped.all_clusters();
    let mut from = all_of.start;
    let mut pieces = Vec::new();
    while let Some(stretch) = shaped.stretch(from..all_of.end, |_| usize::MAX, none, false) {
        pieces.push((stretch.start.byte(), stretch.end.byte(), stretch.advance));
        assert_eq!(shaped.index_and_searched_for_testing(stretch.end).1, None);
        from = stretch.end;
    }
    assert_eq!(
        pieces,
        [
            (0, 2, 40.0),
            (2, 3, 10.0),
            (3, 5, 40.0),
            (5, 6, 10.0),
            (6, 8, 40.0)
        ]
    );
    // And once a line was broken in it, off where the glyphs end: each
    // run's own.
    let line = stretch_from(&shaped, text, 0, usize::MAX, room(0.0, f32::MAX));
    assert_eq!(line.advance, 140.0);
    assert!(assert_stretches_are_their_clusters(&shaped, none) > 20);
}

#[test]
fn a_piece_s_advance_is_added_up_a_cluster_at_a_time() {
    // A `T` is a cluster of three glyphs, at a size sums aren't exact at:
    // the order they are added in shows in the last bits.
    let rules = || Rules {
        gsub: vec![multiple(g('T'), &[g('T'), extra(0), extra(1)])],
        ..Default::default()
    };
    let none = RunSpacing::default();
    let (mut orders_differ, mut glyphs_differ) = (false, false);
    let texts = ["TaTTb aT\nTa bT", "aTb", "T", "TT", "a\nT\n\nb", "\n"];
    for (text, size) in texts
        .into_iter()
        .flat_map(|text| [(text, 13.3), (text, 9.1)])
    {
        let shaped = made(rules(), text, size);
        assert!(assert_stretches_are_their_clusters(&shaped, none) > 0);
        let clusters = all(&shaped);
        if let Some(first) = clusters.iter().find(|cluster| cluster.glyph_count() > 1) {
            assert_eq!(first.glyph_count(), 3);
            // The order its own glyphs are added in shows too, at one of
            // the sizes.
            let advances: Vec<f32> = first.glyphs().map(|glyph| glyph.advance).collect();
            let sum = |advances: &mut dyn Iterator<Item = &f32>| advances.sum::<f32>().to_bits();
            glyphs_differ |= sum(&mut advances.iter()) != sum(&mut advances.iter().rev());
        }
        for run in &shaped.runs {
            let piece = |backwards| {
                shaped
                    .stretch(run.clusters(), |_| usize::MAX, none, backwards)
                    .unwrap()
                    .advance
            };
            orders_differ |= piece(false).to_bits() != piece(true).to_bits();
        }
        // With spacing, which each cluster is read for.
        let spacing = RunSpacing {
            letter_spacing: 0.7,
            word_spacing: 1.1,
            extra_word_spacing: 0.0,
        };
        assert!(assert_stretches_are_their_clusters(&shaped, spacing) > 0);
    }
    assert!(orders_differ && glyphs_differ);
}

#[test]
fn a_piece_of_a_line_broken_is_read_off_where_its_glyphs_end() {
    // Lato, at a size sums aren't exact at.
    let mut fonts = FontContext::new_test_fonts();
    let families = fonts.resolve_families_direct(&[FontFamily::named("Lato")]);
    let style = ShapeStyle::new(&families, 13.3);
    let text = "The quick brown fox jumps over the lazy dog, and waffles off again.";
    let shaped = ShapeContext::new().shape(
        &mut fonts,
        &ShapeInput::single(text, &style, AnalysisOptions::default()),
    );
    assert_eq!(shaped.runs.len(), 1);
    let none = RunSpacing::default();
    let clusters = all(&shaped);
    let end = shaped.all_clusters().end;
    let piece = |from: usize, to: usize| -> Stretch {
        let range = clusters[from].position()..clusters[to - 1].next_position();
        shaped.stretch(range, |_| usize::MAX, none, false).unwrap()
    };
    // Before a line is broken in it, a piece is its clusters added up.
    let before: Vec<u32> = (0..clusters.len())
        .map(|from| piece(from, clusters.len()).advance.to_bits())
        .collect();
    for (from, &bits) in before.iter().enumerate() {
        assert_eq!(bits, added_up(&clusters[from..], none, false).0.to_bits());
    }

    // Once one is, it is what the line was broken with: the difference of
    // where its last glyph ends and where the one before its first does.
    let rest = |from: usize| shaped.clusters(clusters[from].position()..end);
    let line = rest(0).plain_stretch(text, usize::MAX, room(0.0, f32::MAX));
    assert_eq!(line.end, PlainEnd::End);
    let mut differs = 0;
    for from in 0..clusters.len() {
        for to in from + 1..=clusters.len() {
            let read = piece(from, to).advance;
            let until = clusters[to - 1].byte_range().end;
            let (stop, measured) = rest(from).plain_advance(text, until, 0.0).unwrap();
            assert_eq!(stop, until);
            assert_eq!(read.to_bits(), measured.to_bits(), "clusters {from}..{to}");
            let broken = rest(from).plain_stretch(text, until, room(0.0, f32::MAX));
            assert_eq!(read.to_bits(), broken.advance.to_bits());
            // About what adding them up comes to, and not always that.
            let added = added_up(&clusters[from..to], none, false).0;
            assert!((read - added).abs() <= 1e-4 * added.max(1.0));
            differs += usize::from(read.to_bits() != added.to_bits());
        }
    }
    assert!(differs > 0);
    // With spacing it is each cluster's, as before.
    let spacing = RunSpacing {
        letter_spacing: 0.5,
        ..RunSpacing::default()
    };
    assert!(assert_stretches_are_their_clusters(&shaped, spacing) > 0);
    // From the last cluster, it is still off where the glyphs end.
    let range = shaped.all_clusters();
    let forwards = shaped.stretch(range.clone(), |_| usize::MAX, none, false);
    assert_eq!(forwards, shaped.stretch(range, |_| usize::MAX, none, true));

    // A run with a tab isn't read off them, though a line was broken in
    // the text: its pieces are added up, to the bit.
    let text = "The quick brown fox\tjumps over the lazy dog, and waffles off again.";
    let shaped = ShapeContext::new().shape(
        &mut fonts,
        &ShapeInput::single(text, &style, AnalysisOptions::default()),
    );
    assert_eq!(shaped.runs.len(), 1);
    let line =
        shaped
            .clusters(shaped.all_clusters())
            .plain_stretch(text, usize::MAX, room(0.0, f32::MAX));
    assert_eq!(line.end, PlainEnd::NotPlain);
    assert!(assert_stretches_are_their_clusters(&shaped, none) > 1000);
}

#[test]
fn a_stretch_far_into_a_long_text_is_as_exact_as_one_at_its_start() {
    // One run of Lato, tens of thousands of px long, at a size sums aren't
    // exact at: a glyph a cluster.
    let mut fonts = FontContext::new_test_fonts();
    let families = fonts.resolve_families_direct(&[FontFamily::named("Lato")]);
    let style = ShapeStyle::new(&families, 13.3);
    let text = "lorem ipsum, dolor sit amet ".repeat(550);
    let shaped = ShapeContext::new().shape(
        &mut fonts,
        &ShapeInput::single(&text, &style, AnalysisOptions::default()),
    );
    assert_eq!(shaped.runs.len(), 1);
    let clusters = all(&shaped);
    assert!(clusters.iter().all(|cluster| cluster.glyph_count() == 1));
    let end = shaped.all_clusters().end;
    let mut far = 0.0_f32;
    for from in (0..clusters.len() - 80).step_by(97) {
        // Eighty advances added up exactly, and rounded once.
        let of = &clusters[from..from + 80];
        let exact: f64 = of.iter().map(|cluster| f64::from(cluster.advance())).sum();
        let until = of[79].byte_range().end;
        let rest = || shaped.clusters(of[0].position()..end);
        let (_, read) = rest().plain_advance(&text, until, 0.0).unwrap();
        assert_eq!(
            read.to_bits(),
            (exact as f32).to_bits(),
            "from cluster {from}"
        );
        let taken = rest().plain_stretch(&text, until, room(0.0, f32::MAX));
        assert_eq!(taken.advance.to_bits(), read.to_bits());
        // And the piece of the line made of them.
        let range = of[0].position()..of[79].next_position();
        let piece = shaped
            .stretch(range, |_| usize::MAX, RunSpacing::default(), false)
            .unwrap();
        assert_eq!(piece.advance.to_bits(), read.to_bits());
        // It stops where the room for exactly that much ends.
        let taken = rest().plain_stretch(&text, usize::MAX, room(0.0, read));
        let stop = taken.stop.unwrap().0.byte();
        assert!(stop >= until, "from cluster {from}: stopped at byte {stop}");
        far = far.max(
            rest()
                .plain_advance(&text, usize::MAX, 0.0)
                .map_or(0.0, |(_, advance)| advance),
        );
    }
    assert!(far > 50_000.0);
}

#[test]
fn an_advance_that_is_no_number_is_kept_out_of_the_runs_after() {
    let text = "ab cd ef";
    let shaped = ahem(text, |ch| ch != ' ');
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let mut set = (*shaped).clone();
        set.set_cluster_advance(set.position_for_testing(1), bad);
        let from =
            |index: usize| set.clusters(set.position_for_testing(index)..set.all_clusters().end);
        // Its run is gone over a cluster at a time.
        assert_eq!(from(0).plain_advance(text, usize::MAX, 0.0), None);
        // The runs after it are read off as they were.
        assert_eq!(
            from(2).plain_advance(text, usize::MAX, 0.0),
            Some((8, 100.0))
        );
        let taken = taken_of(from(2).plain_stretch(text, usize::MAX, room(0.0, 75.0)));
        assert_eq!((taken.stop, taken.advance), (Some((6, 4)), 60.0));
        assert_eq!(taken.last_break, Some((6, 4, 60.0)));
    }
}

/// Positions that say nothing of where their clusters are kept, or say
/// what another shaping of the same text kept.
fn unhinted(shaped: &ShapedText, at: ClusterPosition) -> ClusterPosition {
    shaped.unhinted_position_for_testing(at.byte())
}

#[test]
fn the_bytes_of_a_range_are_read_off_its_ends() {
    let mark = g('\u{301}');
    let rules = |of: char| Rules {
        gsub: vec![multiple(g(of), &[g(of), mark])],
        ..Default::default()
    };
    // An inline object makes runs of it; a `T` or an `a` is two records.
    let text = "aTb\u{FFFC}TaT\u{FFFC}\u{FFFC}ab";
    let shaped = made(rules('T'), text, 20.0);
    let other = made(rules('a'), text, 20.0);
    assert_eq!(shaped.runs.len(), 6);
    let clusters = all(&shaped);
    let others = all(&other);
    assert_eq!(clusters.len(), others.len());
    let end = shaped.all_clusters().end;
    let position = |shaped: &ShapedText, of: &[Cluster<'_>], index: usize| {
        of.get(index)
            .map_or(shaped.all_clusters().end, Cluster::position)
    };
    let mut searched = 0;
    for from in 0..=clusters.len() {
        for to in from..=clusters.len() {
            let expected = (from < to)
                .then(|| clusters[from].byte_range().start..clusters[to - 1].byte_range().end);
            let own = position(&shaped, &clusters, from)..position(&shaped, &clusters, to);
            // The other shaping's positions are of the same bytes, kept
            // elsewhere; and ones that say nothing.
            let stale = position(&other, &others, from)..position(&other, &others, to);
            let bare = unhinted(&shaped, own.start)..unhinted(&shaped, own.end);
            for range in [own.clone(), stale, bare] {
                assert_eq!(shaped.byte_range(&range), expected, "clusters {from}..{to}");
                assert_eq!(shaped.cluster_count(&range), to - from);
                let records: usize = clusters[from..to].iter().map(Cluster::glyph_count).sum();
                // A cluster of no glyph is kept as a record too.
                let kept = clusters[from..to]
                    .iter()
                    .filter(|cluster| cluster.glyph_count() == 0)
                    .count();
                assert_eq!(shaped.cluster_count_at_most(&range), records + kept);
                searched += 1;
            }
        }
    }
    assert!(searched > 150);
    assert_eq!(shaped.byte_range(&(end..end)), None);
    // A range that ends before it starts has none.
    let backwards = clusters[3].position()..clusters[1].position();
    assert_eq!(shaped.byte_range(&backwards), None);
    assert_eq!(shaped.cluster_count_at_most(&backwards), 0);

    // A position that says a later run than its byte is in: of a text
    // with an inline object sooner.
    let sooner = made(rules('T'), "a\u{FFFC}b", 20.0);
    let of_sooner = all(&sooner);
    let stale = of_sooner[1].position()..of_sooner[2].position();
    assert_eq!((stale.start.byte(), stale.end.byte()), (1, 4));
    // The clusters that start at bytes 1 to 4: the `T`, the `b` and the
    // object, which ends at byte 6.
    assert_eq!(shaped.byte_range(&stale), Some(1..6));
    assert_eq!(shaped.cluster_count(&stale), 3);
    assert_eq!(shaped.cluster_count_at_most(&stale), 4);
    // A byte past what a position counts is past the text's end.
    let past = shaped.unhinted_position_for_testing(1 << 32);
    assert_eq!(shaped.index_for_testing(past), clusters.len());
    assert!(past > end);

    // A piece of a line asked for by such positions is the same piece.
    for (index, cluster) in clusters.iter().enumerate() {
        let none = RunSpacing::default();
        let own = shaped.stretch(cluster.position()..end, |_| usize::MAX, none, false);
        let stale = others[index].position()..other.all_clusters().end;
        assert_eq!(shaped.stretch(stale, |_| usize::MAX, none, false), own);
        let bare = unhinted(&shaped, cluster.position())..unhinted(&shaped, end);
        assert_eq!(shaped.stretch(bare, |_| usize::MAX, none, false), own);
        assert_eq!(own.unwrap().start.byte(), cluster.byte_range().start);
    }
}

/// The clusters left of `clusters`, by their first bytes.
fn left(clusters: &Clusters<'_>) -> Vec<usize> {
    clusters
        .clone()
        .map(|cluster| cluster.byte_range().start)
        .collect()
}

#[test]
fn clusters_are_looked_at_before_they_are_gone_past() {
    // Three runs, and a `T` of two records.
    let mark = g('\u{301}');
    let rules = Rules {
        gsub: vec![multiple(g('T'), &[g('T'), mark])],
        ..Default::default()
    };
    let text = "aT\u{FFFC}Tb";
    let shaped = made(rules, text, 20.0);
    assert_eq!(shaped.runs.len(), 3);
    let every = all(&shaped);
    assert_eq!(every.len(), 5);
    let mut clusters = shaped.clusters(shaped.all_clusters());
    for (index, expected) in every.iter().enumerate() {
        // Looked at, it is still the first left.
        let first = clusters.first().unwrap();
        assert_eq!(first, *expected);
        assert_eq!(clusters.first(), Some(first));
        assert_eq!(left(&clusters).len(), every.len() - index);
        let at = clusters.position().unwrap();
        assert_eq!(at, expected.position());
        assert_eq!(shaped.index_and_searched_for_testing(at), (index, None));
        clusters.pass(&first);
    }
    assert_eq!(clusters.first(), None);
    assert_eq!(clusters.position(), None);
    assert_eq!(clusters.next(), None);

    // Taken from the back, the first is where it was; when they meet none
    // is left.
    let mut clusters = shaped.clusters(shaped.all_clusters());
    for taken in 1..=every.len() {
        assert_eq!(
            clusters.next_back().as_ref(),
            every.get(every.len() - taken)
        );
        if taken < every.len() {
            assert_eq!(clusters.first().as_ref(), every.first());
            assert_eq!(clusters.position(), Some(every[0].position()));
        }
    }
    assert_eq!((clusters.first(), clusters.position()), (None, None));
    assert_eq!(clusters.next_back(), None);
    // A range inside a run, and one that starts at a run's last cluster.
    let mut clusters = shaped.clusters(every[1].position()..every[4].position());
    assert_eq!(left(&clusters), [1, 2, 5]);
    let first = clusters.first().unwrap();
    clusters.pass(&first);
    assert_eq!(clusters.position(), Some(every[2].position()));
    assert_eq!(left(&clusters), [2, 5]);
    assert_eq!(clusters.size_hint().1, Some(3));
}

#[test]
fn plain_clusters_are_taken_from_where_the_others_were_left() {
    let mark = g('\u{301}');
    let rules = Rules {
        gsub: vec![multiple(g('T'), &[g('T'), mark])],
        ..Default::default()
    };
    let text = "aT\u{FFFC}Tb a\tTb";
    let shaped = made(rules, text, 20.0);
    let every = all(&shaped);
    let mut clusters = shaped.clusters(shaped.all_clusters());
    let mut seen = Vec::new();
    let mut ends = Vec::new();
    // Every plain cluster, and each of the others read whole after the
    // walk stopped at it.
    loop {
        let end = clusters.plain(text, usize::MAX, |cluster| {
            seen.push((cluster.byte(), cluster.advance));
            assert_eq!(
                shaped.index_and_searched_for_testing(cluster.position()).1,
                None
            );
            true
        });
        ends.push(end);
        let Some(next) = clusters.next() else {
            break;
        };
        assert_eq!(end, PlainEnd::NotPlain);
        assert!(next.is_inline_object() || next.is_tab());
        seen.push((next.byte_range().start, next.advance()));
    }
    assert_eq!(
        ends,
        [PlainEnd::NotPlain, PlainEnd::NotPlain, PlainEnd::End]
    );
    let expected: Vec<(usize, f32)> = every
        .iter()
        .map(|cluster| (cluster.byte_range().start, cluster.advance()))
        .collect();
    assert_eq!(seen, expected);
    assert_eq!(clusters.position(), None);

    // Refused: the cluster is the first left, and is taken when asked
    // again. A `T`'s two records are one cluster of 40.
    let mut clusters = shaped.clusters(shaped.all_clusters());
    let end = clusters.plain(text, usize::MAX, |cluster| cluster.advance != 40.0);
    assert_eq!(end, PlainEnd::Stopped);
    assert_eq!(clusters.position(), Some(every[1].position()));
    assert_eq!(clusters.first(), Some(every[1]));
    let mut taken = 0;
    let end = clusters.plain(text, usize::MAX, |_| {
        taken += 1;
        true
    });
    assert_eq!((end, taken), (PlainEnd::NotPlain, 1));
    assert_eq!(clusters.first(), Some(every[2]));
    // Up to a byte, in a later run: the clusters before it are gone past.
    let mut clusters = shaped.clusters(every[3].position()..shaped.all_clusters().end);
    let mut bytes = Vec::new();
    let end = clusters.plain(text, 8, |cluster| {
        bytes.push(cluster.byte());
        true
    });
    assert_eq!((end, bytes), (PlainEnd::End, vec![5, 6, 7]));
    assert_eq!(clusters.position(), Some(every[6].position()));
    // The clusters taken from the back aren't gone over.
    let mut clusters = shaped.clusters(shaped.all_clusters());
    let last = clusters.next_back().unwrap();
    assert_eq!(last.byte_range().start, text.len() - 1);
    let mut after = clusters.clone();
    after.next_back();
    after.next_back();
    let mut bytes = Vec::new();
    let end = after.plain(text, usize::MAX, |cluster| {
        bytes.push(cluster.byte());
        true
    });
    assert_eq!((end, bytes), (PlainEnd::NotPlain, vec![0, 1]));
}

const NO_RULES: WordRules = WordRules {
    after_space: false,
    break_spaces: false,
    anywhere: false,
};

/// A word a line may end before (`|`) or not (`-`), what it comes to and
/// how much of that is the spaces it ends with; `s` when it is nothing but
/// spaces, `0` when nothing of it shows.
fn told(word: &PlainWord) -> String {
    assert_eq!(word.ends_with_space, word.trailing_spaces != 0.0);
    format!(
        "{}{}/{}{}{}",
        if word.breaks_before { '|' } else { '-' },
        word.advance,
        word.trailing_spaces,
        if word.all_spaces { "s" } else { "" },
        if word.has_content { "" } else { "0" },
    )
}

/// The words of `shaped` from cluster `from`, before `byte_end`, on a line
/// at `advance`: each as [`told`], why it went no further, the byte of the
/// first cluster left, and what the line comes to without ending.
fn words_from(
    shaped: &ShapedText,
    text: &str,
    from: usize,
    byte_end: usize,
    rules: WordRules,
    advance: f32,
) -> (Vec<String>, PlainEnd, Option<usize>, f32) {
    let range = shaped.position_for_testing(from)..shaped.all_clusters().end;
    let mut clusters = shaped.clusters(range);
    let mut words = Vec::new();
    let taken = clusters.plain_words(text, byte_end, rules, advance, |word| {
        words.push(told(&word));
    });
    let left = clusters.position().map(|at| at.byte());
    (words, taken.end, left, taken.unbroken)
}

#[test]
fn a_stretch_is_read_a_word_at_a_time() {
    // One simple run, read off where its glyphs end: a word is up to the
    // next place a line may end, with the spaces before that.
    let text = "ab cde  f";
    let shaped = ahem(text, |_| false);
    assert_eq!(shaped.runs.len(), 1);
    let all = |rules, advance| words_from(&shaped, text, 0, usize::MAX, rules, advance);
    assert_eq!(
        all(NO_RULES, 0.0),
        (
            vec!["-30/10".into(), "|50/20".into(), "|10/0".into()],
            PlainEnd::End,
            None,
            90.0
        )
    );
    // On a line that came to something already, which a word isn't of.
    assert_eq!(all(NO_RULES, 7.5).3, 97.5);
    // After a space `break-spaces` keeps, the line may end before the
    // first; and after each of the stretch's own, which is a word then.
    let after_space = WordRules {
        after_space: true,
        ..NO_RULES
    };
    assert_eq!(all(after_space, 0.0).0, ["|30/10", "|50/20", "|10/0"]);
    let break_spaces = WordRules {
        break_spaces: true,
        ..NO_RULES
    };
    assert_eq!(
        all(break_spaces, 0.0).0,
        ["-30/10", "|40/10", "|10/10s", "|10/0"]
    );
    // Before every grapheme cluster.
    let anywhere = WordRules {
        anywhere: true,
        ..NO_RULES
    };
    assert_eq!(
        all(anywhere, 0.0).0,
        [
            "|10/0", "|10/0", "|10/10s", "|10/0", "|10/0", "|10/0", "|10/10s", "|10/10s", "|10/0"
        ]
    );

    // From inside it, and up to a byte of it: the clusters that start
    // before that, the first left being the one that doesn't.
    assert_eq!(
        words_from(&shaped, text, 4, 7, NO_RULES, 0.0),
        (vec!["-30/10".into()], PlainEnd::End, Some(7), 30.0)
    );
    assert_eq!(
        words_from(&shaped, text, 3, 8, NO_RULES, 0.0),
        (vec!["|50/20".into()], PlainEnd::End, Some(8), 50.0)
    );
}

#[test]
fn a_word_of_nothing_that_shows_has_no_content() {
    // U+200B has no advance in Ahem. No line ends before it, and one may
    // after it: it is of the word before, which doesn't end with a space
    // then.
    let text = "a \u{200B}\u{200B}b";
    let shaped = ahem(text, |_| false);
    assert_eq!(shaped.runs.len(), 1);
    assert_eq!(
        words_from(&shaped, text, 0, usize::MAX, NO_RULES, 0.0).0,
        ["-20/0", "|10/0"]
    );
    // A word of its own where a line may end before every cluster.
    let anywhere = WordRules {
        anywhere: true,
        ..NO_RULES
    };
    assert_eq!(
        words_from(&shaped, text, 0, usize::MAX, anywhere, 0.0).0,
        ["|10/0", "|10/10s", "|0/00", "|0/00", "|10/0"]
    );
}

#[test]
fn words_go_on_through_simple_runs_and_are_gone_over_in_others() {
    // Two simple runs, a word in both; then one with a tab, and one with
    // a forced break.
    let text = "ab cDEF g\th I\nJ";
    let shaped = ahem(text, |ch| ch.is_ascii_uppercase() || ch == '\n');
    let runs: Vec<_> = shaped
        .runs
        .iter()
        .map(|run| run.text_range.clone())
        .collect();
    assert_eq!(runs, [0..4, 4..7, 7..12, 12..15]);
    let cluster_at = |byte: usize| {
        Iterator::position(&mut shaped.clusters(shaped.all_clusters()), |cluster| {
            cluster.byte_range().start == byte
        })
        .unwrap()
    };
    let at = |byte, advance| {
        words_from(
            &shaped,
            text,
            cluster_at(byte),
            usize::MAX,
            NO_RULES,
            advance,
        )
    };
    // Read off where the glyphs end, up to the run that isn't simple.
    assert_eq!(
        at(0, 5.0),
        (
            vec!["-30/10".into(), "|70/0".into()],
            PlainEnd::End,
            Some(7),
            105.0
        )
    );
    // Gone over a cluster at a time from there, up to the tab; and from
    // after it, up to the forced break.
    assert_eq!(
        at(7, 100.0),
        (
            vec!["-10/10s".into(), "|10/0".into()],
            PlainEnd::NotPlain,
            Some(9),
            120.0
        )
    );
    assert_eq!(at(9, 0.0), (vec![], PlainEnd::NotPlain, Some(9), 0.0));
    assert_eq!(
        at(10, 0.0),
        (
            vec!["|20/10".into(), "|20/0".into()],
            PlainEnd::NotPlain,
            Some(13),
            40.0
        )
    );
}

#[test]
fn a_space_inside_a_cluster_is_no_space_a_line_ends_after() {
    // An `a` and the space after it are one cluster: the space after that
    // follows a space in the text, and no cluster that is one.
    let joined = Rules {
        gsub: vec![ligature(&[g('a'), g(' ')], extra(0), LookupFlag::empty())],
        ..Default::default()
    };
    let text = "a  b a b";
    let shaped = made(joined, text, 20.0);
    assert_eq!(all(&shaped).len(), text.len() - 2);
    let break_spaces = WordRules {
        break_spaces: true,
        ..NO_RULES
    };
    let (words, end, left, _) = words_from(&shaped, text, 0, usize::MAX, break_spaces, 0.0);
    assert_eq!((words.len(), end, left), (4, PlainEnd::End, None));
    assert!(words[0].starts_with('-') && words[1..].iter().all(|word| word.starts_with('|')));
}

#[test]
fn words_are_the_same_read_or_gone_over() {
    // The comparison a debug build makes at every stretch read off where
    // the glyphs end, over texts with what each rule is about.
    for text in [
        "the quick  brown fox ",
        " leading and trailing  ",
        "one\u{3000}two\u{3000}\u{3000}three",
        "a\u{200B}b\u{200D}c d\u{301}e",
        "x",
        "   ",
    ] {
        let shaped = ahem(text, |ch| ch == 'o' || ch == 'e');
        for rules in [
            NO_RULES,
            WordRules {
                after_space: true,
                break_spaces: true,
                anywhere: false,
            },
            WordRules {
                after_space: false,
                break_spaces: false,
                anywhere: true,
            },
        ] {
            let count = shaped.clusters(shaped.all_clusters()).count();
            for from in 0..count {
                let _ = words_from(&shaped, text, from, usize::MAX, rules, 0.0);
            }
        }
    }
}
