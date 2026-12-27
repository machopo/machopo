//! The card what floats over the page is on: the omnibox's bubbles, and a
//! page's dialog (Chromium's `views::BubbleBorder`, around its bubbles and
//! its dialogs alike). Its root view is larger than the card by
//! [`SHADOW_MARGIN`], and is painted to a layer of its own.

use compositor_paint::{DisplayItemList, PaintFlags, PaintOp};
use gfx::{RRectF, RectF, SizeF};
use ui::PaintCtx;

use crate::chrome::BrowserUi;
use crate::theme::ColorToken;

/// Around the card in its root view's bounds, transparent but for the
/// shadow, which the layer's edge would cut off.
pub const SHADOW_MARGIN: f32 = 12.0;

const RADIUS: f32 = 8.0;

/// Where the card is in a root view `size` large.
pub fn card_rect(size: SizeF) -> RectF {
    RectF::from_size(size).inset(SHADOW_MARGIN)
}

/// Paints the shadow, the card over it, and its edge.
pub fn paint_card(ctx: &PaintCtx<'_, BrowserUi>, list: &mut DisplayItemList) {
    let card = card_rect(ctx.size());
    if card.is_empty() {
        return;
    }
    let theme = ctx.theme();
    let rrect = RRectF::uniform(card, RADIUS);
    let shadow_flags = PaintFlags {
        blur: 4.0,
        ..PaintFlags::fill(theme.color(ColorToken::BubbleShadow))
    };
    list.push_op(PaintOp::DrawShadow {
        shape: RRectF::uniform(card.offset(0.0, 2.0), RADIUS),
        hole: None,
        clip: rrect,
        inside: false,
        flags: shadow_flags,
    });
    list.push(
        PaintOp::DrawRRect {
            rrect,
            flags: PaintFlags::fill(theme.color(ColorToken::BubbleBackground)),
        },
        Some(card),
    );
    list.push(
        PaintOp::DrawRRect {
            rrect: RRectF::uniform(card.inset(0.5), RADIUS - 0.5),
            flags: PaintFlags::stroke(theme.color(ColorToken::BubbleBorder), 1.0),
        },
        Some(card),
    );
}
