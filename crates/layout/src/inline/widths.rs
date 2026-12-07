//! An inline content's min-content and max-content widths, read off its
//! items without breaking lines.

use super::break_lines::{InlineLayout, StretchStart, WrapState, is_hangable_space};
use super::items::{PreparedItem, SoftHyphens, tab_advance};
use computed_style::OverflowWrap;
use text::PlainEnd;

impl InlineLayout {
    /// Computes `(min_content, max_content)` widths for this inline formatting
    /// context with first-line `indent` (CSS Sizing 3 / Blink's
    /// `InlineNode::ComputeMinMaxSizes`).
    pub(crate) fn compute_content_widths(&self, indent: f32) -> (f32, f32) {
        let widths = self.content_widths_by(indent, true, &mut 0);
        #[cfg(debug_assertions)]
        {
            let each = self.content_widths_by(indent, false, &mut 0);
            // The widest line is read off where the glyphs of its
            // stretches end, as breaking it reads them: its advances added
            // up in another order, as far apart as the additions for a
            // cluster of each byte of the text may be. The narrowest is
            // added up a cluster at a time either way.
            let same = |a: f32, b: f32| a == b || (a.is_nan() && b.is_nan());
            let about = |a: f32, b: f32| {
                same(a, b)
                    || (a - b).abs() <= text::sums_apart(a.abs().max(b.abs()), self.text.len())
            };
            debug_assert!(
                same(widths.0, each.0) && about(widths.1, each.1),
                "content widths of {:?}: {widths:?} with stretches of plain clusters taken at \
                 once, {each:?} a cluster at a time",
                self.text
            );
        }
        widths
    }

