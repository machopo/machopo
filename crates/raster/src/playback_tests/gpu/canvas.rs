//! Canvases' pictures drawn by the GPU, held to those the CPU draws.

use super::*;
use crate::CanvasDrawing;

const SIDE: u32 = 64;
const SIZE: Size = Size::new(SIDE, SIDE);

/// A canvas drawn twice: by the GPU, and by the CPU.
struct Canvas {
    halves: Halves,
    opaque: bool,
    picture: Option<wgpu::Texture>,
    /// The images that the GPU has without being sent them.
    on_gpu: Vec<ImageData>,
    videos: Vec<ImageData>,
    by_cpu: Vec<u8>,
    /// How many batches its pictures were drawn in, and over the one before.
    drawn: usize,
    over: usize,
}

impl Canvas {
    fn new(gpu: &Gpu, limits: &GpuRasterLimits, opaque: bool) -> Self {
        let nothing = [0, 0, 0, if opaque { 255 } else { 0 }];
        Self {
            halves: Halves::new(gpu, limits),
            opaque,
            picture: None,
            on_gpu: Vec::new(),
            videos: Vec::new(),
            by_cpu: nothing.repeat((SIDE * SIDE) as usize),
            drawn: 0,
            over: 0,
        }
    }

    /// Draws `ops`: in as many parts as it takes, if they are too much for one.
    fn draw(&mut self, gpu: &Gpu, ops: &[PaintOp]) -> Result<(), NotRecorded> {
        // Where those parts end that are left to draw, the next last.
        let mut ends = vec![ops.len()];
        let mut start = 0;
        while let Some(&end) = ends.last() {
            let drawing = CanvasDrawing {
                ops,
                part: start..end,
                size: SIZE,
                opaque: self.opaque,
                has_picture: self.picture.is_some(),
                on_gpu: &self.on_gpu,
                videos: &self.videos,
            };
            let recorder = &mut self.halves.recorder;
            match recorder.record_canvas(0, &drawing, &self.halves.cache) {
                Ok(over) => {
                    let picture = self.picture.take();
                    let over: Vec<_> = over
                        .map(|id| (id, picture.as_ref().expect("one it has")))
                        .into_iter()
                        .collect();
                    self.picture = self.halves.play(gpu, &[SIZE], &over).pop();
                    self.drawn += 1;
                    start = end;
                    ends.pop();
                    self.over += over.len();
                }
                Err(NotRecorded::TooLarge) => {
                    ends.push(drawing.middle().ok_or(NotRecorded::TooLarge)?);
                }
                Err(error) => return Err(error),
            }
        }
        let list = list_of(ops.to_vec());
        let Halves { cache, .. } = &self.halves;
        crate::draw_into(&list, cache, SIZE, self.opaque, &mut self.by_cpu);
        Ok(())
    }

    fn pixels(&self, gpu: &Gpu) -> Vec<u8> {
        gpu.pixels(self.picture.as_ref().expect("it is drawn"))
    }

    /// The most that the two differ by.
    fn off(&self, gpu: &Gpu) -> u8 {
        farthest(&self.pixels(gpu), &self.by_cpu)
    }
}

fn filled(x: f32, y: f32, side: f32, color: Color, blend_mode: BlendMode) -> PaintOp {
    PaintOp::DrawRect {
        rect: RectF::new(x, y, side, side),
        flags: PaintFlags {
            blend_mode,
            ..PaintFlags::fill(color)
        },
    }
}

/// What the modes blend with: colors that are opaque, translucent and none.
fn backdrop() -> Vec<PaintOp> {
    let normal = BlendMode::SrcOver;
    vec![
        filled(4.0, 4.0, 30.0, Color::rgb(200, 40, 90), normal),
        filled(20.0, 20.0, 30.5, Color::rgba(20, 180, 60, 120), normal),
        filled(44.0, 2.0, 14.0, Color::rgba(250, 230, 10, 200), normal),
    ]
}

/// As `canvas::context::blended`.
fn by_mode(mut op: PaintOp, mode: BlendMode) -> PaintOp {
    if let PaintOp::DrawRect { flags, .. }
    | PaintOp::DrawPath { flags, .. }
    | PaintOp::DrawImage {
        flags: Some(flags), ..
    } = &mut op
    {
        flags.blend_mode = mode;
    }
    op
}

