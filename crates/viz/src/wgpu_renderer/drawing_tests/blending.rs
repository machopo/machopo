//! Quads with a `mix-blend-mode`, against the formulas of compositing 1 and
//! 2 worked out here from what the two passes have, read back.

use super::*;

/// All of `mix-blend-mode`'s.
const MODES: [BlendMode; 16] = [
    BlendMode::Plus,
    BlendMode::Multiply,
    BlendMode::Screen,
    BlendMode::Overlay,
    BlendMode::Darken,
    BlendMode::Lighten,
    BlendMode::ColorDodge,
    BlendMode::ColorBurn,
    BlendMode::HardLight,
    BlendMode::SoftLight,
    BlendMode::Difference,
    BlendMode::Exclusion,
    BlendMode::Hue,
    BlendMode::Saturation,
    BlendMode::Color,
    BlendMode::Luminosity,
];

const GREEN: Color = Color::rgb(0, 255, 0);
const CLEAR: [u8; 4] = [0; 4];

fn hard_light(b: f64, s: f64) -> f64 {
    if s <= 0.5 {
        b * 2.0 * s
    } else {
        let s = 2.0 * s - 1.0;
        b + s - b * s
    }
}

fn soft_light(b: f64, s: f64) -> f64 {
    if s <= 0.5 {
        b - (1.0 - 2.0 * s) * b * (1.0 - b)
    } else {
        let d = if b <= 0.25 {
            ((16.0 * b - 12.0) * b + 4.0) * b
        } else {
            b.sqrt()
        };
        b + (2.0 * s - 1.0) * (d - b)
    }
}

fn lum([r, g, b]: [f64; 3]) -> f64 {
    0.3 * r + 0.59 * g + 0.11 * b
}

fn extent(c: [f64; 3]) -> (f64, f64) {
    let least = c.iter().copied().fold(f64::INFINITY, f64::min);
    let most = c.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    (least, most)
}

fn sat(c: [f64; 3]) -> f64 {
    let (least, most) = extent(c);
    most - least
}

fn set_lum(c: [f64; 3], l: f64) -> [f64; 3] {
    let d = l - lum(c);
    let c = c.map(|c| c + d);
    let (n, x) = extent(c);
    c.map(|c| {
        if n < 0.0 {
            l + (c - l) * l / (l - n)
        } else {
            c
        }
    })
    .map(|c| {
        if x > 1.0 {
            l + (c - l) * (1.0 - l) / (x - l)
        } else {
            c
        }
    })
}

/// The spec's, which sorts the three.
fn set_sat(c: [f64; 3], s: f64) -> [f64; 3] {
    let mut order = [0, 1, 2];
    order.sort_by(|&a, &b| c[a].total_cmp(&c[b]));
    let [min, mid, max] = order;
    let mut out = [0.0; 3];
    if c[max] > c[min] {
        out[mid] = (c[mid] - c[min]) * s / (c[max] - c[min]);
        out[max] = s;
    }
    out
}

/// `B(Cb, Cs)`.
fn mixed(mode: BlendMode, b: [f64; 3], s: [f64; 3]) -> [f64; 3] {
    let each = |f: fn(f64, f64) -> f64| [0, 1, 2].map(|i| f(b[i], s[i]));
    match mode {
        BlendMode::Multiply => each(|b, s| b * s),
        BlendMode::Screen => each(|b, s| b + s - b * s),
        BlendMode::Overlay => each(|b, s| hard_light(s, b)),
        BlendMode::Darken => each(f64::min),
        BlendMode::Lighten => each(f64::max),
        BlendMode::ColorDodge => each(|b, s| {
            if b == 0.0 {
                0.0
            } else if s == 1.0 {
                1.0
            } else {
                (b / (1.0 - s)).min(1.0)
            }
        }),
        BlendMode::ColorBurn => each(|b, s| {
            if b == 1.0 {
                1.0
            } else if s == 0.0 {
                0.0
            } else {
                1.0 - ((1.0 - b) / s).min(1.0)
            }
        }),
        BlendMode::HardLight => each(hard_light),
        BlendMode::SoftLight => each(soft_light),
        BlendMode::Difference => each(|b, s| (b - s).abs()),
        BlendMode::Exclusion => each(|b, s| b + s - 2.0 * b * s),
        BlendMode::Hue => set_lum(set_sat(s, sat(b)), lum(b)),
        BlendMode::Saturation => set_lum(set_sat(b, sat(s)), lum(b)),
        BlendMode::Color => set_lum(s, lum(b)),
        BlendMode::Luminosity => set_lum(b, lum(s)),
        BlendMode::SrcOver | BlendMode::DstIn | BlendMode::Plus => unreachable!(),
    }
}

