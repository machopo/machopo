//! A web view made another size as the sidebar slides shows its page at that
//! size fading in over what it showed before, where each is laid out: Safari's
//! way, whose page is laid out once however long the sidebar takes, and which
//! waits for a page that takes long with the page before.
//!
//! How far that has come is the [`WebViewSlot`]'s in the UI's tree, which has
//! the clock. Here is what was shown before, and what of both is drawn.
//!
//! [`WebViewSlot`]: crate::chrome::WebViewSlot

use base::numerics::{clamp_round, saturated_cast};
use gfx::Rect;
use protocol::TabId;
use protocol::viz::{SurfaceId, SurfaceRange};

/// A web contents' surface, as the window's frame has it. All in physical px
/// of the window but the radius.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct PlacedSurface {
    pub range: SurfaceRange,
    /// Where it is.
    pub bounds: Rect,
    /// How much of that shows, with corners of this radius, CSS px.
    pub clip: Rect,
    pub radius: f32,
    pub opacity: f32,
    /// What the web view shows, and is clicked in; else what it showed before.
    pub is_current: bool,
}

/// What a web view of another size now showed before, and still does under
/// what it shows, until that has faded in.
#[derive(Debug)]
pub(crate) struct WebViewFade {
    pub contents: TabId,
    /// Where the web view is now.
    bounds: Rect,
    /// The surface it shows there.
    current: SurfaceId,
    /// From the lowest: more than one if it was made another size again
    /// before the last had faded in.
    before: Vec<PlacedSurface>,
}

impl WebViewFade {
    /// Of `contents`, which showed `shown` and is at `bounds` now, to show
    /// `current` there.
    pub fn new(
        contents: TabId,
        bounds: Rect,
        current: SurfaceId,
        shown: Vec<PlacedSurface>,
    ) -> Self {
        let before = shown.into_iter().filter(|shown| shown.opacity > 0.0);
        let before = before.map(|shown| PlacedSurface {
            is_current: false,
            ..shown
        });
        let before = before.collect();
        Self {
            contents,
            bounds,
            current,
            before,
        }
    }

    /// Whether it goes on for the web view that is at `bounds` now, showing
    /// `current`: not once that is another size still, or another page's, and
    /// not without what it showed before, which Viz keeps only so much of.
    pub fn goes_on(&mut self, bounds: Rect, current: SurfaceId) -> bool {
        let was = self.current;
        let same_page = current.frame_sink_id == was.frame_sink_id
            && current.local_surface_id.embed_token == was.local_surface_id.embed_token;
        let newest = current.local_surface_id.parent_sequence_number;
        self.before.retain(|shown| {
            let its = shown.range.end.local_surface_id.parent_sequence_number;
            let newer = usize::try_from(newest.saturating_sub(its));
            newer.is_ok_and(|newer| newer < viz::MAX_ACTIVE_SURFACES_PER_SINK)
        });
        // Nothing is under the lowest to show through it.
        if let Some(lowest) = self.before.first_mut() {
            lowest.opacity = 1.0;
        }
        bounds == self.bounds && same_page && !self.before.is_empty()
    }

    /// What it showed before, from the lowest.
    pub fn before(&self) -> &[PlacedSurface] {
        &self.before
    }
}

/// `bounds`, but nothing left of `left`: of a web view as wide as the sidebar
/// leaves it now.
pub(crate) fn right_of(bounds: Rect, left: f32) -> Rect {
    // None, if that is further left.
    let cut: u32 = saturated_cast(clamp_round::<i32>(left).saturating_sub(bounds.x));
    Rect::new(
        bounds.x.saturating_add_unsigned(cut),
        bounds.y,
        bounds.width.saturating_sub(cut),
        bounds.height,
    )
}

#[cfg(test)]
mod tests {
    use protocol::viz::{EmbedToken, FrameSinkId, LocalSurfaceId};

    use super::*;

    const AT: Rect = Rect::new(268, 8, 524, 584);

    fn surface(sink_id: u32, parent_sequence_number: u32, token: u8) -> SurfaceId {
        SurfaceId {
            frame_sink_id: FrameSinkId {
                client_id: 1,
                sink_id,
            },
            local_surface_id: LocalSurfaceId {
                parent_sequence_number,
                child_sequence_number: 0,
                embed_token: EmbedToken([token; 16]),
            },
        }
    }

    fn shown(parent_sequence_number: u32, opacity: f32) -> PlacedSurface {
        PlacedSurface {
            range: SurfaceRange::single(surface(1, parent_sequence_number, 7)),
            bounds: AT,
            clip: AT,
            radius: 8.0,
            opacity,
            is_current: opacity < 1.0,
        }
    }

    /// The sequence numbers and the opacities of what was shown before.
    fn before(fade: &WebViewFade) -> Vec<(u32, f32)> {
        let shown = fade.before().iter();
        shown
            .map(|shown| {
                assert!(!shown.is_current);
                let id = shown.range.end.local_surface_id;
                (id.parent_sequence_number, shown.opacity)
            })
            .collect()
    }

    #[test]
    fn a_fade_goes_on_for_the_same_page_where_it_was() {
        let to = Rect::new(8, 8, 784, 584);
        let current = surface(1, 5, 7);
        let fade = || WebViewFade::new(TabId(0), to, current, vec![shown(4, 1.0)]);
        assert!(fade().goes_on(to, current));
        // Told another size, for another scale, say, and back.
        assert!(fade().goes_on(to, surface(1, 6, 7)));
        assert!(!fade().goes_on(AT, current));
        assert!(!fade().goes_on(to, surface(2, 5, 7)));
        assert!(!fade().goes_on(to, surface(1, 5, 8)));
    }

    #[test]
    fn what_showed_nothing_isn_t_drawn_and_what_viz_let_go_of_isn_t_either() {
        let shown = vec![shown(4, 1.0), shown(5, 0.3), shown(6, 0.0)];
        let mut fade = WebViewFade::new(TabId(0), AT, surface(1, 7, 7), shown);
        assert_eq!(before(&fade), [(4, 1.0), (5, 0.3)]);
        assert!(fade.goes_on(AT, surface(1, 7, 7)));
        assert_eq!(before(&fade), [(4, 1.0), (5, 0.3)]);
        // Viz has the last four. The lowest left has nothing under it.
        assert!(fade.goes_on(AT, surface(1, 8, 7)));
        assert_eq!(before(&fade), [(5, 1.0)]);
        assert!(!fade.goes_on(AT, surface(1, 9, 7)));
    }

    #[test]
    fn a_web_view_is_cut_at_its_left() {
        let cut = |left| right_of(AT, left);
        assert_eq!(cut(268.0), AT);
        assert_eq!(cut(8.0), AT);
        assert_eq!(cut(-1e30), AT);
        assert_eq!(cut(300.4), Rect::new(300, 8, 492, 584));
        assert!(cut(792.0).is_empty());
        assert!(cut(1e30).is_empty());
    }
}