/// As `canvas::context::composite` records `ops` drawn by `mode`.
fn composited(mode: BlendMode, ops: Vec<PaintOp>, opaque: bool) -> Vec<PaintOp> {
    let ground = if opaque {
        Color::BLACK
    } else {
        Color::TRANSPARENT
    };
    let cover = |color, blend_mode| PaintOp::DrawColor { color, blend_mode };
    let mut recorded = Vec::new();
    match mode {
        BlendMode::SrcIn | BlendMode::SrcOut | BlendMode::DstIn | BlendMode::DstATop => {
            recorded.push(PaintOp::SaveLayer {
                bounds: None,
                flags: LayerFlags {
                    blend_mode: mode,
                    ..LayerFlags::default()
                },
            });
            recorded.extend(ops);
            recorded.push(PaintOp::Restore);
        }
        _ => {
            if mode == BlendMode::Src {
                recorded.push(cover(ground, mode));
            }
            recorded.extend(ops.into_iter().map(|op| by_mode(op, mode)));
        }
    }
    let lowers_alpha = mode.is_destructive() && mode != BlendMode::Clear
        || matches!(
            mode,
            BlendMode::DstOut | BlendMode::SrcATop | BlendMode::Xor
        );
    if opaque && lowers_alpha {
        recorded.push(cover(Color::BLACK, BlendMode::DstOver));
    }
    recorded
}

