//! Tiles recorded for the GPU, played on one, and held to what the CPU
//! draws. On a GPU where there is one; `MACHOPO_GPU_ADAPTER=cpu` takes the
//! CPU adapter.

use std::sync::{Mutex, MutexGuard, OnceLock};

use vello_gpu::remote::{BatchLimits, Player, PlayerPrograms};
use vello_gpu::{RenderSettings, TextureBindings};

use super::*;
use crate::{GpuRasterLimits, NotRecorded, TileRecorder};

const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

const LIMITS: GpuRasterLimits = GpuRasterLimits {
    max_texture_side: 2048,
    glyph_pages: 4,
    glyph_page_side: 1024,
    layer_textures: 8,
    layer_side: 2048,
    batch_commands: 4096,
    batch_bytes: 16 << 20,
};

/// The device, which the tests share, and take one after the other: what
/// they draw is small, and a driver has little to gain from more at once.
struct Gpu {
    device: wgpu::Device,
    queue: wgpu::Queue,
    programs: PlayerPrograms,
}

fn gpu() -> MutexGuard<'static, Gpu> {
    static GPU: OnceLock<Mutex<Gpu>> = OnceLock::new();
    GPU.get_or_init(|| Mutex::new(Gpu::new()))
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Gpu {
    fn new() -> Self {
        let instance = wgpu::Instance::default();
        let cpu = std::env::var_os("MACHOPO_GPU_ADAPTER").is_some_and(|kind| kind == "cpu");
        let mut adapters = pollster::block_on(instance.enumerate_adapters(wgpu::Backends::PRIMARY));
        adapters.sort_by_key(|adapter| match adapter.get_info().device_type {
            wgpu::DeviceType::Cpu => !cpu,
            _ => cpu,
        });
        let adapter = adapters.first().expect("an adapter, a CPU's if no other");
        let (device, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).unwrap();
        Self {
            programs: PlayerPrograms::new(&device, FORMAT, None),
            device,
            queue,
        }
    }

    fn target(&self, size: Size) -> wgpu::Texture {
        self.device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: size.width,
                height: size.height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        })
    }

    fn pixels(&self, texture: &wgpu::Texture) -> Vec<u8> {
        let row = (texture.width() * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: u64::from(row * texture.height()),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row),
                    rows_per_image: None,
                },
            },
            texture.size(),
        );
        self.queue.submit([encoder.finish()]);
        buffer.map_async(wgpu::MapMode::Read, .., Result::unwrap);
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .unwrap();
        let mapped = buffer.get_mapped_range(..).unwrap();
        mapped
            .chunks(row as usize)
            .flat_map(|line| line[..texture.width() as usize * 4].to_vec())
            .collect()
    }
}

/// A renderer process's half and the GPU process's.
struct Halves {
    recorder: TileRecorder,
    player: Player,
    cache: RasterCache,
}

impl Halves {
    fn new(gpu: &Gpu, limits: &GpuRasterLimits) -> Self {
        let batch = BatchLimits {
            commands: limits.batch_commands,
            bytes: limits.batch_bytes,
        };
        let settings = RenderSettings::default().with_memory_settings(limits.memory_settings());
        Self {
            recorder: TileRecorder::new(limits),
            player: Player::new(&gpu.programs, settings, batch),
            cache: RasterCache::default(),
        }
    }

    fn record(
        &mut self,
        target: u32,
        list: &DisplayItemList,
        params: &PlaybackParams,
    ) -> Result<(), NotRecorded> {
        let ops = crate::ops_for(list, params);
        self.recorder
            .record(target, list, &ops, params, &self.cache)
    }

    /// Plays what was recorded, onto tiles of `sizes`.
    fn finish(&mut self, gpu: &Gpu, sizes: &[Size]) -> Vec<Vec<u8>> {
        let mut words = Vec::new();
        self.recorder.finish(&mut words);
        let targets: Vec<_> = sizes.iter().map(|size| gpu.target(*size)).collect();
        let views: Vec<_> = targets
            .iter()
            .map(|target| target.create_view(&Default::default()))
            .collect();
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        let bindings = TextureBindings::new();
        self.player
            .play(&gpu.programs, &mut encoder, &words, &views, &bindings)
            .unwrap();
        gpu.queue.submit([encoder.finish()]);
        targets.iter().map(|target| gpu.pixels(target)).collect()
    }

