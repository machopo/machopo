//! Drawing videos' pictures: what the GPU makes of their planes, against
//! the same worked out here, and against tiles of the same colors wherever
//! a tile can be. A sample is a byte and U and V weigh up to 2.1 of one, so
//! colors are compared within 2.

use protocol::webgl::VideoConversion;

use super::*;

pub(crate) mod decoded;

const STREAM: VideoStreamId = VideoStreamId(5);
const WHOLE: RectF = RectF::new(0.0, 0.0, 1.0, 1.0);
pub(crate) const HD: YuvColorSpace = YuvColorSpace {
    matrix: YuvMatrix::Bt709,
    range: YuvRange::Limited,
};
pub(crate) const ALL_COLOR_SPACES: [YuvColorSpace; 4] = [
    HD,
    YuvColorSpace {
        matrix: YuvMatrix::Bt709,
        range: YuvRange::Full,
    },
    YuvColorSpace {
        matrix: YuvMatrix::Bt601,
        range: YuvRange::Limited,
    },
    YuvColorSpace {
        matrix: YuvMatrix::Bt601,
        range: YuvRange::Full,
    },
];

/// A plane's samples, with nothing between the rows.
#[derive(Clone)]
pub(crate) struct Plane {
    pub(crate) size: Size,
    pub(crate) samples: Vec<u8>,
}

impl Plane {
    fn new(size: Size, sample: impl Fn(u32, u32) -> u8) -> Self {
        let samples = (0..size.height)
            .flat_map(|y| (0..size.width).map(move |x| (x, y)))
            .map(|(x, y)| sample(x, y))
            .collect();
        Self { size, samples }
    }

    /// The sample at (`x`, `y`), or the nearest there is.
    fn at(&self, x: i64, y: i64) -> f64 {
        let x = x.clamp(0, i64::from(self.size.width) - 1);
        let y = y.clamp(0, i64::from(self.size.height) - 1);
        f64::from(self.samples[(y * i64::from(self.size.width) + x) as usize])
    }

    /// Between the four samples around (`x`, `y`), a sample being 1 wide
    /// and its middle at a half.
    fn bilinear(&self, x: f64, y: f64) -> f64 {
        let (x, y) = (x - 0.5, y - 0.5);
        let (left, top) = (x.floor(), y.floor());
        let (fx, fy) = (x - left, y - top);
        let (left, top) = (left as i64, top as i64);
        let row = |y| self.at(left, y) * (1.0 - fx) + self.at(left + 1, y) * fx;
        row(top) * (1.0 - fy) + row(top + 1) * fy
    }
}

#[derive(Clone)]
pub(crate) struct Picture {
    pub(crate) planes: [Plane; 3],
    color_space: YuvColorSpace,
}

impl Picture {
    pub(crate) fn size(&self) -> Size {
        self.planes[0].size
    }

    /// Each sample as `of` says for its plane and place.
    fn new(size: Size, color_space: YuvColorSpace, of: impl Fn(usize, u32, u32) -> u8) -> Self {
        let chroma = chroma_size(size);
        let mut plane = 0;
        let planes = [size, chroma, chroma].map(|size| {
            let made = Plane::new(size, |x, y| of(plane, x, y));
            plane += 1;
            made
        });
        Self {
            planes,
            color_space,
        }
    }

    /// All of one color.
    pub(crate) fn solid(size: Size, color_space: YuvColorSpace, yuv: [u8; 3]) -> Self {
        Self::new(size, color_space, |plane, _, _| yuv[plane])
    }

    /// Bars of 16 pixels side by side, of `colors`.
    fn bars(height: u32, color_space: YuvColorSpace, colors: &[[u8; 3]]) -> Self {
        let size = Size::new(16 * colors.len() as u32, height);
        Self::new(size, color_space, |plane, x, _| {
            let width = if plane == 0 { 16 } else { 8 };
            colors[(x / width) as usize][plane]
        })
    }

    /// Samples unlike their neighbors', each plane's its own.
    pub(crate) fn varied(size: Size, color_space: YuvColorSpace, salt: u32) -> Self {
        Self::new(size, color_space, |plane, x, y| {
            let n = x * 37 + y * 59 + (plane as u32) * 83 + salt * 101;
            (60 + n % 130) as u8
        })
    }

    /// Its samples where `layout` has them among `len` bytes, 77 in all the
    /// rest, which no plane of the pictures here is all of.
    fn laid_out(&self, layout: &I420Layout, len: usize) -> Vec<u8> {
        let mut bytes = vec![77; len];
        for ((at, size), plane) in layout.planes(self.size()).into_iter().zip(&self.planes) {
            assert_eq!(size, plane.size);
            let rows = plane.samples.chunks(size.width as usize);
            for (row, samples) in rows.enumerate() {
                let start = at.offset as usize + row * at.stride as usize;
                bytes[start..start + samples.len()].copy_from_slice(samples);
            }
        }
        bytes
    }

    /// The color at (`x`, `y`) of the picture, a pixel being 1 wide.
    pub(crate) fn color_at(&self, x: f64, y: f64) -> [u8; 4] {
        let [y_plane, u_plane, v_plane] = &self.planes;
        let luma = y_plane.bilinear(x, y);
        let (u, v) = (
            u_plane.bilinear(x / 2.0, y / 2.0),
            v_plane.bilinear(x / 2.0, y / 2.0),
        );
        rgb(self.color_space, [luma, u, v])
    }

