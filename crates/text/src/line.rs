//! Single-line text shaping, visual bidi reordering, and caret / selection
//! geometry (`//ui/gfx/render_text.h` and Blink's `PlainTextPainter`).
//!
//! Used by UI labels, single-line text editors (omnibox), Canvas 2D
//! `fillText`/`measureText`, and SVG single-line text.

use std::ops::Range;
use std::sync::Arc;

use crate::analysis::{AnalysisOptions, BaseDirection, LineBreakRule, reorder_visual};
use crate::fonts::{FontContext, ScaledMetrics, gfx_font_metrics, needs_synthetic_bold};
use crate::shape::{
    GlyphSpan, RunSpacing, ShapeContext, ShapeInput, ShapeStyle, ShapedText, SpanCluster,
};

/// One visually positioned run on a [`ShapedLine`].
#[derive(Debug, Clone, PartialEq)]
pub struct LineRun {
    /// Visual left-edge X offset from the start of the line in px.
    pub x: f32,
    /// Visual width of this run in px.
    pub advance: f32,
    /// Font metrics for this run at its scaled size.
    pub metrics: ScaledMetrics,
    /// Zero-copy slice into [`ShapedLine::shaped`].
    pub span: GlyphSpan,
}

/// A single shaped, visually ordered line of text.
#[derive(Debug, Clone)]
pub struct ShapedLine {
    /// Original source text length in bytes.
    text_len: usize,
    /// Copy of source text bytes for multi-byte cluster interpolation.
    text: Box<str>,
    /// Underlying shared shaped text.
    pub shaped: Arc<ShapedText>,
    /// Runs in visual left-to-right order.
    pub runs: Vec<LineRun>,
    /// Total visual width of the line in px.
    pub width: f32,
    /// Maximum ascent above the baseline across all runs (px, positive).
    pub ascent: f32,
    /// Maximum descent below the baseline across all runs (px, positive).
    pub descent: f32,
    /// Maximum leading across all runs (px).
    pub leading: f32,
}

impl ShapedLine {
    /// The text it is of.
    #[inline]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Total line height (`ascent + descent + leading`).
    #[inline]
    pub fn height(&self) -> f32 {
        self.ascent + self.descent + self.leading
    }

    /// Baseline Y offset from the top of the line box (`ascent + leading / 2`).
    #[inline]
    pub fn baseline(&self) -> f32 {
        self.ascent + self.leading * 0.5
    }

    /// True if the paragraph's resolved base direction is right-to-left.
    #[inline]
    pub fn is_rtl_paragraph(&self) -> bool {
        self.shaped.analysis.paragraph_level & 1 == 1
    }

    /// Returns `gfx::FontMetrics` of the first run's font (or `Default` if no
    /// runs exist), matching Blink's `FontMetrics` / Canvas `TextMetrics`.
    pub fn primary_gfx_metrics(&self) -> gfx::FontMetrics {
        let Some(first) = self.runs.first() else {
            return gfx::FontMetrics::default();
        };
        let run = first.span.run(&self.shaped);
        let font = first.span.font(&self.shaped);
        gfx_font_metrics(font.blob.data(), font.index, run.font_size)
    }

    /// Converts all runs into `gfx::GlyphRun`s with positions placed at
    /// `baseline_y` (`0.0` for Canvas/SVG baseline coordinates, or
    /// `self.baseline()` for top-left UI box coordinates).
    pub fn to_gfx_runs(
        &self,
        baseline_y: f32,
        allow_synthetic_bold: bool,
        allow_synthetic_skew: bool,
    ) -> Vec<gfx::GlyphRun> {
        let mut out = Vec::with_capacity(self.runs.len());
        for line_run in &self.runs {
            let run = line_run.span.run(&self.shaped);
            let font = line_run.span.font(&self.shaped);
            let (glyphs, positions) =
                line_run
                    .span
                    .positioned_glyphs(&self.shaped, line_run.x, baseline_y);
            let face_bold = font.synthesis.embolden()
                || needs_synthetic_bold(run.requested_weight, font.blob.data(), font.index);
            out.push(gfx::GlyphRun {
                font: font.to_gfx_font(),
                size: run.font_size,
                glyphs,
                positions,
                embolden: allow_synthetic_bold && face_bold,
                skew: if allow_synthetic_skew {
                    font.synthesis.skew().unwrap_or(0.0)
                } else {
                    0.0
                },
                variations: Arc::from(run.variations.as_ref()),
            });
        }
        out
    }