    /// `list` as `params` say, a batch of its own.
    fn draw(&mut self, gpu: &Gpu, list: &DisplayItemList, params: &PlaybackParams) -> Vec<u8> {
        self.record(0, list, params).unwrap();
        self.finish(gpu, &[crate::playback_size(params)]).remove(0)
    }
}

fn params(x: f32, y: f32, side: f32, scale: f32) -> PlaybackParams {
    PlaybackParams {
        content_rect: RectF::new(x, y, side, side),
        contents_scale: Vector2dF::new(scale, scale),
        clear_color: Color::WHITE,
    }
}

/// The most a channel differs by.
fn farthest(a: &[u8], b: &[u8]) -> u8 {
    assert_eq!(a.len(), b.len());
    a.iter().zip(b).map(|(a, b)| a.abs_diff(*b)).max().unwrap()
}

/// [`one_of_everything`] in pieces that each draw one thing: an op, or a
/// `Save` and all up to its `Restore`.
fn pieces() -> Vec<Vec<PaintOp>> {
    let mut pieces = Vec::new();
    let mut piece = Vec::new();
    let mut depth = 0;
    let ops = one_of_everything();
    for op in &ops[1..ops.len() - 1] {
        match op {
            PaintOp::Save | PaintOp::SaveLayer { .. } | PaintOp::SaveLayerAlpha { .. } => {
                depth += 1;
            }
            PaintOp::Restore => depth -= 1,
            _ => {}
        }
        piece.push(op.clone());
        if depth == 0 {
            pieces.push(std::mem::take(&mut piece));
        }
    }
    assert!(piece.is_empty());
    pieces
}

/// Whether `piece` is drawn through a filter: a blur adds many colors up.
fn is_filtered(piece: &[PaintOp]) -> bool {
    matches!(&piece[0], PaintOp::SaveLayer { flags, .. } if flags.image_filter.is_some())
}

/// The GPU draws what the CPU does, whatever a display list has, but what is
/// told to be the CPU's: Vello finds the shapes for both, and each rounds
/// colors its own way.
#[test]
fn a_gpu_draws_what_a_cpu_draws() {
    let gpu = gpu();
    let mut halves = Halves::new(&gpu, &LIMITS);
    let background = PaintOp::DrawRect {
        rect: RectF::new(10.0, 10.0, 70.0, 74.0),
        flags: PaintFlags::fill(Color::rgb(200, 200, 255)),
    };
    let (mut by_gpu, mut by_cpu) = (0, 0);
    for piece in pieces() {
        let name = format!("{:?}", piece[0]);
        let most = if is_filtered(&piece) { 4 } else { 2 };
        let mut ops = vec![background.clone()];
        ops.extend(piece);
        let list = list_of(ops);
        for params in [
            params(0.0, 0.0, 96.0, 1.0),
            params(31.0, 17.0, 64.0, 1.0),
            params(40.5, 12.0, 100.0, 1.75),
        ] {
            let mut pixels = Vec::new();
            let ops = crate::ops_for(&list, &params);
            let played = crate::playback_into(&list, &ops, &params, &halves.cache, &mut pixels);
            let recorded = halves.record(0, &list, &params);
            if played.cpu_only.any() {
                assert_eq!(recorded, Err(NotRecorded::CpuOnly), "{name}");
                by_cpu += 1;
                continue;
            }
            assert_eq!(recorded, Ok(()), "{name}");
            let drawn = halves.finish(&gpu, &[played.size]).remove(0);
            let off = farthest(&drawn, &pixels);
            assert!(off <= most, "{off} off at {params:?}: {name}");
            by_gpu += 1;
        }
    }
    assert!(by_gpu > 200 && by_cpu > 20, "{by_gpu}, {by_cpu}");
}

fn square_at(x: f32, y: f32) -> PaintOp {
    filled(RectF::new(x, y, 20.0, 20.0), RED_COLOR, BlendMode::SrcOver)
}