    /// What it is once it is made RGB so, its first row first.
    pub(crate) fn converted(&self, conversion: &VideoConversion) -> Vec<[u8; 4]> {
        let its = self.size();
        let size = conversion.rotation.turned(its);
        let turn = SizeF::new(size.width as f32, size.height as f32);
        let turn = conversion.rotation.to_fill(turn);
        let mut pixels = vec![[0; 4]; (size.width * size.height) as usize];
        for (x, y) in (0..its.height).flat_map(|y| (0..its.width).map(move |x| (x, y))) {
            let from = PointF::new(x as f32 + 0.5, y as f32 + 0.5);
            let to = turn.map_point_2d(from).unwrap();
            let (column, row) = (to.x as u32, to.y as u32);
            let row = if conversion.is_flipped {
                size.height - 1 - row
            } else {
                row
            };
            let color = self.color_at(f64::from(from.x), f64::from(from.y));
            pixels[(row * size.width + column) as usize] = color;
        }
        assert!(pixels.iter().all(|pixel| pixel[3] == 255));
        pixels
    }
}

/// The equations of BT.601 and BT.709, as they are written there.
fn rgb(color_space: YuvColorSpace, [y, cb, cr]: [f64; 3]) -> [u8; 4] {
    let (y, cb, cr) = match color_space.range {
        YuvRange::Limited => (
            (y - 16.0) / 219.0,
            (cb - 128.0) / 224.0,
            (cr - 128.0) / 224.0,
        ),
        YuvRange::Full => (y / 255.0, (cb - 128.0) / 255.0, (cr - 128.0) / 255.0),
    };
    let (kr, kb) = match color_space.matrix {
        YuvMatrix::Bt601 => (0.299, 0.114),
        YuvMatrix::Bt709 => (0.2126, 0.0722),
    };
    let r = y + 2.0 * (1.0 - kr) * cr;
    let b = y + 2.0 * (1.0 - kb) * cb;
    let g = (y - kr * r - kb * b) / (1.0 - kr - kb);
    let byte = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    [byte(r), byte(g), byte(b), 255]
}

#[track_caller]
pub(crate) fn assert_within(
    most: u8,
    actual: [u8; 4],
    expected: [u8; 4],
    what: impl std::fmt::Debug,
) {
    assert!(
        actual
            .iter()
            .zip(expected)
            .all(|(a, e)| a.abs_diff(e) <= most),
        "{what:?}: {actual:?} is not within {most} of {expected:?}"
    );
}

fn video(rect: RectF, uv_rect: RectF) -> DrawQuad {
    video_of(STREAM, rect, uv_rect)
}

fn video_of(stream: VideoStreamId, rect: RectF, uv_rect: RectF) -> DrawQuad {
    DrawQuad {
        rect,
        shared_quad_state: 0,
        material: Material::Video { stream, uv_rect },
    }
}

fn area(size: Size) -> RectF {
    RectF::new(0.0, 0.0, size.width as f32, size.height as f32)
}

/// `picture` as `mailbox`, laid out as a client does.
fn create(display: &mut Display<WgpuRenderer>, mailbox: Mailbox, picture: &Picture) {
    let (layout, len) = I420Layout::for_size(picture.size(), picture.color_space).unwrap();
    let bytes = picture.laid_out(&layout, len);
    let pixels = Pixels::from(&bytes).in_format(SharedImageFormat::I420(layout));
    let told = display.create_shared_image(SINK, mailbox, picture.size(), pixels);
    assert_eq!(told, crate::TellClient::Nothing);
    display.flush_shared_images();
}

/// `stream` shows `image` from now on, or is gone.
fn show(display: &mut Display<WgpuRenderer>, stream: VideoStreamId, image: Option<Mailbox>) {
    match image {
        Some(image) => show_in(display, SINK, stream, image),
        None => {
            display.remove_video(SINK, stream);
            display.tick_videos();
        }
    }
}

fn show_in(
    display: &mut Display<WgpuRenderer>,
    sink: FrameSinkId,
    stream: VideoStreamId,
    image: Mailbox,
) {
    let next = VideoFrame {
        image,
        show_at: ipc::TimeTicks::now(),
    };
    let told = display.set_video_frames(sink, stream, &[next]);
    assert_eq!(told, crate::TellClient::Nothing);
    display.tick_videos();
}

fn submit(display: &mut Display<WgpuRenderer>, frame: CompositorFrame) {
    display.submit_compositor_frame(SINK, LocalSurfaceId::default(), frame);
}

/// `quads` over all of `size`, of `picture` shown by [`STREAM`].
fn drawn(size: Size, picture: &Picture, quads: Vec<DrawQuad>) -> CopyOutputResult {
    let mut display = display(size);
    create(&mut display, Mailbox(1), picture);
    show(&mut display, STREAM, Some(Mailbox(1)));
    submit(&mut display, frame(size, SharedQuadState::default(), quads));
    draw(&mut display)
}