/// What `source` over `backdrop` comes to, premultiplied, the source faded
/// by `opacity`.
fn combined(mode: BlendMode, backdrop: [u8; 4], source: [u8; 4], opacity: f64) -> [u8; 4] {
    let split = |c: [u8; 4]| {
        let a = f64::from(c[3]) / 255.0;
        let color = [c[0], c[1], c[2]].map(|v| {
            if c[3] == 0 {
                0.0
            } else {
                (f64::from(v) / 255.0 / a).min(1.0)
            }
        });
        (color, a)
    };
    let ((b, ab), (s, a)) = (split(backdrop), split(source));
    let a = a * opacity;
    let out = |v: f64| (v * 255.0).round() as u8;
    if mode == BlendMode::Plus {
        let [r, g, blue] = [0, 1, 2].map(|i| out((s[i] * a + b[i] * ab).min(1.0)));
        return [r, g, blue, out((a + ab).min(1.0))];
    }
    let mix = mixed(mode, b, s);
    let [r, g, blue] = [0, 1, 2].map(|i| {
        let color = (1.0 - ab) * s[i] + ab * mix[i];
        out(a * color + ab * b[i] * (1.0 - a))
    });
    [r, g, blue, out(a + ab - a * ab)]
}

/// A state blended by `mode`.
fn blended(mode: BlendMode) -> SharedQuadState {
    SharedQuadState {
        blend_mode: mode,
        ..SharedQuadState::default()
    }
}

/// `source` drawn in `state` over `backdrop` (quads, front to back) in a
/// group of `area`, over nothing.
fn draw_mixed(
    renderer: &mut WgpuRenderer,
    source: CompositorRenderPass,
    state: SharedQuadState,
    backdrop: Vec<DrawQuad>,
    area: RectF,
) -> CopyOutputResult {
    let size = renderer.output().size();
    let mut quads = vec![draws(source.id.0, source.output_rect, 1)];
    quads.extend(backdrop);
    let states = vec![SharedQuadState::default(), state];
    let group = render_pass(90, area, states, quads);
    let root = render_pass(
        1,
        RectF::new(0.0, 0.0, size.width as f32, size.height as f32),
        vec![SharedQuadState::default()],
        vec![draws(90, area, 0)],
    );
    let mut frame = of_passes(size, vec![source, group, root]);
    frame.background_color = Color::TRANSPARENT;
    renderer.draw_frame_and_copy(&frame).expect("drawn")
}

/// Every mode is the spec's, of colors and alphas at its edges and between,
/// whatever is under them, and faded.
#[test]
fn every_mode_is_the_specs() {
    let _gpu = gpu();
    let colors = [
        Color::TRANSPARENT,
        Color::BLACK,
        Color::WHITE,
        Color::rgb(64, 64, 64),
        Color::rgb(127, 128, 129),
        RED,
        BLUE,
        Color::rgb(255, 255, 0),
        Color::rgb(20, 180, 90),
        Color::rgb(230, 40, 200),
        Color::rgb(1, 254, 60),
        Color::rgba(0, 0, 0, 128),
        Color::rgba(255, 255, 255, 128),
        Color::rgba(200, 60, 120, 100),
        Color::rgba(30, 220, 250, 200),
        Color::rgba(255, 130, 0, 40),
    ];
    let side = colors.len() as u32;
    let size = Size::new(side, side);
    let area = RectF::new(0.0, 0.0, side as f32, side as f32);
    let mut renderer = WgpuRenderer::offscreen(size, GpuSharedImages::new()).unwrap();
    let columns = || {
        let quads = colors.iter().enumerate();
        let quads = quads.map(|(i, &c)| solid(c, RectF::new(i as f32, 0.0, 1.0, area.height)));
        render_pass(2, area, vec![SharedQuadState::default()], quads.collect())
    };
    let rows = || {
        let quads = colors.iter().enumerate();
        let quads = quads.map(|(i, &c)| solid(c, RectF::new(0.0, i as f32, area.width, 1.0)));
        quads.collect::<Vec<_>>()
    };
    let over = SharedQuadState::default();
    let source = draw_mixed(&mut renderer, columns(), over, vec![], area);
    let empty = render_pass(2, area, vec![], vec![]);
    let backdrop = draw_mixed(&mut renderer, empty, over, rows(), area);
    for mode in MODES {
        for opacity in [1.0, 0.5] {
            let state = SharedQuadState {
                opacity,
                ..blended(mode)
            };
            let copy = draw_mixed(&mut renderer, columns(), state, rows(), area);
            for (x, y) in (0..side).flat_map(|y| (0..side).map(move |x| (x, y))) {
                let (b, s) = (px(&backdrop, x, y), px(&source, x, y));
                let wanted = combined(mode, b, s, f64::from(opacity));
                let got = px(&copy, x, y);
                assert!(
                    got.iter().zip(wanted).all(|(a, b)| a.abs_diff(b) <= 1),
                    "{mode:?} of {s:?} at {opacity} on {b:?}: {got:?}, not {wanted:?}"
                );
            }
        }
    }
    renderer.shutdown();
}