    /// Maps a UTF-8 byte offset in the source text to its visual X coordinate
    /// on this line (for caret placement).
    pub fn x_for_byte(&self, byte_offset: usize) -> f32 {
        let offset = byte_offset.min(self.text_len);
        if self.runs.is_empty() {
            return 0.0;
        }
        if offset == 0 {
            return if self.is_rtl_paragraph() {
                self.width
            } else {
                0.0
            };
        }
        if offset >= self.text_len {
            return if self.is_rtl_paragraph() {
                0.0
            } else {
                self.width
            };
        }

        let mut trailing_match: Option<f32> = None;
        for line_run in &self.runs {
            let mut cx = line_run.x;
            for cluster in line_run.span.clusters(&self.shaped) {
                if cluster.text_range.start == offset {
                    return if cluster.is_rtl {
                        cx + cluster.advance
                    } else {
                        cx
                    };
                }
                if cluster.text_range.start < offset && offset < cluster.text_range.end {
                    let frac = self.cluster_fraction(&cluster, offset);
                    return if cluster.is_rtl {
                        cx + cluster.advance * (1.0 - frac)
                    } else {
                        cx + cluster.advance * frac
                    };
                }
                if cluster.text_range.end == offset {
                    trailing_match = Some(if cluster.is_rtl {
                        cx
                    } else {
                        cx + cluster.advance
                    });
                }
                cx += cluster.advance;
            }
        }

        trailing_match.unwrap_or(if self.is_rtl_paragraph() {
            0.0
        } else {
            self.width
        })
    }

    /// Maps a visual X coordinate on this line to the nearest UTF-8 character
    /// boundary byte offset (for pointer hit-testing).
    pub fn byte_for_x(&self, x: f32) -> usize {
        if self.runs.is_empty() {
            return 0;
        }
        if x <= 0.0 {
            let first_run = &self.runs[0];
            if let Some(first) = first_run.span.clusters(&self.shaped).first() {
                return if first.is_rtl {
                    first.text_range.end
                } else {
                    first.text_range.start
                };
            }
            return 0;
        }
        if x >= self.width {
            if let Some(last_run) = self.runs.last()
                && let Some(last) = last_run.span.clusters(&self.shaped).last()
            {
                return if last.is_rtl {
                    last.text_range.start
                } else {
                    last.text_range.end
                };
            }
            return self.text_len;
        }

        for line_run in &self.runs {
            let mut cx = line_run.x;
            for cluster in line_run.span.clusters(&self.shaped) {
                let end_x = cx + cluster.advance;
                if x <= end_x || cluster.advance <= 0.0 {
                    return self.byte_in_cluster(&cluster, cx, x);
                }
                cx = end_x;
            }
        }

        self.text_len
    }

    /// Returns merged visual `(x_start, x_end)` highlight ranges covering
    /// `byte_range`, splitting cleanly across bidi run boundaries.
    pub fn selection_rects(&self, byte_range: Range<usize>) -> Vec<(f32, f32)> {
        let start = byte_range.start.min(self.text_len);
        let end = byte_range.end.min(self.text_len);
        if start >= end || self.runs.is_empty() {
            return Vec::new();
        }

        let mut rects: Vec<(f32, f32)> = Vec::new();
        for line_run in &self.runs {
            let mut cx = line_run.x;
            for cluster in line_run.span.clusters(&self.shaped) {
                let cs = cluster.text_range.start;
                let ce = cluster.text_range.end;
                if cs < end && start < ce {
                    let lo_frac = if start <= cs {
                        0.0
                    } else {
                        self.cluster_fraction(&cluster, start)
                    };
                    let hi_frac = if end >= ce {
                        1.0
                    } else {
                        self.cluster_fraction(&cluster, end)
                    };
                    let (x0, x1) = if cluster.is_rtl {
                        (
                            cx + cluster.advance * (1.0 - hi_frac),
                            cx + cluster.advance * (1.0 - lo_frac),
                        )
                    } else {
                        (
                            cx + cluster.advance * lo_frac,
                            cx + cluster.advance * hi_frac,
                        )
                    };
                    if let Some((_, prev_x1)) = rects.last_mut()
                        && (x0 - *prev_x1).abs() < 1e-3
                    {
                        *prev_x1 = prev_x1.max(x1);
                    } else {
                        rects.push((x0, x1));
                    }
                }
                cx += cluster.advance;
            }
        }

        rects
    }