/// Color bars' samples are the colors their color space has them stand
/// for, those that are no color of RGB the nearest one that is.
#[test]
fn a_videos_samples_are_the_colors_of_its_color_space() {
    let _gpu = gpu();
    let bars = [
        [235, 128, 128],
        [16, 128, 128],
        [81, 90, 240],
        [145, 54, 34],
        [41, 240, 110],
        [128, 128, 128],
        [255, 0, 255],
        [0, 255, 0],
    ];
    for color_space in ALL_COLOR_SPACES {
        let picture = Picture::bars(4, color_space, &bars);
        let size = picture.size();
        let copy = drawn(size, &picture, vec![video(area(size), WHOLE)]);
        for (bar, yuv) in bars.into_iter().enumerate() {
            let x = 16 * bar as u32 + 8;
            let expected = rgb(color_space, yuv.map(f64::from));
            assert_within(2, px(&copy, x, 2), expected, (color_space, bar));
        }
    }
    // The nearest color there is before anything is done with it: half of
    // one past white isn't more than half of white.
    let picture = Picture::bars(4, HD, &bars);
    let size = picture.size();
    let mut display = display(size);
    create(&mut display, Mailbox(1), &picture);
    show(&mut display, STREAM, Some(Mailbox(1)));
    let half = SharedQuadState {
        opacity: 0.5,
        ..Default::default()
    };
    let mut over_black = frame(size, half, vec![video(area(size), WHOLE)]);
    over_black.metadata.root_background_color = Color::rgb(0, 0, 0);
    submit(&mut display, over_black);
    let copy = draw(&mut display);
    for (bar, yuv) in bars.into_iter().enumerate() {
        let x = 16 * bar as u32 + 8;
        let [r, g, b, _] = rgb(HD, yuv.map(f64::from));
        assert_within(2, px(&copy, x, 2), [r / 2, g / 2, b / 2, 255], bar);
    }
    // Written out for one, so that not everything is worked out here: high
    // definition's red, green and blue.
    let picture = Picture::bars(4, HD, &[[63, 102, 240], [173, 42, 26], [32, 240, 118]]);
    let size = picture.size();
    let copy = drawn(size, &picture, vec![video(area(size), WHOLE)]);
    assert_within(2, px(&copy, 8, 2), [255, 0, 0, 255], "red");
    assert_within(2, px(&copy, 24, 2), [0, 255, 0, 255], "green");
    assert_within(2, px(&copy, 40, 2), [0, 0, 255, 255], "blue");
}

/// Every pixel is its own sample of Y, and between those of U and V around
/// it, wherever the planes are among the bytes, whatever their rows' length
/// is to the 256 bytes the GPU copies rows at, in a picture of odd sides
/// too; from memory shared with whoever wrote it and from the process's
/// own; on textures made for them and on those of a picture let go. What
/// is between the rows, and after them, shows nowhere.
#[test]
fn a_pictures_planes_are_what_is_drawn() {
    let _gpu = gpu();
    let plane = |offset, stride| PlaneLayout { offset, stride };
    for size in [
        Size::new(1, 1),
        Size::new(2, 2),
        Size::new(5, 3),
        Size::new(7, 4),
        Size::new(256, 3),
        Size::new(259, 5),
        Size::new(514, 2),
    ] {
        let chroma = chroma_size(size);
        let (ours, ours_len) = I420Layout::for_size(size, HD).unwrap();
        // V first, then Y, then U, each row 3 bytes past the one before's
        // end, and starting where no row of a texture's does.
        let v = plane(1, chroma.width + 3);
        let y = plane(v.offset + v.stride * chroma.height, size.width + 3);
        let u = plane(y.offset + y.stride * size.height + 5, chroma.width + 3);
        let theirs = I420Layout {
            y,
            u,
            v,
            color_space: HD,
        };
        let theirs_len = (u.offset + u.stride * chroma.height) as usize;
        let packed_y = plane(0, size.width);
        let packed_u = plane(size.width * size.height, chroma.width);
        let packed_v = plane(packed_u.offset + chroma.width * chroma.height, chroma.width);
        let packed = I420Layout {
            y: packed_y,
            u: packed_u,
            v: packed_v,
            color_space: HD,
        };
        let packed_len = (packed_v.offset + chroma.width * chroma.height) as usize;

        let mut display = display(size);
        submit(
            &mut display,
            frame(
                size,
                SharedQuadState::default(),
                vec![video(area(size), WHOLE)],
            ),
        );
        let mut salt = 0;
        for (layout, len) in [
            (ours, ours_len),
            // As a region is, longer than what is in it.
            (ours, ours_len + 1000),
            // Ending with its last sample, not its last row's padding.
            (ours, ours_len - (ours.v.stride - chroma.width) as usize),
            (theirs, theirs_len),
            (packed, packed_len),
        ] {
            for in_shared_memory in [false, true] {
                salt += 1;
                let picture = Picture::varied(size, HD, salt);
                let bytes = picture.laid_out(&layout, len);
                let shared = ipc::local::shared_buffer(&bytes).unwrap();
                let pixels = if in_shared_memory {
                    Pixels::from(&shared)
                } else {
                    Pixels::from(&bytes)
                };
                let mailbox = Mailbox(u64::from(salt));
                let pixels = pixels.in_format(SharedImageFormat::I420(layout));
                display.create_shared_image(SINK, mailbox, size, pixels);
                show(&mut display, STREAM, Some(mailbox));
                let copy = draw(&mut display);
                for y in 0..size.height {
                    for x in 0..size.width {
                        assert_within(
                            2,
                            px(&copy, x, y),
                            picture.color_at(f64::from(x) + 0.5, f64::from(y) + 0.5),
                            (size, layout, in_shared_memory, x, y),
                        );
                    }
                }
                display.destroy_shared_image(SINK, mailbox);
            }
        }
    }
}