/// Backdrop columns of 2 pixels, each of another color.
fn stripes(area: RectF) -> Vec<DrawQuad> {
    (0..(area.width / 2.0) as u8)
        .map(|i| {
            let x = area.x + 2.0 * f32::from(i);
            let color = Color::rgb(i * 10, 255 - i * 10, 60);
            solid(color, RectF::new(x, area.y, 2.0, area.height))
        })
        .collect()
}

/// A quad is mixed with what is under each of its pixels, wherever it is in
/// its target and wherever that starts, turned and cut too; past it, what
/// was there stays. Only as much as is seen of it is copied.
#[test]
fn a_mixed_quad_is_mixed_with_what_is_under_it() {
    let _gpu = gpu();
    let size = Size::new(40, 40);
    let mut renderer = WgpuRenderer::offscreen(size, GpuSharedImages::new()).unwrap();
    // The group starts at (4, 6): its texture's (0, 0).
    let area = RectF::new(4.0, 6.0, 32.0, 28.0);
    let own = RectF::new(0.0, 0.0, 8.0, 12.0);
    let white = || {
        let states = vec![SharedQuadState::default()];
        render_pass(2, own, states, vec![solid(Color::WHITE, own)])
    };
    // White's difference from a color is its inverse.
    let inverted = |[r, g, b, a]: [u8; 4]| [255 - r, 255 - g, 255 - b, a];
    let under = |x: u32| {
        let i = ((x - 4) / 2) as u8;
        [i * 10, 255 - i * 10, 60, 255]
    };
    let mut check = |state: SharedQuadState, at: RectF, copied: Option<Size>| {
        renderer.filter_textures = FilterTextures::default();
        let copy = draw_mixed(&mut renderer, white(), state, stripes(area), area);
        for (x, y) in (6..34).flat_map(|y| (4..36).map(move |x| (x, y))) {
            let (cx, cy) = (x as f32 + 0.5, y as f32 + 0.5);
            let is_in = cx > at.x && cx < at.right() && cy > at.y && cy < at.bottom();
            let wanted = if is_in { inverted(under(x)) } else { under(x) };
            assert_within_1(px(&copy, x, y), wanted);
        }
        assert_eq!(px(&copy, 1, 1), CLEAR);
        assert_eq!(renderer.filter_textures.sizes(), Vec::from_iter(copied));
    };
    let mode = blended(BlendMode::Difference);
    let to = |x: f64, y: f64| SharedQuadState {
        quad_to_target_transform: Transform::translate(x, y),
        ..mode
    };
    // A pixel more each way, for its edges.
    let around = Some(Size::new(10, 14));
    check(to(10.0, 14.0), RectF::new(10.0, 14.0, 8.0, 12.0), around);
    // Turned a quarter around its corner.
    let turned = SharedQuadState {
        quad_to_target_transform: Transform::translate(24.0, 10.0).then(&Transform::rotate(90.0)),
        ..mode
    };
    check(
        turned,
        RectF::new(12.0, 10.0, 12.0, 8.0),
        Some(Size::new(14, 10)),
    );
    // Cut to a clip.
    let cut = SharedQuadState {
        clip_rect: Some(RectF::new(12.0, 16.0, 3.0, 4.0)),
        ..to(10.0, 14.0)
    };
    check(cut, RectF::new(12.0, 16.0, 3.0, 4.0), Some(Size::new(3, 4)));
    // Half out of the group.
    check(
        to(32.0, 0.0),
        RectF::new(32.0, 0.0, 8.0, 12.0),
        Some(Size::new(5, 7)),
    );
    // None of it seen, none copied.
    check(to(60.0, 14.0), RectF::default(), None);
    // The GPU does it itself: `plus-lighter` of white is white.
    renderer.filter_textures = FilterTextures::default();
    for mode in [BlendMode::Plus, BlendMode::Screen] {
        let state = SharedQuadState {
            quad_to_target_transform: Transform::translate(10.0, 14.0),
            ..blended(mode)
        };
        let copy = draw_mixed(&mut renderer, white(), state, stripes(area), area);
        assert_eq!(px(&copy, 12, 16), [255; 4]);
        assert_eq!(px(&copy, 8, 16), under(8));
        assert_eq!(renderer.filter_textures.made, 0);
    }
    renderer.shutdown();
}