/// Text of a page: in several sizes and places in a pixel, turned, colored,
/// and color glyphs of both kinds (layers of shapes, and pictures).
fn page_of_text() -> DisplayItemList {
    let p = PointF::new;
    let mut ops = Vec::new();
    for (line, size) in [9.0, 12.0, 13.5, 16.0, 21.0].into_iter().enumerate() {
        let at = p(1.0 + 0.3 * line as f32, 14.0 + 22.4 * line as f32);
        let color = Color::rgba(20 * line as u8, 0, 90, 255 - 30 * line as u8);
        let flags = PaintFlags::fill(color);
        ops.push(text_run(
            (LATO, 2),
            "Sphinx of black",
            size,
            at,
            size * 0.6,
            flags,
        ));
    }
    for (id, font, glyph, sizes) in [
        (
            10,
            "fonts/noto/color-emoji/NotoColorEmoji-subset.ttf",
            2,
            [16.0, 33.0],
        ),
        (
            11,
            "css/css-fonts/resources/COLR-palettes-test-font.ttf",
            4,
            [16.0, 33.0],
        ),
    ] {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../third_party/wpt/");
        let bytes = Arc::new(std::fs::read(format!("{path}{font}")).unwrap());
        for (column, size) in (0_u8..).zip(sizes) {
            let x = 10.0 + 40.0 * f32::from(column) + 5.0 * (id - 10) as f32;
            ops.push(PaintOp::DrawGlyphs {
                font: FontData {
                    bytes: bytes.clone(),
                    index: 0,
                    id,
                },
                size,
                glyphs: vec![glyph].into(),
                positions: vec![p(x, 160.2 + 40.0 * (id - 10) as f32)].into(),
                rotations: Vec::new().into(),
                flags: PaintFlags::fill(Color::BLACK),
                embolden: false,
                skew: 0.0,
                variations: Arc::new([]),
                bounds: RectF::new(-1000.0, -1000.0, 3000.0, 3000.0),
            });
        }
    }
    list_of(ops)
}

/// Glyphs drawn from the cache are those drawn into it, wherever in a tile
/// they are and however often they come: as the CPU draws them.
#[test]
fn a_gpu_draws_text_from_its_cache_as_a_cpu_draws_it() {
    let gpu = gpu();
    let mut halves = Halves::new(&gpu, &LIMITS);
    let list = page_of_text();
    let mut commands = Vec::new();
    for round in 0..2 {
        for (x, y, scale) in [
            (0.0, 0.0, 1.0),
            (64.0, 0.0, 1.0),
            (33.0, 97.0, 1.0),
            (31.0, 50.0, 1.25),
            (0.0, 130.0, 1.0),
            (0.0, 250.0, 2.0),
            (0.0, 330.0, 2.0),
        ] {
            let params = params(x, y, 128.0, scale);
            halves.record(0, &list, &params).unwrap();
            commands.push(halves.recorder.commands());
            let drawn = halves.finish(&gpu, &[Size::new(128, 128)]).remove(0);
            let cpu = crate::playback(&list, &params, &halves.cache);
            let off = farthest(&drawn, &cpu.pixels);
            assert!(off <= 4, "{off} off at {x}, {y}, {scale} in round {round}");
            assert!(cpu.pixels.as_chunks::<4>().0.iter().any(|&p| p != WHITE));
        }
    }
    let (first, second) = commands.split_at(commands.len() / 2);
    assert!(
        second.iter().sum::<u32>() < first.iter().sum::<u32>(),
        "{commands:?}: nothing is drawn into the cache again"
    );
}