/// Drawn larger than it is, a picture is what is between its samples; a
/// part of it is that part alone, with nothing of what is around it mixed
/// in at its edges, also turned over.
#[test]
fn a_part_of_a_picture_is_drawn_alone_and_between_its_samples() {
    let _gpu = gpu();
    // Twice as large. (The gentler the slopes, the less the GPU's coarse
    // weights show.) What is between two samples is a whole byte's on some
    // (llvmpipe): each of Y, U and V may be one off, which is as much as 3.3
    // of a color's 255.
    let size = Size::new(11, 6);
    let picture = Picture::new(size, HD, |plane, x, y| {
        (90 + 6 * x + 5 * y + 20 * plane as u32) as u8
    });
    let twice = Size::new(22, 12);
    let copy = drawn(twice, &picture, vec![video(area(twice), WHOLE)]);
    for y in 0..twice.height {
        for x in 0..twice.width {
            let expected = picture.color_at((f64::from(x) + 0.5) / 2.0, (f64::from(y) + 0.5) / 2.0);
            assert_within(4, px(&copy, x, y), expected, (x, y));
        }
    }
    // Four bars; the second and third alone, eight times as large.
    let colors = [
        [235, 128, 128],
        [63, 102, 240],
        [32, 240, 118],
        [16, 128, 128],
    ];
    let bars = Picture::bars(16, HD, &colors);
    let red = rgb(HD, colors[1].map(f64::from));
    let blue = rgb(HD, colors[2].map(f64::from));
    let shown = Size::new(256, 64);
    let edges = [(0, 0), (0, 63), (100, 30), (255, 0), (255, 63)];
    let copy = drawn(
        shown,
        &bars,
        vec![video(area(shown), RectF::new(0.25, 0.25, 0.25, 0.5))],
    );
    for (x, y) in edges {
        assert_within(2, px(&copy, x, y), red, (x, y));
    }
    let copy = drawn(
        shown,
        &bars,
        vec![video(area(shown), RectF::new(0.5, 0.0, 0.25, 1.0))],
    );
    for (x, y) in edges {
        assert_within(2, px(&copy, x, y), blue, (x, y));
    }
    // From its right to its left, both of them.
    let copy = drawn(
        shown,
        &bars,
        vec![video(area(shown), RectF::new(0.75, 1.0, -0.5, -1.0))],
    );
    assert_within(2, px(&copy, 0, 0), blue, "over");
    assert_within(2, px(&copy, 255, 63), red, "over");
    // A part that is no place draws nothing.
    for uv_rect in [
        RectF::new(f32::NAN, 0.0, 1.0, 1.0),
        RectF::new(0.0, 0.0, f32::INFINITY, 1.0),
    ] {
        let copy = drawn(shown, &bars, vec![video(area(shown), uv_rect)]);
        assert_eq!(px(&copy, 100, 30), [255; 4], "{uv_rect:?}");
    }
}