/// What is drawn after a mixed quad is over it, and one mixed after it is
/// with what it came to. Two of a size are drawn from one texture.
#[test]
fn mixed_quads_are_drawn_in_order() {
    let _gpu = gpu();
    let size = Size::new(16, 16);
    let mut renderer = WgpuRenderer::offscreen(size, GpuSharedImages::new()).unwrap();
    let area = RectF::new(0.0, 0.0, 16.0, 16.0);
    let own = RectF::new(4.0, 4.0, 8.0, 8.0);
    let plain = || vec![SharedQuadState::default()];
    let white = render_pass(2, own, plain(), vec![solid(Color::WHITE, own)]);
    let states = vec![SharedQuadState::default(), blended(BlendMode::Difference)];
    let quads = vec![
        solid(BLUE, RectF::new(4.0, 8.0, 8.0, 2.0)),
        draws(2, own, 1),
        solid(GREEN, RectF::new(4.0, 6.0, 8.0, 2.0)),
        draws(2, own, 1),
        solid(RED, area),
    ];
    let group = render_pass(3, area, states, quads);
    let root = render_pass(1, area, plain(), vec![draws(3, area, 0)]);
    let copy = draw_passes(&mut renderer, size, vec![white, group, root]);
    // Inverted twice.
    assert_eq!(px(&copy, 8, 5), [255, 0, 0, 255]);
    // Green over the first, inverted by the second.
    assert_eq!(px(&copy, 8, 7), [255, 0, 255, 255]);
    assert_eq!(px(&copy, 8, 9), [0, 0, 255, 255]);
    assert_eq!(px(&copy, 2, 2), [255, 0, 0, 255]);
    assert_eq!(renderer.filter_textures.made, 1);
    renderer.shutdown();
}

/// A pass's filters come before it is mixed: its color matrix, a blur; and
/// its rounded clip cuts what is mixed.
#[test]
fn what_is_mixed_is_filtered_first_and_cut() {
    let _gpu = gpu();
    let size = Size::new(24, 24);
    let mut renderer = WgpuRenderer::offscreen(size, GpuSharedImages::new()).unwrap();
    let area = RectF::new(0.0, 0.0, 24.0, 24.0);
    let own = RectF::new(4.0, 4.0, 16.0, 16.0);
    let filtered = |filters: Vec<FilterOperation>| {
        let states = vec![SharedQuadState::default()];
        let mut pass = render_pass(2, own, states, vec![solid(Color::BLACK, own)]);
        pass.filters = filters;
        pass
    };
    let blur = FilterOperation::Blur {
        sigma: Vector2dF::new(1.0, 1.0),
    };
    let state = SharedQuadState {
        rounded_clip: Some(RRectF {
            rect: own,
            radii: [SizeF::new(8.0, 8.0); 4],
        }),
        ..blended(BlendMode::Difference)
    };
    for filters in [vec![invert_filter()], vec![blur, invert_filter()]] {
        let copy = draw_mixed(
            &mut renderer,
            filtered(filters),
            state,
            vec![solid(RED, area)],
            area,
        );
        // Black made white, which inverts the red.
        assert_within_1(px(&copy, 12, 12), [0, 255, 255, 255]);
        assert_eq!(px(&copy, 5, 5), [255, 0, 0, 255]);
        assert_eq!(px(&copy, 2, 12), [255, 0, 0, 255]);
    }
    renderer.shutdown();
}