/// Several tiles are one batch, each drawn as if alone, with one the CPU
/// has to draw left out between them.
#[test]
fn a_batch_has_several_tiles() {
    let gpu = gpu();
    let mut halves = Halves::new(&gpu, &LIMITS);
    let mut ops = page_of_text().ops().to_vec();
    let image = PaintOp::DrawImage {
        image: ImageData::new(GREEN_BLUE),
        src: None,
        dst: RectF::new(140.0, 10.0, 20.0, 10.0),
        filter: FilterQuality::Medium,
        flags: None,
    };
    ops.extend([square_at(205.0, 5.0), image, square_at(70.0, 90.0)]);
    let list = list_of(ops);
    let all = [
        params(0.0, 0.0, 64.0, 1.0),
        params(128.0, 0.0, 32.0, 1.0),
        params(64.0, 64.0, 64.0, 1.0),
        params(190.0, 0.0, 48.0, 1.0),
    ];
    let mut recorded = Vec::new();
    for params in all {
        let target = recorded.len() as u32;
        match halves.record(target, &list, &params) {
            Ok(()) => recorded.push(params),
            Err(error) => {
                assert_eq!(error, NotRecorded::CpuOnly);
                assert_eq!(params.content_rect.x, 128.0);
            }
        }
    }
    let sizes: Vec<Size> = recorded.iter().map(crate::playback_size).collect();
    let drawn = halves.finish(&gpu, &sizes);
    assert_eq!(drawn.len(), 3);
    for (params, drawn) in recorded.iter().zip(drawn) {
        let cpu = crate::playback(&list, params, &halves.cache);
        let off = farthest(&drawn, &cpu.pixels);
        assert!(off <= 4, "{off} off at {params:?}");
        assert!(cpu.pixels.as_chunks::<4>().0.iter().any(|&p| p != WHITE));
    }
    assert_eq!(halves.recorder.commands(), 0);
}

/// A batch is ended long before its limits, and a tile that is past them on
/// its own is the CPU's.
#[test]
fn a_full_batch_is_finished_and_a_tile_too_large_for_one_is_the_cpus() {
    let gpu = gpu();
    let list = list_of(vec![square_at(5.0, 5.0)]);
    let params_of_one = params(0.0, 0.0, 32.0, 1.0);
    let mut halves = Halves::new(&gpu, &LIMITS);
    halves.record(0, &list, &params_of_one).unwrap();
    let (commands, bytes) = (halves.recorder.commands(), halves.recorder.size());
    let empty = TileRecorder::new(&LIMITS).size();

    // Not one tile more once a quarter is there.
    for (batch_commands, batch_bytes) in [
        (commands * 4 * 3 - 4, usize::MAX),
        (u32::MAX, (empty + (bytes - empty) * 3) * 4 - 4),
    ] {
        let mut halves = Halves::new(
            &gpu,
            &GpuRasterLimits {
                batch_commands,
                batch_bytes,
                ..LIMITS
            },
        );
        for _ in 0..2 {
            for target in 0..3 {
                assert_eq!(halves.record(target, &list, &params_of_one), Ok(()));
            }
            for _ in 0..2 {
                let more = halves.record(3, &list, &params_of_one);
                assert_eq!(more, Err(NotRecorded::BatchFull));
            }
            let drawn = halves.finish(&gpu, &[Size::new(32, 32); 3]);
            assert!(drawn.iter().all(|tile| *tile == drawn[0]));
            assert_eq!(drawn[0], play_square());
        }
    }

    // A tile that is too much, after another and on its own.
    let mut many = vec![square_at(5.0, 5.0)];
    for _ in 0..12 {
        many = layer(ImageFilter::Blur { sigma: 1.0 }, many);
    }
    let many = list_of(many);
    let mut halves = Halves::new(&gpu, &LIMITS);
    halves.record(0, &many, &params_of_one).unwrap();
    let batch_commands = halves.recorder.commands() - 1;
    assert!(commands <= batch_commands / 4, "{batch_commands}");
    let mut halves = Halves::new(
        &gpu,
        &GpuRasterLimits {
            batch_commands,
            ..LIMITS
        },
    );
    halves.record(0, &list, &params_of_one).unwrap();
    let first = halves.record(1, &many, &params_of_one);
    assert_eq!(first, Err(NotRecorded::BatchFull));
    assert_eq!(halves.finish(&gpu, &[Size::new(32, 32)])[0], play_square());
    for _ in 0..2 {
        let alone = halves.record(0, &many, &params_of_one);
        assert_eq!(alone, Err(NotRecorded::CpuOnly));
    }
    // The next is drawn as ever.
    assert_eq!(halves.draw(&gpu, &list, &params_of_one), play_square());
}

fn play_square() -> Vec<u8> {
    let list = list_of(vec![square_at(5.0, 5.0)]);
    let params = params(0.0, 0.0, 32.0, 1.0);
    crate::playback(&list, &params, &RasterCache::default()).pixels
}