/// A frame that draws `quad` (in the middle of three of its states) in each
/// way a page has one: `quad` is a video's or a tile's.
fn ways(size: Size, quad: Material) -> Vec<(&'static str, CompositorFrame)> {
    let at = RectF::new(8.0, 8.0, 48.0, 32.0);
    let quad = DrawQuad {
        rect: at,
        shared_quad_state: 0,
        material: quad,
    };
    let plain = SharedQuadState::default();
    let about = |t: Transform| {
        Transform::translate(32.0, 24.0)
            .then(&t)
            .then(&Transform::translate(-32.0, -24.0))
    };
    let turned = about(Transform::rotate(23.0));
    let rounded = RRectF {
        rect: at,
        radii: [
            SizeF::new(12.0, 8.0),
            SizeF::new(4.0, 4.0),
            SizeF::new(0.0, 0.0),
            SizeF::new(16.0, 16.0),
        ],
    };
    let states = [
        ("as it is", plain),
        (
            "faded",
            SharedQuadState {
                opacity: 0.4,
                ..plain
            },
        ),
        (
            "clipped",
            SharedQuadState {
                clip_rect: Some(RectF::new(12.0, 0.0, 20.0, 30.0)),
                ..plain
            },
        ),
        (
            "rounded",
            SharedQuadState {
                rounded_clip: Some(rounded),
                ..plain
            },
        ),
        (
            "turned, its edges smooth",
            SharedQuadState {
                quad_to_target_transform: turned,
                quad_layer_rect: Some(at),
                ..plain
            },
        ),
        (
            "scaled",
            SharedQuadState {
                quad_to_target_transform: about(Transform::scale(0.7, 1.3)),
                quad_layer_rect: Some(at),
                ..plain
            },
        ),
        (
            "in a 3D context",
            SharedQuadState {
                quad_to_target_transform: turned,
                quad_layer_rect: Some(at),
                sorting_context_id: 1,
                ..plain
            },
        ),
    ];
    let mut ways: Vec<_> = states
        .into_iter()
        .map(|(way, sqs)| (way, frame(size, sqs, vec![quad])))
        .collect();

    let in_a_pass = |filters: Vec<FilterOperation>, quads: Vec<DrawQuad>, backdrop| {
        let mut f = frame(
            size,
            plain,
            vec![DrawQuad {
                rect: area(size),
                shared_quad_state: 0,
                material: Material::RenderPass {
                    render_pass_id: RenderPassId(2),
                },
            }],
        );
        let mask = SharedQuadState {
            blend_mode: BlendMode::DstIn,
            ..plain
        };
        f.render_pass_list.insert(
            0,
            CompositorRenderPass {
                filters,
                backdrop_filters: backdrop,
                backdrop_filter_bounds: Some(RRectF {
                    rect: area(size),
                    radii: [SizeF::default(); 4],
                }),
                backdrop_mask: None,
                id: RenderPassId(2),
                output_rect: area(size),
                damage_rect: area(size),
                shared_quad_state_list: vec![plain, mask],
                quad_list: quads,
            },
        );
        f
    };
    let blur = FilterOperation::Blur {
        sigma: Vector2dF::new(2.0, 2.0),
    };
    let mut invert = [0.0; 20];
    for channel in 0..3 {
        invert[channel * 5 + channel] = -1.0;
        invert[channel * 5 + 4] = 1.0;
    }
    invert[18] = 1.0;
    ways.push(("blurred", in_a_pass(vec![blur], vec![quad], Vec::new())));
    ways.push((
        "inverted",
        in_a_pass(
            vec![FilterOperation::ColorMatrix(invert)],
            vec![quad],
            Vec::new(),
        ),
    ));
    // A mask of half of it, half as opaque, in front.
    let mask = DrawQuad {
        rect: RectF::new(0.0, 0.0, 40.0, 48.0),
        shared_quad_state: 1,
        material: Material::SolidColor {
            color: Color::rgba(0, 0, 0, 128),
        },
    };
    ways.push((
        "masked",
        in_a_pass(Vec::new(), vec![mask, quad], Vec::new()),
    ));
    // It is the mask: what is behind it stays where it is.
    let masking = DrawQuad {
        shared_quad_state: 1,
        ..quad
    };
    let behind = solid(Color::rgb(0, 0, 255), area(size));
    ways.push((
        "a mask",
        in_a_pass(Vec::new(), vec![masking, behind], Vec::new()),
    ));
    // Seen through a pass in front of it that blurs what is behind.
    let mut seen_through = in_a_pass(Vec::new(), Vec::new(), vec![blur]);
    seen_through.render_pass_list[1].quad_list.push(quad);
    ways.push(("behind a backdrop filter", seen_through));
    ways
}

/// However a page has a video, it is composited as a tile of the same
/// color there is: clipped, rounded, faded, turned, scaled, in a pass with
/// filters or a mask, and in another page's frame.
#[test]
fn a_video_is_composited_as_a_tile_is() {
    let _gpu = gpu();
    let size = Size::new(64, 48);
    // A picture of one color, and a tile of that one.
    let yuv = [120, 90, 190];
    let color = rgb(HD, yuv.map(f64::from));
    let picture = Picture::solid(Size::new(33, 21), HD, yuv);
    let tile_size = Size::new(48, 32);
    let tile = TransferableResource {
        id: ResourceId(7),
        size: tile_size,
        format: ResourceFormat::Rgba8Premul,
        shared_image: SharedImage::from_mailbox(Mailbox(2)),
    };
    let texture = Material::Texture {
        resource_id: ResourceId(7),
        tex_coord_rect: area(tile_size),
        nearest_neighbor: false,
    };
    let stream = Material::Video {
        stream: STREAM,
        uv_rect: WHOLE,
    };
    let mut display = display(size);
    // Copied to the GPU, and as its decoder leaves it there.
    create(&mut display, Mailbox(1), &picture);
    let mut images = decoded::create_each(&mut display, 10, &picture);
    images.push(Mailbox(1));
    display.create_shared_image(SINK, Mailbox(2), tile_size, &color.repeat(48 * 32));
    let shown = |display: &mut Display<WgpuRenderer>, frame: CompositorFrame, what: &str| {
        submit(display, frame);
        let copy = draw(display);
        assert!(
            copy.pixels.chunks(4).any(|pixel| pixel != [255; 4]),
            "{what}: something is drawn"
        );
        copy
    };
    let same = |video: &CopyOutputResult, tile: &CopyOutputResult, what: (&str, Mailbox)| {
        for y in 0..size.height {
            for x in 0..size.width {
                assert_within(2, px(video, x, y), px(tile, x, y), (what, x, y));
            }
        }
    };
    let as_tiles = ways(size, texture).into_iter().map(|(way, mut frame)| {
        frame.resource_list.push(tile.clone());
        (way, frame)
    });
    for ((way, video), (_, tile)) in ways(size, stream).into_iter().zip(as_tiles) {
        assert_eq!(video.check(false), Ok(()), "{way}");
        assert_eq!(tile.check(false), Ok(()), "{way}");
        let tile = shown(&mut display, tile, way);
        for &image in &images {
            show(&mut display, STREAM, Some(image));
            let video = shown(&mut display, video.clone(), way);
            same(&video, &tile, (way, image));
            assert!(
                way != "as it is" || px(&video, 32, 24) != [255; 4],
                "the video is where it is"
            );
            // Where it isn't, the page.
            if way == "as it is" {
                assert_eq!(px(&video, 7, 24), [255; 4]);
                assert_eq!(px(&video, 56, 24), [255; 4]);
            }
        }
    }
}