/// A pass with a `backdrop-filter` is mixed whole: its backdrop, filtered,
/// under what it drew.
#[test]
fn a_filtered_backdrop_is_mixed_with_what_is_over_it() {
    let _gpu = gpu();
    let size = Size::new(16, 16);
    let mut renderer = WgpuRenderer::offscreen(size, GpuSharedImages::new()).unwrap();
    let area = RectF::new(0.0, 0.0, 16.0, 16.0);
    let own = RectF::new(4.0, 4.0, 8.0, 8.0);
    let glass = |alone: bool| {
        let quads = if alone {
            vec![]
        } else {
            vec![solid(BLUE, RectF::new(4.0, 4.0, 4.0, 8.0))]
        };
        let mut pass = render_pass(2, own, vec![SharedQuadState::default()], quads);
        pass.backdrop_filters = vec![invert_filter()];
        pass.backdrop_filter_bounds = Some(RRectF::from_rect(own));
        pass
    };
    let gray = Color::rgb(200, 100, 0);
    for (mode, over_blue, over_glass) in [
        // Gray's inverse is (55, 155, 255).
        (BlendMode::Multiply, [0, 0, 0, 255], [43, 61, 0, 255]),
        (
            BlendMode::Screen,
            [200, 100, 255, 255],
            [212, 194, 255, 255],
        ),
    ] {
        for alone in [false, true] {
            let copy = draw_mixed(
                &mut renderer,
                glass(alone),
                blended(mode),
                vec![solid(gray, area)],
                area,
            );
            let left = if alone { over_glass } else { over_blue };
            assert_within_1(px(&copy, 6, 8), left);
            assert_within_1(px(&copy, 10, 8), over_glass);
            assert_eq!(px(&copy, 2, 8), [200, 100, 0, 255]);
        }
    }
    renderer.shutdown();
}

/// Two planes of a 3D context that cross are cut where they do, and each
/// part is mixed with what is behind it.
#[test]
fn planes_that_cross_are_mixed_with_what_is_behind_them() {
    let _gpu = gpu();
    let size = Size::new(96, 96);
    let mut renderer = WgpuRenderer::offscreen(size, GpuSharedImages::new()).unwrap();
    let area = RectF::new(0.0, 0.0, 96.0, 96.0);
    let rect = RectF::new(-30.0, -20.0, 60.0, 40.0);
    let tilted = |degrees: f64, blend_mode: BlendMode| SharedQuadState {
        quad_to_target_transform: Transform::translate(48.0, 48.0)
            .then(&Transform::perspective(300.0))
            .then(&Transform::rotate_y(degrees)),
        sorting_context_id: 1,
        blend_mode,
        ..SharedQuadState::default()
    };
    let plain = || vec![SharedQuadState::default()];
    let white = render_pass(2, rect, plain(), vec![solid(Color::WHITE, rect)]);
    // Front to back in paint order: the white one, mixed; blue; red.
    let states = vec![
        SharedQuadState::default(),
        tilted(45.0, BlendMode::Difference),
        tilted(-45.0, BlendMode::SrcOver),
    ];
    let blue = DrawQuad {
        shared_quad_state: 2,
        ..solid(BLUE, rect)
    };
    let quads = vec![draws(2, rect, 1), blue, solid(RED, area)];
    let group = render_pass(3, area, states, quads);
    let root = render_pass(1, area, plain(), vec![draws(3, area, 0)]);
    let copy = draw_passes(&mut renderer, size, vec![white, group, root]);
    // On the left the white one is nearer: blue inverted.
    assert_within_1(px(&copy, 34, 48), [255, 255, 0, 255]);
    // On the right it is behind.
    assert_within_1(px(&copy, 62, 48), [0, 0, 255, 255]);
    assert_eq!(px(&copy, 48, 8), [255, 0, 0, 255]);
    renderer.shutdown();
}

/// None is drawn in the root pass: no frame Viz takes has one, whose colors
/// would tell of what is there.
#[test]
fn nothing_is_mixed_in_the_root() {
    let _gpu = gpu();
    let size = Size::new(8, 8);
    let mut renderer = WgpuRenderer::offscreen(size, GpuSharedImages::new()).unwrap();
    let area = RectF::new(0.0, 0.0, 8.0, 8.0);
    let plain = || vec![SharedQuadState::default()];
    for mode in MODES {
        let states = || vec![SharedQuadState::default(), blended(mode)];
        let white = render_pass(2, area, plain(), vec![solid(Color::WHITE, area)]);
        let root = render_pass(1, area, states(), vec![draws(2, area, 1), solid(RED, area)]);
        let copy = draw_passes(&mut renderer, size, vec![white, root]);
        assert_eq!(px(&copy, 4, 4), [255, 0, 0, 255], "{mode:?}");
        // Nor copied for it: a window's texture may not be copied from.
        assert_eq!(renderer.filter_textures.sizes(), []);
    }
    renderer.shutdown();
}