const MODES: [BlendMode; 27] = [
    BlendMode::Clear,
    BlendMode::Src,
    BlendMode::SrcOver,
    BlendMode::DstOver,
    BlendMode::SrcIn,
    BlendMode::DstIn,
    BlendMode::SrcOut,
    BlendMode::DstOut,
    BlendMode::SrcATop,
    BlendMode::DstATop,
    BlendMode::Xor,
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

/// One of each kind of draw that a canvas has.
fn draws() -> Vec<Vec<PaintOp>> {
    let normal = BlendMode::SrcOver;
    let color = Color::rgba(40, 90, 220, 170);
    let mut round = gfx::Path::new();
    round.move_to(PointF::new(10.0, 32.0));
    round.quad_to(PointF::new(32.0, 0.0), PointF::new(55.0, 32.0));
    round.quad_to(PointF::new(32.0, 64.0), PointF::new(10.0, 32.0));
    round.close();
    vec![
        // Two that meet, the first translucent.
        vec![
            filled(10.0, 10.0, 25.0, color, normal),
            filled(25.0, 25.0, 25.0, Color::rgb(240, 120, 0), normal),
        ],
        // Two that don't.
        vec![
            filled(2.0, 2.0, 20.0, color, normal),
            filled(30.0, 30.0, 20.0, Color::rgb(240, 120, 0), normal),
        ],
        vec![PaintOp::DrawPath {
            path: round,
            flags: PaintFlags::fill(color),
        }],
        vec![PaintOp::DrawImage {
            image: mosaic(),
            src: None,
            dst: RectF::new(12.0, 12.0, 40.0, 24.0),
            filter: FilterQuality::None,
            flags: Some(PaintFlags::fill(Color::rgba(0, 0, 0, 200))),
        }],
        vec![PaintOp::DrawRect {
            rect: RectF::new(8.0, 8.0, 48.0, 48.0),
            flags: PaintFlags {
                shader: Some(std::sync::Arc::new(PaintShader::Gradient(faded()))),
                ..PaintFlags::fill(Color::BLACK)
            },
        }],
    ]
}

/// From an opaque color to one that is nearly nothing.
fn faded() -> GradientShader {
    let stop = |offset, color| compositor_paint::GradientStop { offset, color };
    GradientShader {
        kind: GradientShaderKind::Linear {
            start: PointF::new(10.0, 10.0),
            end: PointF::new(50.0, 40.0),
        },
        stops: vec![
            stop(0.0, Color::rgb(250, 100, 20)),
            stop(1.0, Color::rgba(20, 100, 250, 20)),
        ],
        tile_mode: TileMode::Clamp,
        transform: gfx::Affine::IDENTITY,
        interpolation: ColorInterpolation::Premultiplied,
    }
}

/// By every mode, on a canvas with alpha and without, all of it, in a clip or
/// in one that nothing is seen in, over what is in the recording and what was
/// drawn before.
#[test]
fn a_gpus_canvas_is_blended_as_a_cpus() {
    let gpu = gpu();
    let clip = |x: f32| {
        let mut path = gfx::Path::new();
        path.move_to(PointF::new(x + 6.5, 6.5));
        path.line_to(PointF::new(x + 58.0, 12.0));
        path.line_to(PointF::new(x + 40.0, 56.0));
        path.close();
        PaintOp::ClipPath {
            path,
            anti_alias: true,
        }
    };
    // Beside how each rounds: where coverage is part of `lighter`'s sum, which
    // stops at white, the CPU has it stop before and the GPU (and Skia) after;
    // and by two modes a color is divided by what can be next to nothing, which
    // a layer has in 255ths.
    let most = |mode, kind| match mode {
        BlendMode::Plus => 64,
        BlendMode::ColorDodge | BlendMode::ColorBurn if kind == 3 => 40,
        BlendMode::ColorDodge | BlendMode::ColorBurn => 6,
        _ => 4,
    };
    let mut worst = Vec::new();
    for mode in MODES {
        for opaque in [false, true] {
            for (kind, draw) in draws().into_iter().enumerate() {
                for clipped in [None, Some(0.0), Some(100.0)] {
                    let ops = composited(mode, draw.clone(), opaque);
                    let ops = if let Some(x) = clipped {
                        let mut within = vec![PaintOp::Save, clip(x)];
                        within.extend(ops);
                        within.push(PaintOp::Restore);
                        within
                    } else {
                        ops
                    };
                    // As two recordings, and as one.
                    let mut canvas = Canvas::new(&gpu, &LIMITS, opaque);
                    canvas.draw(&gpu, &backdrop()).unwrap();
                    canvas.draw(&gpu, &ops).unwrap();
                    let mut at_once = Canvas::new(&gpu, &LIMITS, opaque);
                    at_once.draw(&gpu, &[backdrop(), ops].concat()).unwrap();
                    let off = canvas.off(&gpu).max(at_once.off(&gpu));
                    if off > most(mode, kind) {
                        worst.push((off, mode, opaque, kind, clipped));
                    }
                }
            }
        }
    }
    assert!(worst.is_empty(), "{worst:#?}");
}

/// What begins with all of it covered isn't drawn over what was there: the GPU
/// has nothing to read first.
#[test]
fn a_canvas_that_begins_anew_has_nothing_under_it() {
    let gpu = gpu();
    let side = SIDE as f32;
    let all = RectF::new(0.0, 0.0, side, side);
    let red = Color::rgb(255, 0, 0);
    let normal = BlendMode::SrcOver;
    let matrix = |a: f32, b: f32| PaintOp::SetMatrix {
        transform: gfx::Affine([a, b, 0.0, a, 0.0, 0.0]),
    };
    let last = filled(8.0, 8.0, 8.0, Color::rgb(0, 0, 255), normal);
    let with = |op: PaintOp, change: &dyn Fn(&mut PaintFlags)| {
        let PaintOp::DrawRect { rect, mut flags } = op else {
            panic!("{op:?}");
        };
        change(&mut flags);
        PaintOp::DrawRect { rect, flags }
    };
    let covers = filled(0.0, 0.0, side, red, normal);
    let written = |side: u32, x| PaintOp::WritePixels {
        x,
        y: 0,
        size: Size::new(side, side),
        pixels: vec![90; (side * side * 4) as usize].into(),
    };
    let copied = |blend_mode| PaintOp::DrawColor {
        color: Color::TRANSPARENT,
        blend_mode,
    };
    let clear = |rect| PaintOp::ClearRect { rect };
    let clip = PaintOp::ClipRect {
        rect: RectF::new(0.0, 0.0, 20.0, 20.0),
        anti_alias: true,
    };
    let anew = [
        vec![clear(all)],
        vec![clear(RectF::new(-10.0, -1.0, 200.0, 100.0))],
        vec![covers.clone()],
        vec![PaintOp::Save, matrix(2.0, 0.0), clear(all)],
        vec![matrix(2.0, 0.0), clear(RectF::new(0.0, 0.0, 32.0, 32.0))],
        vec![copied(BlendMode::Src)],
        vec![written(SIDE, 0)],
    ];
    let over = [
        vec![clear(RectF::new(0.0, 0.0, side, side - 0.5))],
        vec![clear(RectF::new(0.5, 0.0, side, side))],
        vec![clear(RectF::new(0.0, 0.0, side - 1.0, side))],
        vec![clear(RectF::new(0.0, 1.0, side, side))],
        vec![matrix(0.5, 0.0), clear(all)],
        vec![matrix(1.0, 0.5), clear(RectF::new(0.0, -50.0, 64.0, 200.0))],
        vec![clip, clear(all)],
        vec![with(covers.clone(), &|flags| flags.color.a = 254)],
        vec![with(covers.clone(), &|flags| {
            flags.blend_mode = BlendMode::DstOver;
        })],
        vec![with(covers.clone(), &|flags| {
            flags.style = compositor_paint::PaintStyle::Stroke { width: 1.0 };
        })],
        vec![with(covers, &|flags| {
            flags.shader = Some(std::sync::Arc::new(PaintShader::Empty));
        })],
        vec![copied(BlendMode::DstOver)],
        vec![written(SIDE - 1, 0)],
        vec![written(SIDE, 1)],
        vec![],
    ];
    let all = anew
        .map(|ops| (ops, 0))
        .into_iter()
        .chain(over.map(|ops| (ops, 1)));
    for (mut ops, over) in all {
        ops.push(last.clone());
        for opaque in [false, true] {
            let mut canvas = Canvas::new(&gpu, &LIMITS, opaque);
            canvas.draw(&gpu, &backdrop()).unwrap();
            assert_eq!(canvas.over, 0, "there is none yet");
            // What is cleared on a canvas without alpha is recorded in black.
            let recorded = ops.iter().map(|op| match op {
                PaintOp::ClearRect { rect } if opaque => PaintOp::DrawRect {
                    rect: *rect,
                    flags: PaintFlags::fill(Color::BLACK),
                },
                PaintOp::DrawColor { blend_mode, .. } if opaque => PaintOp::DrawColor {
                    color: Color::BLACK,
                    blend_mode: *blend_mode,
                },
                op => op.clone(),
            });
            canvas.draw(&gpu, &recorded.collect::<Vec<_>>()).unwrap();
            assert_eq!(canvas.over, over, "{ops:?}");
            assert!(canvas.off(&gpu) <= 2, "{ops:?}");
        }
    }
}

/// By these a canvas records what it draws on a layer: what is drawn by one at
/// once is the CPU's, as a tile's is.
#[test]
fn a_draw_that_takes_away_past_itself_is_the_cpus() {
    let gpu = gpu();
    for mode in [
        BlendMode::SrcIn,
        BlendMode::DstIn,
        BlendMode::SrcOut,
        BlendMode::DstATop,
    ] {
        let mut canvas = Canvas::new(&gpu, &LIMITS, false);
        let ops = [filled(3.0, 3.0, 9.0, Color::BLACK, mode)];
        assert_eq!(canvas.draw(&gpu, &ops), Err(NotRecorded::CpuOnly));
    }
}

/// `putImageData`: in place of what is there, whatever the matrix and the clip,
/// which hold for what comes after.
#[test]
fn pixels_are_written_as_they_are() {
    let gpu = gpu();
    let normal = BlendMode::SrcOver;
    let written = |x, y| PaintOp::WritePixels {
        x,
        y,
        size: Size::new(20, 10),
        pixels: (0..200u32)
            .flat_map(|n| {
                let alpha = (n % 5 * 50) as u8;
                [alpha / 2, alpha, 0, alpha]
            })
            .collect::<Vec<_>>()
            .into(),
    };
    let clip = |y, height| PaintOp::ClipRect {
        rect: RectF::new(5.0, y, 30.5, height),
        anti_alias: true,
    };
    let ops = [
        backdrop(),
        vec![
            written(1, 1),
            PaintOp::Save,
            PaintOp::Translate { dx: 3.0, dy: 3.0 },
            clip(4.0, 40.0),
            PaintOp::Save,
            clip(10.0, 20.5),
            filled(0.0, 0.0, 50.0, Color::rgba(0, 0, 255, 90), normal),
            written(20, 24),
            filled(8.0, 18.0, 50.0, Color::rgba(90, 0, 0, 90), normal),
            PaintOp::Restore,
            filled(8.0, 40.0, 50.0, Color::rgba(0, 200, 0, 90), normal),
            PaintOp::Restore,
            // Outside of all that is seen.
            PaintOp::ClipRect {
                rect: RectF::new(100.0, 0.0, 5.0, 5.0),
                anti_alias: true,
            },
            written(40, 50),
        ],
    ]
    .concat();
    for opaque in [false, true] {
        for before in [vec![], backdrop()] {
            let mut canvas = Canvas::new(&gpu, &LIMITS, opaque);
            canvas.draw(&gpu, &before).unwrap();
            canvas.draw(&gpu, &ops).unwrap();
            assert!(canvas.off(&gpu) <= 2);
        }
    }

    // Then it isn't blank, for a clear, as after a color in place of all.
    let green = PaintOp::DrawColor {
        color: Color::rgb(0, 200, 0),
        blend_mode: BlendMode::Src,
    };
    for first in [written(3, 3), green] {
        let mut canvas = Canvas::new(&gpu, &LIMITS, false);
        let rect = RectF::new(5.0, 5.0, 9.0, 9.0);
        let ops = [first, PaintOp::ClearRect { rect }];
        canvas.draw(&gpu, &ops).unwrap();
        assert!(canvas.off(&gpu) <= 1);
    }

    // As many as a batch may have are the most.
    let limits = GpuRasterLimits {
        image_bytes: 20 * 10 * 4,
        ..LIMITS
    };
    let mut canvas = Canvas::new(&gpu, &limits, false);
    canvas
        .draw(&gpu, &[written(0, 0), written(30, 30)])
        .unwrap();
    assert_eq!((canvas.drawn, canvas.over), (2, 1));
    assert!(canvas.off(&gpu) <= 1);
    let limits = GpuRasterLimits {
        image_bytes: 20 * 10 * 4 - 1,
        ..LIMITS
    };
    let mut canvas = Canvas::new(&gpu, &limits, false);
    let recorded = canvas.draw(&gpu, &[written(0, 0)]);
    assert_eq!(recorded, Err(NotRecorded::CpuOnly));
}

/// Much drawn in a clip, each thing with a matrix of its own, and some of it on layers.
fn much() -> Vec<PaintOp> {
    let layer = |blend_mode| PaintOp::SaveLayer {
        bounds: None,
        flags: LayerFlags {
            blend_mode,
            alpha: 0.7,
            ..LayerFlags::default()
        },
    };
    let mut ops = vec![
        PaintOp::Save,
        PaintOp::ClipRect {
            rect: RectF::new(3.0, 3.0, 50.5, 50.5),
            anti_alias: true,
        },
    ];
    for n in 0..60u32 {
        let at = (n % 8 * 7) as f32;
        let color = Color::rgba((n * 40) as u8, 90, (n * 13) as u8, 130);
        ops.push(PaintOp::SetMatrix {
            transform: gfx::Affine([1.0, 0.0, 0.0, 1.0, at / 2.0, (n / 8 * 7) as f32]),
        });
        // All there is, made paler: by a layer that takes away what it hasn't.
        if n == 9 {
            let all = filled(-90.0, -90.0, 200.0, Color::BLACK, BlendMode::SrcOver);
            ops.extend([layer(BlendMode::DstIn), all, PaintOp::Restore]);
        }
        // Those of a layer stay together.
        if n % 20 == 0 {
            ops.push(layer(BlendMode::SrcOver));
            ops.push(PaintOp::Save);
        }
        ops.push(filled(at / 2.0, 0.0, 9.0, color, BlendMode::SrcOver));
        if n % 20 == 2 {
            ops.extend([PaintOp::Restore, PaintOp::Restore]);
        }
    }
    ops
}

/// What the GPU has of another canvas: its pixels, and how often they were read.
struct OfAnother {
    pixels: Vec<u8>,
    reads: Arc<Mutex<usize>>,
}

impl gfx::TextureBacking for OfAnother {
    fn read(&self) -> Option<Vec<u8>> {
        *self.reads.lock().unwrap() += 1;
        Some(self.pixels.clone())
    }

    fn is_lost(&self) -> bool {
        false
    }
}

/// An image that the GPU has is drawn as if it had been sent, however it is drawn: smaller
/// ones are made of it there too. None of it is read, nor sent.
#[test]
fn what_the_gpu_has_is_drawn_without_its_pixels() {
    let gpu = gpu();
    let reads = Arc::new(Mutex::new(0));
    let mut canvas = Canvas::new(&gpu, &LIMITS, false);
    let mut of_another = |size, pixels: Vec<u8>| {
        let texture = gpu.upload(size, &pixels);
        let reads = Arc::clone(&reads);
        let image = ImageData::on_gpu(size, OfAnother { pixels, reads });
        canvas.halves.to_lend.insert(image.id, texture);
        canvas.on_gpu.push(image.clone());
        image
    };
    let even = of_another(Size::new(40, 24), mosaic().pixels().unwrap().into_owned());
    // No whole number of its pixels are one of a smaller one's.
    let odd = Size::new(41, 23);
    let faded = (0..41 * 23).flat_map(|n| [(n % 41 * 6) as u8, (n / 41 * 10) as u8, 90, 255]);
    let odd = of_another(odd, faded.collect());
    // A fourth of it is grey, unless only the middle of every four pixels is looked at.
    let side = Size::new(40, 40);
    let stripes = (0..40 * 40).flat_map(|n| match n % 4 {
        0 | 3 => [0, 0, 0, 255],
        _ => [255; 4],
    });
    let stripes = of_another(side, stripes.collect());
    // As a video's picture is.
    canvas.on_gpu.retain(|image| image.id != stripes.id);
    canvas.videos.push(stripes.clone());
    let mut draws = draws_of(&even);
    for (width, height) in [
        (41.0, 23.0),
        (20.0, 11.0),
        (9.0, 5.0),
        (5.0, 3.0),
        (2.0, 1.0),
    ] {
        let dst = RectF::new(7.0, 6.0, width, height);
        draws.push(vec![picture(&odd, None, dst, FilterQuality::Medium)]);
    }
    let fourth = RectF::new(7.0, 6.0, 10.0, 10.0);
    draws.push(vec![picture(&stripes, None, fourth, FilterQuality::Medium)]);
    let clear = PaintOp::ClearRect {
        rect: RectF::new(0.0, 0.0, 64.0, 64.0),
    };

    let (mut recorder, cache) = (TileRecorder::new(&LIMITS), RasterCache::default());
    for ops in &draws {
        let drawing = CanvasDrawing {
            ops,
            part: 0..ops.len(),
            size: SIZE,
            opaque: false,
            has_picture: false,
            on_gpu: &canvas.on_gpu,
            videos: &canvas.videos,
        };
        recorder.record_canvas(0, &drawing, &cache).unwrap();
        assert!(recorder.finish(&mut Vec::new()).new.is_empty());
    }
    assert_eq!(*reads.lock().unwrap(), 0);
    for ops in draws {
        let name = format!("{ops:?}");
        canvas
            .draw(&gpu, &[vec![clear.clone()], ops].concat())
            .unwrap();
        let off = pixels_off(&canvas.pixels(&gpu), &canvas.by_cpu);
        // Not smoothed, a pixel that is right between two of the image's is either, as each
        // driver rounds: of 960 that are drawn.
        let most = if name.contains("filter: None") { 24 } else { 0 };
        assert!(off <= most, "{off} pixels, {}: {name}", canvas.off(&gpu));
        assert!(name.contains("x: 50.0") || canvas.by_cpu.iter().any(|&c| c != 0));
    }
    assert_eq!(*reads.lock().unwrap(), 3, "once each, for the CPU");
}

/// More than a batch has room for is drawn in parts, each over the last, and is
/// what it would be drawn at once.
#[test]
fn a_canvas_too_large_for_a_batch_is_drawn_in_parts() {
    let gpu = gpu();
    let ops = much();
    let mut whole = Canvas::new(&gpu, &LIMITS, false);
    whole.draw(&gpu, &ops).unwrap();
    assert_eq!(whole.drawn, 1);
    let off = whole.off(&gpu);
    assert!(off <= 4, "{off}");

    let mut fewest = LIMITS;
    let mut parts = Vec::new();
    loop {
        fewest.batch_bytes /= 2;
        let mut canvas = Canvas::new(&gpu, &fewest, false);
        if let Err(error) = canvas.draw(&gpu, &ops) {
            // One thing may be too much.
            assert_eq!(error, NotRecorded::TooLarge);
            break;
        }
        let drawn = canvas.drawn;
        assert_eq!(canvas.over, drawn - 1);
        // What is between 0 and 255 is rounded once a part.
        assert!(canvas.off(&gpu) <= 4, "{drawn} parts");
        parts.push(drawn);
    }
    assert!(parts.is_sorted() && parts.last() > Some(&3), "{parts:?}");

    // As one part begins anew, the next doesn't: it is drawn over that.
    let written = |y| PaintOp::WritePixels {
        x: 0,
        y,
        size: Size::new(SIDE, 8),
        pixels: vec![100; SIDE as usize * 8 * 4].into(),
    };
    let clear = PaintOp::ClearRect {
        rect: RectF::new(0.0, 0.0, 64.0, 64.0),
    };
    let limits = GpuRasterLimits {
        image_bytes: SIDE as usize * 8 * 4,
        ..LIMITS
    };
    let mut canvas = Canvas::new(&gpu, &limits, false);
    canvas.draw(&gpu, &backdrop()).unwrap();
    canvas
        .draw(&gpu, &[clear, written(0), written(20)])
        .unwrap();
    assert_eq!((canvas.drawn, canvas.over), (4, 2));
    assert!(canvas.off(&gpu) <= 1);
}

/// A part that the CPU draws is as it is among the others.
#[test]
fn a_part_of_a_canvas_is_drawn_by_the_cpu() {
    let (ops, cache) = (much(), RasterCache::default());
    for opaque in [false, true] {
        let drawing = |part| CanvasDrawing {
            ops: &ops,
            part,
            size: SIZE,
            opaque,
            has_picture: true,
            on_gpu: &[],
            videos: &[],
        };
        let nothing = [0, 0, 0, if opaque { 255 } else { 0 }].repeat((SIDE * SIDE) as usize);
        let mut whole = nothing.clone();
        crate::draw_into(&list_of(ops.clone()), &cache, SIZE, opaque, &mut whole);
        let mut ends = vec![ops.len()];
        for _ in 0..3 {
            let start = |end: usize| ends.iter().copied().filter(|&it| it < end).max();
            let parts: Vec<_> = ends
                .iter()
                .map(|&end| start(end).unwrap_or(0)..end)
                .collect();
            let middles = parts.into_iter().filter_map(|part| drawing(part).middle());
            ends = ends.iter().copied().chain(middles).collect();
        }
        ends.sort_unstable();
        assert!(ends.len() > 5, "{ends:?}");
        let (mut in_parts, mut start) = (nothing, 0);
        for end in ends {
            drawing(start..end).draw_into(&cache, &mut in_parts);
            start = end;
        }
        // What is between 0 and 255 is rounded once a part.
        let off = farthest(&in_parts, &whole);
        assert!(off <= 4, "{off}");
    }
}

/// A recording is cut after half of what it draws, and never in a layer.
#[test]
fn a_canvas_is_cut_between_its_draws() {
    let middle = |ops: &[PaintOp], part| {
        let drawing = CanvasDrawing {
            ops,
            part,
            size: SIZE,
            opaque: false,
            has_picture: false,
            on_gpu: &[],
            videos: &[],
        };
        drawing.middle()
    };
    let draw = || square_at(0.0, 0.0);
    let layer = || PaintOp::SaveLayerAlpha {
        bounds: None,
        alpha: 0.5,
    };
    let (save, restore) = (|| PaintOp::Save, || PaintOp::Restore);
    assert_eq!(middle(&[], 0..0), None);
    assert_eq!(middle(&[draw()], 0..1), None);
    assert_eq!(middle(&[draw(), draw(), draw(), draw()], 0..4), Some(2));
    assert_eq!(middle(&[draw(), draw(), draw(), draw()], 2..4), Some(3));
    let saved = [save(), draw(), draw(), restore(), save(), restore()];
    assert_eq!(middle(&saved, 0..6), Some(2));
    let layers = [
        layer(),
        draw(),
        draw(),
        restore(),
        layer(),
        draw(),
        restore(),
    ];
    assert_eq!(middle(&layers, 0..7), Some(4));
    assert_eq!(middle(&layers, 0..4), None);
    let nested = [
        layer(),
        save(),
        draw(),
        restore(),
        draw(),
        restore(),
        draw(),
    ];
    assert_eq!(middle(&nested, 0..7), Some(6));
}

/// Draws by a mode that takes a layer share one, as far as they don't meet: each
/// is a pass more for the GPU. What is drawn is the same as one after the other.
#[test]
fn draws_that_dont_meet_share_a_layer() {
    let gpu = gpu();
    // By these, and by this mode, what is drawn first matters.
    let color = |n: usize| {
        let of = |by: usize| u8::try_from(n * by % 256).unwrap();
        Color::rgba(of(90), of(151), of(37), 200)
    };
    let sharing = BlendMode::HardLight;
    let many = |step: f32, mode: &dyn Fn(usize) -> BlendMode| {
        let at = |n: usize| ((n % 8) as f32 * step, (n / 8) as f32 * step);
        (0..64)
            .map(|n| filled(at(n).0, at(n).1, 5.0, color(n), mode(n)))
            .collect::<Vec<_>>()
    };
    let commands = |ops: &[PaintOp]| {
        let mut canvas = Canvas::new(&gpu, &LIMITS, false);
        canvas.draw(&gpu, &backdrop()).unwrap();
        canvas.draw(&gpu, ops).unwrap();
        assert!(canvas.off(&gpu) <= 4);
        let drawing = CanvasDrawing {
            ops,
            part: 0..ops.len(),
            size: SIZE,
            opaque: false,
            has_picture: true,
            on_gpu: &[],
            videos: &[],
        };
        let Halves {
            recorder, cache, ..
        } = &mut canvas.halves;
        recorder.record_canvas(0, &drawing, cache).unwrap();
        recorder.commands()
    };
    let one = commands(&many(8.0, &|_| sharing)[..1]);
    let apart = commands(&many(8.0, &|_| sharing));
    assert!(apart <= one + 2, "{apart}");
    // By two modes by turns, each has one.
    let by_turns = commands(&many(8.0, &|n| [sharing, BlendMode::Darken][n % 2]));
    // They share a pixel's edge, or more: as many as lie on one another.
    let touching = commands(&many(5.5, &|_| sharing));
    let meeting = commands(&many(4.0, &|_| sharing));
    for deep in [touching, meeting] {
        assert!(4 * apart < deep && 2 * deep < by_turns, "{deep}");
    }

    // A layer is taken only where it has to be.
    for mode in [
        BlendMode::SrcOver,
        BlendMode::DstOver,
        BlendMode::DstOut,
        BlendMode::SrcATop,
        BlendMode::Xor,
        BlendMode::Screen,
        BlendMode::Exclusion,
    ] {
        let blended = commands(&many(5.0, &|_| mode));
        assert!(blended <= apart, "{blended} by {mode:?}");
    }

    // Multiplying takes two draws, but no layer.
    let multiplied = commands(&many(8.0, &|_| BlendMode::Multiply)[..1]);
    assert!(multiplied < one, "{multiplied}");

    // Under the matrix each has, with one more after that has the last.
    let turned = |x: f32| {
        vec![
            PaintOp::SetMatrix {
                transform: gfx::Affine([3.0, 0.0, 0.0, 3.0, x, 4.0]),
            },
            filled(0.0, 0.0, 6.0, color(5), sharing),
        ]
    };
    let after = || vec![filled(1.0, 7.0, 5.0, color(9), BlendMode::SrcOver)];
    let one = commands(&[turned(0.0), after()].concat());
    let apart = commands(&[turned(0.0), turned(22.0), after()].concat());
    let meeting = commands(&[turned(0.0), turned(12.0), after()].concat());
    assert!(one <= apart && apart < meeting, "{one}, {apart}, {meeting}");

    // As pages do it, each within a `save()` and a `restore()`: only a clip is
    // in the way.
    let clip = PaintOp::ClipRect {
        rect: RectF::new(1.0, 1.0, 4.0, 4.0),
        anti_alias: true,
    };
    let within = |x: f32, clip: Option<&PaintOp>| {
        let mut ops = turned(x);
        ops.splice(1..1, clip.cloned());
        ops.insert(0, PaintOp::Save);
        ops.push(PaintOp::Restore);
        ops
    };
    let saved = commands(&[within(0.0, None), within(22.0, None), after()].concat());
    assert!(saved <= apart, "{saved}");
    let clipped = [within(0.0, Some(&clip)), within(22.0, Some(&clip)), after()];
    assert!(commands(&clipped.concat()) > saved);

    // On a canvas that had nothing, there is something to clear now.
    let mut blank = Canvas::new(&gpu, &LIMITS, false);
    let rect = RectF::new(6.0, 6.0, 20.0, 20.0);
    let ops = [
        filled(0.0, 0.0, 16.0, color(5), sharing),
        PaintOp::ClearRect { rect },
    ];
    blank.draw(&gpu, &ops).unwrap();
    assert!(blank.off(&gpu) <= 4);
}