/// A frame's quads each draw what they are of, whatever was drawn before
/// them: two videos of pictures in different color spaces, one of them
/// twice, among tiles, solid colors and a pass with a color matrix.
#[test]
fn videos_among_other_quads_draw_what_each_is_of() {
    let _gpu = gpu();
    let size = Size::new(56, 8);
    let other = VideoStreamId(6);
    let full = YuvColorSpace {
        matrix: YuvMatrix::Bt601,
        range: YuvRange::Full,
    };
    let (one, two) = ([63, 102, 240], [180, 60, 90]);
    let mut display = display(size);
    create(
        &mut display,
        Mailbox(1),
        &Picture::solid(Size::new(4, 4), HD, one),
    );
    create(
        &mut display,
        Mailbox(2),
        &Picture::solid(Size::new(9, 5), full, two),
    );
    show(&mut display, STREAM, Some(Mailbox(1)));
    show(&mut display, other, Some(Mailbox(2)));
    display.create_shared_image(
        SINK,
        Mailbox(3),
        Size::new(8, 8),
        &[10, 200, 30, 255].repeat(64),
    );
    let column = |at: usize| RectF::new(8.0 * at as f32, 0.0, 8.0, 8.0);
    // Red and blue changed over.
    let mut swap = [0.0; 20];
    for (row, from) in [(0, 2), (1, 1), (2, 0), (3, 3)] {
        swap[row * 5 + from] = 1.0;
    }
    let inner = CompositorRenderPass {
        filters: vec![FilterOperation::ColorMatrix(swap)],
        backdrop_filters: Vec::new(),
        backdrop_filter_bounds: None,
        backdrop_mask: None,
        id: RenderPassId(2),
        output_rect: column(0),
        damage_rect: column(0),
        shared_quad_state_list: vec![SharedQuadState::default()],
        quad_list: vec![solid(Color::rgb(250, 100, 5), column(0))],
    };
    let pass = SharedQuadState {
        quad_to_target_transform: Transform::translate(16.0, 0.0),
        ..Default::default()
    };
    let mut f = frame(
        size,
        SharedQuadState::default(),
        vec![
            video(column(0), WHOLE),
            solid(Color::rgb(1, 2, 3), column(1)),
            DrawQuad {
                rect: column(0),
                shared_quad_state: 1,
                material: Material::RenderPass {
                    render_pass_id: RenderPassId(2),
                },
            },
            video_of(other, column(3), WHOLE),
            DrawQuad {
                rect: column(4),
                shared_quad_state: 0,
                material: Material::Texture {
                    resource_id: ResourceId(7),
                    tex_coord_rect: column(0),
                    nearest_neighbor: true,
                },
            },
            video(column(5), WHOLE),
            video_of(VideoStreamId(7), column(6), WHOLE),
        ],
    );
    f.render_pass_list[0].shared_quad_state_list.push(pass);
    f.render_pass_list.insert(0, inner);
    f.resource_list.push(TransferableResource {
        id: ResourceId(7),
        size: Size::new(8, 8),
        format: ResourceFormat::Rgba8Premul,
        shared_image: SharedImage::from_mailbox(Mailbox(3)),
    });
    assert_eq!(f.check(false), Ok(()));
    submit(&mut display, f);
    let copy = draw(&mut display);
    let at = |column: u32| px(&copy, column * 8 + 4, 4);
    let first = rgb(HD, one.map(f64::from));
    assert_within(2, at(0), first, "a video");
    assert_eq!(at(1), [1, 2, 3, 255]);
    assert_within(1, at(2), [5, 100, 250, 255], "a pass");
    assert_within(2, at(3), rgb(full, two.map(f64::from)), "another video");
    assert_eq!(at(4), [10, 200, 30, 255]);
    assert_within(2, at(5), first, "the first video again");
    assert_eq!(at(6), [255; 4], "one with no picture");
}