/// Glyphs that are in the cache without having been drawn there would be
/// missing from all that comes after: the recorder is broken.
#[test]
fn a_recorder_whose_glyphs_werent_drawn_is_broken() {
    let mut halves = Halves::new(
        &gpu(),
        &GpuRasterLimits {
            batch_commands: 1,
            ..LIMITS
        },
    );
    let params = params(0.0, 0.0, 128.0, 1.0);
    for _ in 0..2 {
        let recorded = halves.record(0, &page_of_text(), &params);
        assert_eq!(recorded, Err(NotRecorded::Broken));
    }
}

/// A tile with images is the CPU's before any is decoded.
#[test]
fn a_tile_of_the_cpus_has_no_image_decoded_for_the_gpu() {
    let mut halves = Halves::new(&gpu(), &LIMITS);
    let square = RectF::new(4.0, 4.0, 16.0, 16.0);
    let pattern = TiledShader {
        repeat_x: true,
        repeat_y: true,
        ..image_shader(
            RectF::new(0.0, 0.0, 8.0, 8.0),
            gfx::SizeF::new(0.0, 0.0),
            true,
        )
    };
    let params = params(0.0, 0.0, 32.0, 1.0);
    for op in [
        PaintOp::DrawImage {
            image: ImageData::new(GREEN_BLUE),
            src: None,
            dst: square,
            filter: FilterQuality::Medium,
            flags: None,
        },
        PaintOp::DrawRect {
            rect: square,
            flags: PaintFlags::shader(PaintShader::from(pattern)),
        },
    ] {
        let list = list_of(vec![op]);
        let recorded = halves.record(0, &list, &params);
        assert_eq!(recorded, Err(NotRecorded::CpuOnly));
        assert_eq!(halves.cache.vello.image_count(), 0);
        crate::playback(&list, &params, &halves.cache);
        assert_eq!(halves.cache.vello.image_count(), 1);
        halves.cache = RasterCache::default();
    }
}

/// Upstream's gap, at the commit pinned: a GPU's scene has no draw with a
/// blend mode that takes away what is there, only a layer.
/// `draws_destructively` keeps such a draw from it. When this fails,
/// upstream has them.
#[test]
fn upstream_a_gpus_scene_panics_at_a_draw_that_takes_away() {
    use vello_cpu::peniko::{self, Compose, Mix};
    use vello_cpu::{FillDraw, Layer, PaintRef};
    let taking_away = [
        Compose::Clear,
        Compose::Copy,
        Compose::SrcIn,
        Compose::SrcOut,
        Compose::DestIn,
        Compose::DestAtop,
    ];
    for compose in taking_away {
        let mode = peniko::BlendMode::new(Mix::Normal, compose);
        let rect = vello_cpu::kurbo::Rect::new(0.0, 0.0, 8.0, 8.0);
        let paint = PaintRef::from(peniko::Color::WHITE).with_blend_mode(mode);
        let draw = FillDraw::new(rect, paint);
        let mut scene = vello_gpu::Scene::new(8, 8);
        let drawn = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| scene.fill(draw)));
        assert!(drawn.is_err(), "{compose:?}");
        let mut scene = vello_gpu::Scene::new(8, 8);
        let layer = Layer::default().with_blend_mode(mode);
        scene.push_layer(layer, vello_cpu::kurbo::Affine::IDENTITY);
        scene.pop_layer();
    }
}

/// Tiles with a side no texture has are the CPU's.
#[test]
fn a_tile_larger_than_a_texture_is_the_cpus() {
    let mut recorder = TileRecorder::new(&LIMITS);
    let list = list_of(vec![square_at(5.0, 5.0)]);
    let mut record = |width: f32, height: f32| {
        let params = PlaybackParams {
            content_rect: RectF::new(0.0, 0.0, width, height),
            ..params(0.0, 0.0, 1.0, 1.0)
        };
        recorder.record(0, &list, &[0], &params, &RasterCache::default())
    };
    for (width, height) in [
        (2049.0, 8.0),
        (8.0, 2049.0),
        (65536.0 + 8.0, 8.0),
        (0.0, 8.0),
        (8.0, 0.0),
    ] {
        assert_eq!(record(width, height), Err(NotRecorded::CpuOnly));
    }
    assert_eq!(record(2048.0, 2048.0), Ok(()));
}