    /// Fractional logical position (`0.0..=1.0`) of `byte_offset` inside a
    /// multi-character cluster (e.g. a ligature).
    fn cluster_fraction(&self, cluster: &SpanCluster, byte_offset: usize) -> f32 {
        let Some(slice) = self.text.get(cluster.text_range.clone()) else {
            return 0.0;
        };
        let total = slice.chars().count();
        if total <= 1 {
            return 0.0;
        }
        let rel = byte_offset.saturating_sub(cluster.text_range.start);
        let before = slice.char_indices().take_while(|&(i, _)| i < rel).count();
        (before as f32) / (total as f32)
    }

    /// Nearest character boundary inside `cluster` for visual coordinate `x`.
    fn byte_in_cluster(&self, cluster: &SpanCluster, cx: f32, x: f32) -> usize {
        let frac = if cluster.advance > 0.0 {
            ((x - cx) / cluster.advance).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let logical_frac = if cluster.is_rtl { 1.0 - frac } else { frac };

        let Some(slice) = self.text.get(cluster.text_range.clone()) else {
            return if logical_frac >= 0.5 {
                cluster.text_range.end
            } else {
                cluster.text_range.start
            };
        };
        let total = slice.chars().count();
        if total <= 1 {
            return if logical_frac >= 0.5 {
                cluster.text_range.end
            } else {
                cluster.text_range.start
            };
        }

        let target_idx =
            base::numerics::clamp_round::<usize>(logical_frac * (total as f32)).min(total);
        if target_idx == total {
            return cluster.text_range.end;
        }
        slice
            .char_indices()
            .nth(target_idx)
            .map_or(cluster.text_range.end, |(i, _)| {
                cluster.text_range.start.saturating_add(i)
            })
    }
}

/// Shapes a single line of text in a single style and orders its runs visually
/// according to UAX #9 L2.
pub fn shape_line(
    fonts: &mut FontContext,
    shaper: &mut ShapeContext,
    text: &str,
    base_direction: BaseDirection,
    style: &ShapeStyle<'_>,
    scale: f32,
) -> ShapedLine {
    let input = ShapeInput {
        text,
        styles: std::slice::from_ref(style),
        style_ranges: &[],
        out_of_flow_boxes: &[],
        scale,
        analysis: AnalysisOptions {
            base_direction,
            line_break: LineBreakRule::Normal,
            word_boundaries: false,
        },
        produce_unsafe_to_concat: false,
    };
    shape_line_ranged(fonts, shaper, &input)
}

/// Shapes a single line of multi-styled text and orders its runs visually
/// according to UAX #9 L2.
pub fn shape_line_ranged(
    fonts: &mut FontContext,
    shaper: &mut ShapeContext,
    input: &ShapeInput<'_>,
) -> ShapedLine {
    let shaped = shaper.shape(fonts, input);
    if shaped.runs.is_empty() {
        return ShapedLine {
            text_len: input.text.len(),
            text: Box::from(input.text),
            shaped,
            runs: Vec::new(),
            width: 0.0,
            ascent: 0.0,
            descent: 0.0,
            leading: 0.0,
        };
    }

    let levels: Vec<u8> = shaped.runs.iter().map(|r| r.bidi_level).collect();
    let visual_order = reorder_visual(&levels);

    let mut runs = Vec::with_capacity(visual_order.len());
    let mut pen_x = 0.0_f32;
    let mut ascent = 0.0_f32;
    let mut descent = 0.0_f32;
    let mut leading = 0.0_f32;

    for run_index in visual_order {
        let run = &shaped.runs[run_index];
        let metrics = shaped.run_metrics_kept(fonts, run_index);
        ascent = ascent.max(metrics.ascent);
        descent = descent.max(metrics.descent);
        leading = leading.max(metrics.leading);

        let span = GlyphSpan {
            run_index,
            cluster_range: run.clusters(),
            is_rtl: run.is_rtl(),
            spacing: RunSpacing {
                letter_spacing: run.letter_spacing,
                word_spacing: run.word_spacing,
                extra_word_spacing: 0.0,
            },
        };
        let advance = span.advance(&shaped);
        runs.push(LineRun {
            x: pen_x,
            advance,
            metrics,
            span,
        });
        pen_x += advance;
    }

    ShapedLine {
        text_len: input.text.len(),
        text: Box::from(input.text),
        shaped,
        runs,
        width: pen_x,
        ascent,
        descent,
        leading,
    }
}