/// A video shows each picture its client says, with no new frame of the
/// page's; nothing before the first, once it says so, and of one it made
/// no more. A picture is only a video's, and a tile only a frame's.
#[test]
fn a_video_shows_the_picture_its_client_says_with_no_new_frame() {
    let _gpu = gpu();
    let size = Size::new(8, 8);
    let mut display = display(size);
    let colors = [[63, 102, 240], [173, 42, 26], [32, 240, 118]];
    let [red, green, blue] = colors.map(|yuv| rgb(HD, yuv.map(f64::from)));
    // Of different sizes: each fills the video's place.
    let sizes = [Size::new(8, 8), Size::new(3, 5), Size::new(8, 8)];
    for (at, (yuv, size)) in colors.into_iter().zip(sizes).enumerate() {
        let mailbox = Mailbox(at as u64 + 1);
        create(&mut display, mailbox, &Picture::solid(size, HD, yuv));
    }
    submit(
        &mut display,
        frame(
            size,
            SharedQuadState::default(),
            vec![video(area(size), WHOLE)],
        ),
    );
    assert_eq!(px(&draw(&mut display), 4, 4), [255; 4], "none yet");
    let mut shows = |image, expected: [u8; 4]| {
        assert!(!display.needs_draw());
        show(&mut display, STREAM, image);
        assert!(display.needs_draw());
        let copy = draw(&mut display);
        for (x, y) in [(0, 0), (4, 4), (7, 7)] {
            assert_within(2, px(&copy, x, y), expected, (image, x, y));
        }
    };
    shows(Some(Mailbox(1)), red);
    shows(Some(Mailbox(2)), green);
    shows(Some(Mailbox(3)), blue);
    shows(Some(Mailbox(1)), red);
    shows(None, [255; 4]);
    shows(Some(Mailbox(2)), green);
    // Let go while it shows it.
    display.destroy_shared_image(SINK, Mailbox(2));
    display.tick_videos();
    assert!(display.needs_draw());
    assert_eq!(px(&draw(&mut display), 4, 4), [255; 4]);

    // A frame's resource that is a video's picture draws nothing, and a
    // video of a tile shows what it did.
    show(&mut display, STREAM, Some(Mailbox(1)));
    display.create_shared_image(SINK, Mailbox(9), size, &[9; 8 * 8 * 4]);
    show(&mut display, STREAM, Some(Mailbox(9)));
    assert_within(2, px(&draw(&mut display), 4, 4), red, "not the tile");
    let mut f = frame(
        size,
        SharedQuadState::default(),
        vec![DrawQuad {
            rect: area(size),
            shared_quad_state: 0,
            material: Material::Texture {
                resource_id: ResourceId(7),
                tex_coord_rect: area(size),
                nearest_neighbor: true,
            },
        }],
    );
    f.resource_list.push(TransferableResource {
        id: ResourceId(7),
        size,
        format: ResourceFormat::Rgba8Premul,
        shared_image: SharedImage::from_mailbox(Mailbox(1)),
    });
    submit(&mut display, f);
    assert_eq!(px(&draw(&mut display), 4, 4), [255; 4]);
}

/// A picture of a device since lost isn't drawn, nor does anything go
/// wrong, till its client makes one again on the next.
#[test]
fn a_picture_of_a_lost_device_isnt_drawn_till_made_again() {
    let _gpu = gpu();
    let size = Size::new(4, 4);
    let picture = Picture::solid(size, HD, [63, 102, 240]);
    let mut display = display(size);
    create(&mut display, Mailbox(1), &picture);
    show(&mut display, STREAM, Some(Mailbox(1)));
    let page = frame(
        size,
        SharedQuadState::default(),
        vec![video(area(size), WHOLE)],
    );
    submit(&mut display, page);
    let red = [255, 0, 0, 255];
    assert_within(2, px(&draw(&mut display), 1, 1), red, "before");
    display.lose_context();
    assert_eq!(px(&draw(&mut display), 1, 1), [255; 4]);
    create(&mut display, Mailbox(2), &picture);
    show(&mut display, STREAM, Some(Mailbox(2)));
    assert_within(2, px(&draw(&mut display), 1, 1), red, "made again");
}

/// A video in a page's frame, and one of the same number in the page it
/// embeds: each is its own page's, in its place, both where the embedded
/// page is merged and where it is a pass of its own.
#[test]
fn a_video_in_an_embedded_page_is_its_own_pages() {
    const CHILD: FrameSinkId = FrameSinkId {
        client_id: 2,
        sink_id: 1,
    };
    let _gpu = gpu();
    let size = Size::new(16, 8);
    let half = |x| RectF::new(x, 0.0, 8.0, 8.0);
    let mut display = display(size);
    display.add_frame_sink(CHILD, ChildProcessId(2));
    display.register_frame_sink_hierarchy(SINK, CHILD);
    let (outer, inner) = ([63, 102, 240], [32, 240, 118]);
    let picture_size = Size::new(6, 6);
    create(
        &mut display,
        Mailbox(1),
        &Picture::solid(picture_size, HD, outer),
    );
    show(&mut display, STREAM, Some(Mailbox(1)));
    let picture = Picture::solid(picture_size, HD, inner);
    let (layout, len) = I420Layout::for_size(picture_size, HD).unwrap();
    let bytes = picture.laid_out(&layout, len);
    let pixels = Pixels::from(&bytes).in_format(SharedImageFormat::I420(layout));
    display.create_shared_image(CHILD, Mailbox(1), picture_size, pixels);
    show_in(&mut display, CHILD, STREAM, Mailbox(1));
    display.submit_compositor_frame(
        CHILD,
        LocalSurfaceId::default(),
        frame(
            Size::new(8, 8),
            SharedQuadState::default(),
            vec![video(half(0.0), WHOLE)],
        ),
    );
    for opacity in [1.0, 0.5] {
        let embedding = SharedQuadState {
            quad_to_target_transform: Transform::translate(8.0, 0.0),
            opacity,
            ..Default::default()
        };
        let mut page = frame(
            size,
            SharedQuadState::default(),
            vec![
                video(half(0.0), WHOLE),
                DrawQuad {
                    rect: half(0.0),
                    shared_quad_state: 1,
                    material: Material::Surface {
                        surface_range: SurfaceRange::single(SurfaceId {
                            frame_sink_id: CHILD,
                            local_surface_id: LocalSurfaceId::default(),
                        }),
                        default_background_color: Color::rgb(9, 9, 9),
                    },
                },
            ],
        );
        page.render_pass_list[0]
            .shared_quad_state_list
            .push(embedding);
        submit(&mut display, page);
        let copy = draw(&mut display);
        assert_within(2, px(&copy, 4, 4), rgb(HD, outer.map(f64::from)), "its own");
        let inner = rgb(HD, inner.map(f64::from));
        let expected = inner.map(|v| (f32::from(v) * opacity + 255.0 * (1.0 - opacity)) as u8);
        assert_within(3, px(&copy, 12, 4), expected, opacity);
    }
}