/// Layers in layers are drawn as long as there are textures for them, and are the
/// CPU's past that; the recorder goes on. What a texture has no room for is too.
#[test]
fn layers_past_their_textures_are_the_cpus() {
    let gpu = gpu();
    let nested = |depth: usize| {
        let layer = PaintOp::SaveLayerAlpha {
            bounds: None,
            alpha: 0.9,
        };
        let mut ops = Vec::new();
        for n in 0..depth {
            ops.push(layer.clone());
            ops.push(square_at(3.0 * n as f32, 5.0));
        }
        ops.extend(std::iter::repeat_n(PaintOp::Restore, depth));
        list_of(ops)
    };
    let params = params(0.0, 0.0, 64.0, 1.0);
    let textures = |layer_textures| GpuRasterLimits {
        layer_textures,
        ..LIMITS
    };
    let small = GpuRasterLimits {
        layer_side: 32,
        ..LIMITS
    };
    let mut drawn = Vec::new();
    for limits in [LIMITS, textures(2), textures(1), small] {
        let mut halves = Halves::new(&gpu, &limits);
        let mut deepest = 0;
        for depth in 1..=12 {
            let list = nested(depth);
            match halves.record(0, &list, &params) {
                Ok(()) => {
                    let drawn = halves.finish(&gpu, &[Size::new(64, 64)]).remove(0);
                    let cpu = crate::playback(&list, &params, &halves.cache);
                    assert!(farthest(&drawn, &cpu.pixels) <= 4, "{depth}");
                    deepest = depth;
                }
                not => assert_eq!(not, Err(NotRecorded::CpuOnly), "{depth}"),
            }
        }
        let square = halves.draw(&gpu, &list_of(vec![square_at(5.0, 5.0)]), &params);
        assert_eq!(square[(5 * 64 + 5) * 4..][..4], [255, 0, 0, 255]);
        drawn.push(deepest);
    }
    // A layer and the one it is drawn into are in two textures, one deeper in the
    // first again. The fifth's squares are the last that 32 pixels have room for.
    assert_eq!(drawn, [12, 12, 1, 5]);
}

/// More glyphs than the cache has room for: those unused for longest go, and
/// what is drawn stays right.
#[test]
fn a_full_glyph_cache_makes_room() {
    let gpu = gpu();
    let mut halves = Halves::new(
        &gpu,
        &GpuRasterLimits {
            glyph_pages: 1,
            glyph_page_side: 128,
            ..LIMITS
        },
    );
    let text = "the quick brown fox jumps over the lazy dog";
    let lines = list_of(
        (0..12_u8)
            .map(|line| {
                let at = PointF::new(1.0, 20.0 + 30.0 * f32::from(line));
                let size = 11.0 + f32::from(line);
                let flags = PaintFlags::fill(Color::BLACK);
                text_run((LATO, 2), text, size, at, 11.0, flags)
            })
            .collect(),
    );
    for round in 0..2 {
        for line in 0..12_u8 {
            let params = PlaybackParams {
                content_rect: RectF::new(0.0, 30.0 * f32::from(line), 480.0, 30.0),
                ..params(0.0, 0.0, 1.0, 1.0)
            };
            let drawn = halves.draw(&gpu, &lines, &params);
            let cpu = crate::playback(&lines, &params, &halves.cache);
            let off = farthest(&drawn, &cpu.pixels);
            assert!(off <= 2, "{off} off in line {line} of round {round}");
        }
    }
}

/// A panic breaks the recorder, which says so from then on; another one
/// goes on.
#[test]
fn a_recorder_that_panicked_is_broken() {
    let gpu = gpu();
    let list = list_of(vec![square_at(5.0, 5.0)]);
    let params = params(0.0, 0.0, 32.0, 1.0);
    let mut halves = Halves::new(&gpu, &LIMITS);
    halves.record(0, &list, &params).unwrap();
    halves.cache.fail_next_for_testing(1);
    for _ in 0..2 {
        let recorded = halves.record(1, &list, &params);
        assert_eq!(recorded, Err(NotRecorded::Broken));
    }
    assert!(format!("{:?}", halves.recorder).contains("broken: true"));
    let mut halves = Halves::new(&gpu, &LIMITS);
    assert_eq!(halves.draw(&gpu, &list, &params), play_square());
}