    /// [`Self::compute_content_widths`], taking the plain clusters of a
    /// style a stretch at a time (`stretches`) or every cluster on its own:
    /// the same widths, but for what the widest line's advances come to in
    /// the last bits. `singly` counts the clusters taken on their own.
    pub(super) fn content_widths_by(
        &self,
        indent: f32,
        stretches: bool,
        singly: &mut usize,
    ) -> (f32, f32) {
        let mut min_width = 0.0_f32;
        let mut max_width = 0.0_f32;
        let mut running_min = indent;
        let mut running_max = indent;
        let mut running_hanging = 0.0_f32;
        let mut hangs_conditionally = false;
        let mut line_has_content = false;
        // Where a line may end: asked as breaking a line asks.
        let mut wrap = WrapState::new();

        let soft_break = |min_width: &mut f32,
                          running_min: &mut f32,
                          running_hanging: f32,
                          has_content: bool| {
            if !has_content || *running_min < 0.0 {
                return;
            }
            *min_width = min_width.max(*running_min - running_hanging);
            *running_min = 0.0;
        };

        let soft_break_after = |sh: SoftHyphens,
                                min_width: &mut f32,
                                running_min: &mut f32,
                                running_hanging: f32,
                                has_content: bool| match sh {
            SoftHyphens::Break => soft_break(min_width, running_min, running_hanging, has_content),
            SoftHyphens::NoBreak => {}
            SoftHyphens::Hyphen(advance) => {
                if has_content && *running_min >= 0.0 {
                    *running_min += advance;
                    soft_break(min_width, running_min, running_hanging, has_content);
                }
            }
        };

        let hard_break = |min_width: &mut f32,
                          max_width: &mut f32,
                          running_min: &mut f32,
                          running_max: &mut f32,
                          running_hanging: &mut f32,
                          hangs_conditionally: bool,
                          line_has_content: &mut bool| {
            *min_width = min_width.max(*running_min - *running_hanging);
            if !hangs_conditionally {
                *running_max -= *running_hanging;
            }
            *max_width = max_width.max(*running_max);
            *running_hanging = 0.0;
            *line_has_content = false;
            *running_min = 0.0;
            *running_max = 0.0;
        };

        // The byte of the text the widest line is measured up to: what
        // the clusters before it come to is in `running_max` already.
        //
        // A line is broken by where the glyphs of a stretch end, and what
        // that comes to is the advances added up in another order than one
        // at a time: over a long line the two drift apart by more than a
        // line is let run past its room. The width a text is given to fit
        // in has to be the one its line is found to fit, so the widest
        // line reads the same stretches the same way.
        let mut measured_until = 0;

        for (item_idx, item) in self.items.iter().enumerate() {
            match *item {
                PreparedItem::OutOfFlow { .. } | PreparedItem::Float { .. } => {}
                PreparedItem::OpenTag { width, .. } | PreparedItem::CloseTag { width, .. } => {
                    if matches!(item, PreparedItem::OpenTag { .. })
                        && let Some(after) = wrap.before_open_tag(|after_space| {
                            self.soft_wrap_opportunity_after(item_idx, after_space)
                        })
                    {
                        soft_break_after(
                            after,
                            &mut min_width,
                            &mut running_min,
                            running_hanging,
                            line_has_content,
                        );
                    }
                    running_hanging = 0.0;
                    running_min += width;
                    running_max += width;
                    line_has_content |= width != 0.0;
                }
                PreparedItem::Atomic {
                    run_index,
                    parent_style,
                    width,
                    ..
                } => {
                    let style = &self.span_styles[parent_style as usize];
                    let run = &self.shaped.runs[run_index];
                    let first_char = self.shaped.run_start(run).unwrap_or_default();
                    if wrap.before_atomic(first_char.breaks_before, style.wrap) {
                        soft_break(
                            &mut min_width,
                            &mut running_min,
                            running_hanging,
                            line_has_content,
                        );
                    }
                    running_hanging = 0.0;
                    running_min += width;
                    running_max += width;
                    line_has_content = true;
                }
                PreparedItem::Text {
                    start,
                    end,
                    style,
                    bidi_level,
                    first_run,
                } => {
                    let style = &self.span_styles[style as usize];
                    let spacing = self.spacing_of(first_run);
                    let can_hang = bidi_level == self.base_level;
                    let unspaced = spacing.letter_spacing == 0.0 && spacing.word_spacing == 0.0;

                    // The item's clusters left: gone through in order,
                    // with none looked up by where it is.
                    let mut rest = self.shaped.clusters(start..end);
                    // The first cluster left stopped a stretch: it is
                    // taken on its own.
                    let mut on_its_own = false;
                    while let Some(at) = rest.position() {
                        // A stretch of plain clusters: each is a break
                        // before it or not, and its advance.
                        if stretches
                            && (StretchStart {
                                stopped_the_last: std::mem::take(&mut on_its_own),
                                unspaced,
                                wraps: style.wrap,
                                after_wrap: wrap.prev_wrap,
                                glued: wrap.glue_next,
                                after_soft_hyphen: wrap.soft_hyphen,
                            })
                            .takes_stretch()
                        {
                            let wraps = style.wrap;
                            let break_spaces = style.break_spaces;
                            let anywhere = style.overflow_wrap == OverflowWrap::Anywhere;
                            if at.byte() >= measured_until
                                // The stretch a line takes from here.
                                && let Some((until, advance)) =
                                    rest.plain_advance(&self.text, end.byte(), running_max)
                            {
                                running_max = advance;
                                measured_until = until;
                            }
                            let stopped = rest.plain(&self.text, end.byte(), |cluster| {
                                if wrap
                                    .before_cluster(
                                        cluster.is_grapheme_start,
                                        cluster.breaks_before,
                                        wraps,
                                    )
                                    .at_the_narrowest(anywhere)
                                    .is_some()
                                {
                                    soft_break(
                                        &mut min_width,
                                        &mut running_min,
                                        running_hanging,
                                        line_has_content,
                                    );
                                }
                                // A space `break-spaces` keeps takes
                                // room, and a line may start after it.
                                wrap.after_cluster(
                                    cluster.is_space && break_spaces,
                                    SoftHyphens::Break,
                                );
                                running_min += cluster.advance;
                                if cluster.byte() >= measured_until {
                                    running_max += cluster.advance;
                                }
                                if can_hang && cluster.is_space && wraps && !break_spaces {
                                    running_hanging += cluster.advance;
                                    hangs_conditionally = true;
                                } else {
                                    running_hanging = 0.0;
                                    hangs_conditionally = false;
                                }
                                line_has_content |= !cluster.is_default_ignorable;
                                true
                            });
                            // The cluster the stretch started with is in
                            // this item, so it only stops there for what
                            // that cluster is.
                            on_its_own =
                                stopped == PlainEnd::NotPlain || rest.position() == Some(at);
                            continue;
                        }
                        // What a cluster is read whole for.
                        let Some(cluster) = rest.first() else {
                            break;
                        };
                        rest.pass(&cluster);
                        *singly = singly.wrapping_add(1);

                        if let Some(after) = wrap
                            .before_cluster(
                                cluster.is_grapheme_start(),
                                cluster.breaks_before(),
                                style.wrap,
                            )
                            .at_the_narrowest(style.overflow_wrap == OverflowWrap::Anywhere)
                        {
                            soft_break_after(
                                after,
                                &mut min_width,
                                &mut running_min,
                                running_hanging,
                                line_has_content,
                            );
                        }

                        if cluster.is_mandatory_break() {
                            hard_break(
                                &mut min_width,
                                &mut max_width,
                                &mut running_min,
                                &mut running_max,
                                &mut running_hanging,
                                hangs_conditionally,
                                &mut line_has_content,
                            );
                            wrap.after_cluster(false, SoftHyphens::Break);
                            continue;
                        }

                        let slice = &self.text[cluster.byte_range()];
                        let is_ws_space = is_hangable_space(slice, cluster);
                        wrap.after_cluster(
                            is_ws_space && style.break_spaces,
                            if cluster.is_soft_hyphen() {
                                style.soft_hyphens
                            } else {
                                SoftHyphens::Break
                            },
                        );

                        let adv = if cluster.is_tab()
                            && let Some(stops) = style.tab_stops
                        {
                            let min_t = tab_advance(stops, spacing.letter_spacing, running_min);
                            let max_t = tab_advance(stops, spacing.letter_spacing, running_max);
                            running_min += min_t;
                            running_max += max_t;
                            max_t
                        } else {
                            let a = cluster.spaced_advance(spacing);
                            running_min += a;
                            if cluster.byte_range().start >= measured_until {
                                running_max += a;
                            }
                            a
                        };

                        if can_hang && is_ws_space && style.wrap && !style.break_spaces {
                            running_hanging += adv;
                            hangs_conditionally = true;
                        } else {
                            running_hanging = 0.0;
                            hangs_conditionally = false;
                        }
                        line_has_content |= !cluster.is_default_ignorable();
                    }
                }
            }
        }

        hard_break(
            &mut min_width,
            &mut max_width,
            &mut running_min,
            &mut running_max,
            &mut running_hanging,
            hangs_conditionally,
            &mut line_has_content,
        );
        (min_width, max_width)
    }
}