/// A picture let go leaves its textures for the next of its size, apart
/// from the tiles', and as many of them stay as of those.
#[test]
fn a_picture_let_go_gives_its_textures_to_the_next_of_its_size() {
    use crate::gpu_context::{POOL_BYTES, TexturePool};
    let _gpu = gpu();
    let size = Size::new(13, 7);
    let images = GpuSharedImages::new();
    let renderer = WgpuRenderer::offscreen(size, images.clone()).unwrap();
    let context = renderer.context.clone();
    let pooled = |size: Size| {
        let videos = context.pool.video_sizes();
        videos.iter().filter(|&&s| s == size).count()
    };
    let make = |size: Size| {
        let picture = Picture::varied(size, HD, 1);
        let (layout, len) = I420Layout::for_size(size, HD).unwrap();
        let bytes = picture.laid_out(&layout, len);
        let pixels = Pixels::from(&bytes).in_format(SharedImageFormat::I420(layout));
        images.create_shared_image(size, pixels).unwrap()
    };
    let before = pooled(size);
    let tiles = context.pool.sizes().len();
    let first = make(size);
    assert_eq!(pooled(size), before);
    drop(first);
    assert_eq!(pooled(size), before + 1);
    drop(make(Size::new(7, 13)));
    assert_eq!(pooled(size), before + 1);
    // One is taken, and another made.
    let two = (make(size), make(size));
    assert_eq!(pooled(size), before);
    drop(two);
    assert_eq!(pooled(size), before + 2);
    assert_eq!(context.pool.sizes().len(), tiles, "apart from the tiles'");

    // The newest, within the same bytes a tile's are: a byte a sample.
    let pool = TexturePool::default();
    let large = Size::new(2048, 2048);
    let kept = POOL_BYTES / (2048 * 2048 * 3 / 2);
    pool.put_video(context.video(Size::new(1, 1)));
    for _ in 0..kept {
        pool.put_video(context.video(large));
    }
    assert_eq!(pool.video_sizes().len(), kept + 1);
    pool.put_video(context.video(large));
    assert_eq!(pool.video_sizes(), vec![large; kept]);
    assert!(pool.take_video(Size::new(1, 1)).is_none());
    assert!(pool.take_video(large).is_some());
    assert_eq!(pool.video_sizes().len(), kept - 1);
    pool.put(context.upload(Size::new(1, 1), &[0; 4]));
    pool.clear();
    assert!(pool.video_sizes().is_empty() && pool.sizes().is_empty());
}

/// Pixels that aren't a picture's of their size make no image: the GPU
/// process checks for itself.
#[test]
fn planes_that_arent_all_there_make_no_picture() {
    let _gpu = gpu();
    let images = GpuSharedImages::new();
    let _renderer = WgpuRenderer::offscreen(Size::new(2, 2), images.clone()).unwrap();
    let size = Size::new(16, 16);
    let (layout, len) = I420Layout::for_size(size, HD).unwrap();
    let last = layout.v.offset + layout.v.stride * 7 + 8;
    let bytes = vec![0; len];
    let made = |size, bytes: &[u8]| {
        let pixels = Pixels::from(bytes).in_format(SharedImageFormat::I420(layout));
        images.create_shared_image(size, pixels).err()
    };
    let not = Some(SharedImageFailure::NoGpu);
    assert_eq!(made(size, &bytes), None);
    assert_eq!(made(size, &bytes[..last as usize]), None, "all there is");
    assert_eq!(made(size, &bytes[..last as usize - 1]), not);
    assert_eq!(made(Size::new(16, 18), &bytes), not);
    assert_eq!(made(Size::new(0, 0), &bytes), not);
    // And they are no tile's.
    let tile = images.create_shared_image(size, &bytes).err();
    assert_eq!(tile, not);
}
