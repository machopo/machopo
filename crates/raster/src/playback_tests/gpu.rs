//! Tiles recorded for the GPU, played on one, and held to what the CPU
//! draws. On a GPU where there is one; `MACHOPO_GPU_ADAPTER=cpu` takes the
//! CPU adapter.

#![expect(
    clippy::disallowed_methods,
    reason = "textures of the tests' own, which nothing counts"
)]

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, OnceLock};

use vello_gpu::remote::{BatchLimits, Player, PlayerPrograms};
use vello_gpu::{RenderSettings, TextureBindings, TextureId};

use super::*;
use crate::{
    DrawnImage, GpuRasterLimits, ImageChanges, ImageDecodeRequest, MipmapTarget, NotRecorded,
    PlaybackOptions, TilePixels, TileRecorder,
};

mod canvas;

const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

const LIMITS: GpuRasterLimits = GpuRasterLimits {
    max_texture_side: 2048,
    glyph_pages: 4,
    glyph_page_side: 1024,
    layer_textures: 8,
    layer_size: (2048, 2048),
    batch_commands: 4096,
    batch_bytes: 16 << 20,
    image_bytes: 4 << 20,
    images: 64,
    batch_images: 8,
    batch_lent: 4,
    batch_videos: 2,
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

    /// To draw in, and to copy from or, an image of a batch's own, draw with.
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
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::COPY_SRC
                | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        })
    }

    fn upload(&self, size: Size, pixels: &[u8]) -> wgpu::Texture {
        let size = wgpu::Extent3d {
            width: size.width,
            height: size.height,
            depth_or_array_layers: 1,
        };
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FORMAT,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        self.queue.write_texture(
            texture.as_image_copy(),
            pixels,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(size.width * 4),
                rows_per_image: None,
            },
            size,
        );
        texture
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
    images: HashMap<u64, wgpu::Texture>,
    /// What may be lent to a batch, by the images' ids.
    to_lend: HashMap<u64, wgpu::Texture>,
    cache: RasterCache,
    /// What the last batch drew itself.
    drawn: Vec<DrawnImage>,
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
            images: HashMap::new(),
            to_lend: HashMap::new(),
            cache: RasterCache::default(),
            drawn: Vec::new(),
        }
    }

    fn record(
        &mut self,
        target: u32,
        list: &DisplayItemList,
        params: &PlaybackParams,
    ) -> Result<(), NotRecorded> {
        let skipped = self.record_with(target, list, params, PlaybackOptions::default())?;
        assert!(skipped.is_empty());
        Ok(())
    }

    fn record_with(
        &mut self,
        target: u32,
        list: &DisplayItemList,
        params: &PlaybackParams,
        options: PlaybackOptions,
    ) -> Result<Vec<ImageDecodeRequest>, NotRecorded> {
        let ops = crate::ops_for(list, params);
        self.recorder
            .record(target, list, &ops, params, &self.cache, options)
    }

    /// Plays what was recorded, onto tiles of `sizes`.
    fn finish(&mut self, gpu: &Gpu, sizes: &[Size]) -> Vec<Vec<u8>> {
        let tiles = self.play(gpu, sizes, &[]);
        tiles.iter().map(|tile| gpu.pixels(tile)).collect()
    }

    /// As [`finish`](Self::finish), with `pictures` for the batch's canvases,
    /// each by what the batch calls it.
    fn play(
        &mut self,
        gpu: &Gpu,
        sizes: &[Size],
        pictures: &[(u64, &wgpu::Texture)],
    ) -> Vec<wgpu::Texture> {
        let mut words = Vec::new();
        let changes = self.recorder.finish(&mut words);
        let ImageChanges {
            gone,
            new,
            drawn,
            lent,
            videos,
        } = changes;
        for id in &gone {
            assert!(self.images.remove(id).is_some());
        }
        let gone: Vec<_> = gone.into_iter().map(TextureId).collect();
        self.player.forget(&gone);
        for image in &new {
            let before = self
                .images
                .insert(image.id(), gpu.upload(image.size(), image.pixels()));
            assert!(before.is_none());
        }
        let tiles: Vec<_> = sizes.iter().map(|size| gpu.target(*size)).collect();
        let mut targets = tiles.clone();
        for (before, image) in drawn.iter().enumerate() {
            let target = gpu.target(image.size);
            targets.insert(before + image.after as usize, target.clone());
            assert!(self.images.insert(image.id, target).is_none());
        }
        self.drawn = drawn;
        let views: Vec<_> = targets
            .iter()
            .map(|target| target.create_view(&Default::default()))
            .collect();
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        let mut bindings = TextureBindings::new();
        let lent = lent
            .iter()
            .chain(&videos)
            .map(|lent| (lent.id, &self.to_lend[&lent.image.id]));
        let for_this: Vec<_> = pictures.iter().copied().chain(lent).collect();
        for (id, image) in self
            .images
            .iter()
            .map(|(&id, image)| (id, image))
            .chain(for_this.iter().copied())
        {
            bindings.insert(TextureId(id), image.create_view(&Default::default()));
        }
        self.player
            .play(&gpu.programs, &mut encoder, &words, &views, &bindings)
            .unwrap();
        gpu.queue.submit([encoder.finish()]);
        let for_this: Vec<_> = for_this.iter().map(|&(id, _)| TextureId(id)).collect();
        self.player.forget(&for_this);
        tiles
    }

    /// `list` as `params` say, a batch of its own.
    fn draw(&mut self, gpu: &Gpu, list: &DisplayItemList, params: &PlaybackParams) -> Vec<u8> {
        self.record(0, list, params).unwrap();
        self.finish(gpu, &[crate::playback_size(params)]).remove(0)
    }
}

/// What only a CPU draws: `rect` cleared, by a mode that no page's draw has.
fn cpus_alone(rect: RectF) -> PaintOp {
    PaintOp::DrawRect {
        rect,
        flags: PaintFlags {
            blend_mode: BlendMode::Clear,
            ..PaintFlags::fill(Color::BLACK)
        },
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

/// How many pixels differ by more than rounding does.
fn pixels_off(a: &[u8], b: &[u8]) -> usize {
    let pixels = a.as_chunks::<4>().0.iter().zip(b.as_chunks::<4>().0);
    pixels.filter(|(a, b)| farthest(&a[..], &b[..]) > 3).count()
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
            if played.cpu_only {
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
    assert!(by_gpu > 200 && by_cpu > 10, "{by_gpu}, {by_cpu}");
}

/// 40 by 24 pixels, each its own color, some of them translucent.
fn mosaic() -> ImageData {
    let pixels = (0..40 * 24u32).flat_map(|n| {
        let color = n.wrapping_mul(2_654_435_761);
        let alpha = if n % 5 == 0 { 100 } else { 255 };
        let [r, g, b, _] = color.to_be_bytes();
        [r.min(alpha), g.min(alpha), b.min(alpha), alpha]
    });
    ImageData::decoded(Size::new(40, 24), pixels.collect())
}

fn picture(image: &ImageData, src: Option<RectF>, dst: RectF, filter: FilterQuality) -> PaintOp {
    PaintOp::DrawImage {
        image: image.clone(),
        src,
        dst,
        filter,
        flags: None,
    }
}

/// Draws of `image`, all of it or a part, smoothed or not, larger or smaller, turned,
/// seen through, or as a pattern.
fn draws_of(image: &ImageData) -> Vec<Vec<PaintOp>> {
    let at = |width, height| RectF::new(5.3, 7.4, width, height);
    let parts = [
        None,
        Some(RectF::new(0.0, 0.0, 40.0, 24.0)),
        Some(RectF::new(3.0, 5.0, 12.0, 9.0)),
        Some(RectF::new(3.5, 5.25, 12.0, 9.0)),
        // Past its edges.
        Some(RectF::new(-4.0, 10.0, 30.0, 30.0)),
        // Beside it.
        Some(RectF::new(50.0, 0.0, 10.0, 10.0)),
    ];
    let turned = PaintOp::Concat {
        transform: Affine([0.9, 0.3, -0.3, 0.9, 12.0, -4.0]),
    };
    let faint = PaintFlags::fill(Color::rgba(0, 0, 0, 90));
    let mut lists = Vec::new();
    for filter in [
        FilterQuality::None,
        FilterQuality::Low,
        FilterQuality::Medium,
        FilterQuality::High,
    ] {
        for (src, dst) in parts
            .iter()
            .flat_map(|&src| [at(40.0, 24.0), at(70.0, 60.0), at(9.1, 7.3)].map(|dst| (src, dst)))
        {
            let draw = picture(image, src, dst, filter);
            lists.push(vec![draw.clone()]);
            lists.push(vec![turned.clone(), draw]);
        }
        lists.push(vec![PaintOp::DrawImage {
            image: image.clone(),
            src: parts[2],
            dst: at(60.0, 50.0),
            filter,
            flags: Some(faint.clone()),
        }]);
        for (repeat_x, repeat_y) in [(true, true), (true, false), (false, false)] {
            let pattern = TiledShader {
                image: ShaderImage::Image(image.clone()),
                repeat_x,
                repeat_y,
                filter,
                ..image_shader(at(15.0, 11.0), gfx::SizeF::new(0.0, 0.0), true)
            };
            let draw = PaintOp::DrawRect {
                rect: RectF::new(2.0, 2.0, 80.0, 80.0),
                flags: PaintFlags::shader(PaintShader::from(pattern)),
            };
            lists.push(vec![draw.clone()]);
            lists.push(vec![turned.clone(), draw]);
        }
    }
    lists
}

/// An image a GPU draws is the one a CPU draws, however it is drawn.
#[test]
fn a_gpu_draws_images_as_a_cpu_does() {
    let gpu = gpu();
    let mut halves = Halves::new(&gpu, &LIMITS);
    let params = params(0.0, 0.0, 96.0, 1.0);
    for ops in draws_of(&mosaic()) {
        let name = format!("{ops:?}");
        let list = list_of(ops);
        let cpu = crate::playback(&list, &params, &halves.cache);
        let drawn = halves.draw(&gpu, &list, &params);
        let off = pixels_off(&drawn, &cpu.pixels);
        // Not smoothed, a pixel that is right between two of the image's is
        // either.
        let most = if name.contains("filter: None") { 15 } else { 0 };
        assert!(off <= most, "{off} pixels: {name}");
        assert!(name.contains("x: 50.0") || cpu.pixels.iter().any(|&c| c != 255));
    }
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
    let cleared = cpus_alone(RectF::new(140.0, 10.0, 20.0, 10.0));
    ops.extend([square_at(205.0, 5.0), cleared, square_at(70.0, 90.0)]);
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
        assert_eq!(alone, Err(NotRecorded::TooLarge));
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

/// Once a tile is told to be the CPU's, no image of it is decoded.
#[test]
fn a_tile_of_the_cpus_has_no_image_decoded_for_the_gpu() {
    let mut halves = Halves::new(&gpu(), &LIMITS);
    let square = RectF::new(4.0, 4.0, 16.0, 16.0);
    let green_blue = ImageData::new(GREEN_BLUE);
    let list = list_of(vec![
        cpus_alone(square),
        picture(&green_blue, None, square, FilterQuality::Medium),
    ]);
    let params = params(0.0, 0.0, 32.0, 1.0);
    let recorded = halves.record(0, &list, &params);
    assert_eq!(recorded, Err(NotRecorded::CpuOnly));
    assert_eq!(halves.cache.vello.image_count(), 0);
    crate::playback(&list, &params, &halves.cache);
    assert_eq!(halves.cache.vello.image_count(), 1);
}

/// `image`, `tile` large, with `gap` after each, all over a tile.
fn patterned(image: ShaderImage, tile: gfx::SizeF, gap: f32) -> PaintOp {
    let at = RectF::new(3.0, 5.0, tile.width, tile.height);
    PaintOp::DrawRect {
        rect: RectF::new(2.0, 2.0, 60.0, 60.0),
        flags: PaintFlags::shader(TiledShader {
            image,
            ..image_shader(at, gfx::SizeF::new(gap, gap), true)
        }),
    }
}

fn recorded(ops: Vec<PaintOp>, side: f32) -> ShaderImage {
    let mut record = DisplayItemList::record();
    for op in ops {
        record.push(op, None);
    }
    record.finalize();
    ShaderImage::Record {
        record: Arc::new(record),
        size: gfx::SizeF::new(side, side),
    }
}

/// The batch's own images, as how wide each is and how many tiles come before.
fn cells(halves: &Halves) -> Vec<(u32, u32)> {
    let cell = |image: &DrawnImage| (image.size.width, image.after);
    halves.drawn.iter().map(cell).collect()
}

/// A pattern's tile is drawn once, by the GPU, for all that draw with it, in a
/// batch or a later one, for as long as there is what it is of; for each size it
/// is seen at.
#[test]
fn a_patterns_tile_is_drawn_once() {
    let gpu = gpu();
    let square = gfx::SizeF::new(7.0, 7.0);
    let ramp = || {
        let kind = GradientShaderKind::Linear {
            start: PointF::new(0.0, 0.0),
            end: PointF::new(7.0, 0.0),
        };
        red_to_blue(kind, false)
    };
    for (image, gap) in [
        (two_squares(), 0.0),
        (two_squares(), 2.0),
        (ramp(), 0.0),
        (ShaderImage::Image(mosaic()), 2.0),
    ] {
        let name = format!("{image:?} {gap}");
        let mut halves = Halves::new(&gpu, &LIMITS);
        // Each with a paint of its own, as if painted anew.
        let list = || list_of(vec![patterned(image.clone(), square, gap)]);
        let cell = square.width + gap;
        let near = params(0.0, 0.0, 64.0, 1.0);
        let far = params(31.0, 0.0, 64.0, 1.0);
        let large = params(0.0, 0.0, 64.0, 2.0);
        let mut check = |list: &DisplayItemList, all: &[PlaybackParams], drawn: &[(f32, u32)]| {
            for (target, params) in (0..).zip(all) {
                halves.record(target, list, params).unwrap();
            }
            let sizes: Vec<_> = all.iter().map(crate::playback_size).collect();
            for (params, tile) in all.iter().zip(halves.finish(&gpu, &sizes)) {
                let cpu = crate::playback(list, params, &halves.cache).pixels;
                let off = farthest(&tile, &cpu);
                assert!(off <= 3, "{off} off: {name} at {params:?}");
                assert!(cpu.iter().any(|&c| c != 255));
            }
            let drawn: Vec<_> = drawn.iter().map(|&(w, after)| (w as u32, after)).collect();
            assert_eq!(cells(&halves), drawn, "{name}");
            halves.images.len()
        };
        let first = list();
        let images = check(&first, &[near, far], &[(cell, 0)]);
        assert_eq!(check(&first, &[far], &[]), images);
        let second = list();
        drop(first);
        assert_eq!(check(&second, &[near], &[]), images);
        assert_eq!(check(&second, &[far], &[]), images);
        let larger = check(&second, &[near, large, large], &[(cell * 2.0, 1)]);
        // An image is drawn from another level.
        let levels = usize::from(matches!(image, ShaderImage::Image(_)));
        assert_eq!(larger, images + 1 + levels);
        assert_eq!(check(&second, &[near, large], &[]), larger);
    }
}

/// With no one left who has what it is of, it goes.
#[test]
fn a_pattern_nobody_has_goes() {
    let gpu = gpu();
    let mut halves = Halves::new(&gpu, &LIMITS);
    let params = params(0.0, 0.0, 64.0, 1.0);
    let draw = |halves: &mut Halves, side: f32| {
        let square = gfx::SizeF::new(side, side);
        let kind = GradientShaderKind::Linear {
            start: PointF::new(0.0, 0.0),
            end: PointF::new(side, 0.0),
        };
        let pictures = [red_to_blue(kind, false), two_squares()];
        let ops = pictures.map(|image| patterned(image, square, 0.0));
        halves.draw(&gpu, &list_of(ops.into()), &params);
        assert_eq!(halves.drawn.len(), 2);
    };
    // Those of the batch before go as the next is drawn.
    for side in [5.0, 6.0, 7.0] {
        draw(&mut halves, side);
        assert_eq!(halves.images.len(), 2, "{side}");
    }
}

/// What a pattern's tile has is drawn as it is anywhere: patterns, text, images
/// and layers, whichever comes first.
#[test]
fn a_patterns_tile_has_all_there_is() {
    let gpu = gpu();
    let mut halves = Halves::new(&gpu, &LIMITS);
    let text = |at: PointF, text| {
        let flags = PaintFlags::fill(Color::rgb(0, 90, 0));
        text_run((LATO, 2), text, 9.0, at, 6.0, flags)
    };
    let inner = patterned(two_squares(), gfx::SizeF::new(4.0, 4.0), 0.0);
    let dst = RectF::new(1.0, 1.0, 9.0, 9.0);
    let mut ops = vec![
        inner.clone(),
        text(PointF::new(1.0, 9.0), "gb"),
        picture(&mosaic(), None, dst, FilterQuality::Medium),
    ];
    ops.extend(layer(
        ImageFilter::Blur { sigma: 1.0 },
        vec![square_at(12.0, 12.0)],
    ));
    let outer = patterned(recorded(ops, 24.0), gfx::SizeF::new(24.0, 24.0), 1.0);
    let list = list_of(vec![
        text(PointF::new(3.0, 20.0), "agb"),
        outer,
        inner,
        text(PointF::new(3.0, 50.0), "gbc"),
    ]);
    for (at, drawn) in [(0.0, vec![(4, 0), (25, 0)]), (5.0, vec![])] {
        let params = params(at, 0.0, 64.0, 1.0);
        let tile = halves.draw(&gpu, &list, &params);
        let cpu = crate::playback(&list, &params, &halves.cache).pixels;
        let off = farthest(&tile, &cpu);
        assert!(off <= 4, "{off} off at {at}");
        assert_eq!(cells(&halves), drawn);
    }
}

/// One whose image has yet to be decoded is told of by each tile that has it,
/// and drawn anew once there is one.
#[test]
fn a_pattern_without_its_image_is_drawn_again() {
    let gpu = gpu();
    let image = ImageData::new(big_valid_png(180, 180, 9, 90, 200));
    let dst = RectF::new(0.0, 0.0, 8.0, 8.0);
    let of_image = picture(&image, None, dst, FilterQuality::Medium);
    let square = gfx::SizeF::new(8.0, 8.0);
    let options = PlaybackOptions {
        skip_uncached_images: true,
    };
    let params = params(0.0, 0.0, 64.0, 1.0);
    for pattern in [
        patterned(recorded(vec![of_image], 8.0), square, 0.0),
        patterned(ShaderImage::Image(image.clone()), square, 1.0),
    ] {
        let mut halves = Halves::new(&gpu, &LIMITS);
        let list = list_of(vec![pattern]);
        for _ in 0..2 {
            for target in 0..2 {
                let left_out = halves.record_with(target, &list, &params, options).unwrap();
                assert_eq!(left_out.len(), 1);
                assert_eq!(left_out[0].image.id, image.id);
            }
            let tiles = halves.finish(&gpu, &[Size::new(64, 64); 2]);
            assert_eq!(halves.drawn.len(), 2);
            assert!(tiles.iter().flatten().all(|&c| c == 255));
        }
        let cpu = crate::playback(&list, &params, &halves.cache).pixels;
        for drawn in [1, 0] {
            let left_out = halves.record_with(0, &list, &params, options);
            assert_eq!(left_out.map(|left_out| left_out.len()), Ok(0));
            let tile = halves.finish(&gpu, &[Size::new(64, 64)]).remove(0);
            assert!(farthest(&tile, &cpu) <= 2);
            assert_eq!(halves.drawn.len(), drawn);
        }
        // The image and what is drawn with it.
        assert_eq!(halves.images.len(), 2);
    }
}

/// What a tile's patterns are drawn as is there for the next batch, if the tile
/// has no room in this one: so it comes to one that it has room in.
#[test]
fn a_tile_without_room_leaves_its_patterns() {
    let gpu = gpu();
    let params = params(0.0, 0.0, 64.0, 1.0);
    let size = [Size::new(64, 64)];
    let pattern = |side: usize| {
        let ops = vec![picture(
            &mosaic(),
            None,
            RectF::new(0.0, 0.0, 9.0, 9.0),
            FilterQuality::Medium,
        )];
        let side = side as f32;
        patterned(recorded(ops, side), gfx::SizeF::new(side, side), 0.0)
    };
    // More patterns than a batch draws images.
    let list = list_of((4..15).map(pattern).collect());
    let cpu = crate::playback(&list, &params, &RasterCache::default()).pixels;
    let mut halves = Halves::new(&gpu, &LIMITS);
    let many = halves.record(0, &list, &params);
    assert_eq!(many, Err(NotRecorded::BatchFull));
    assert_eq!(halves.finish(&gpu, &[]), Vec::<Vec<u8>>::new());
    // All of their images are there already.
    assert_eq!((halves.drawn.len(), halves.images.len()), (8, 19));
    let tile = halves.draw(&gpu, &list, &params);
    assert!(farthest(&tile, &cpu) <= 3);
    assert_eq!((halves.drawn.len(), halves.images.len()), (3, 22));

    // Room for the pattern, and none for the tile, after another tile.
    let mut ops = vec![square_at(30.0, 30.0)];
    for _ in 0..12 {
        ops = layer(ImageFilter::Blur { sigma: 1.0 }, ops);
    }
    ops.push(pattern(9));
    let one = list_of(ops);
    let blank = list_of(vec![square_at(5.0, 5.0)]);
    let commands_of = |lists: &[&DisplayItemList]| {
        let mut halves = Halves::new(&gpu, &LIMITS);
        for (target, list) in (0..).zip(lists) {
            halves.record(target, list, &params).unwrap();
        }
        halves.recorder.commands()
    };
    let batch_commands = commands_of(&[&blank, &one]) - 1;
    let mut halves = Halves::new(
        &gpu,
        &GpuRasterLimits {
            batch_commands,
            ..LIMITS
        },
    );
    halves.record(0, &blank, &params).unwrap();
    let full = halves.record(1, &one, &params);
    assert_eq!(full, Err(NotRecorded::BatchFull));
    let tile = halves.finish(&gpu, &size).remove(0);
    assert!(tile == crate::playback(&blank, &params, &halves.cache).pixels);
    assert_eq!((cells(&halves), halves.images.len()), (vec![(9, 1)], 2));
    let tile = halves.draw(&gpu, &one, &params);
    let cpu = crate::playback(&one, &params, &halves.cache).pixels;
    // Blurred so often, each rounds its own way.
    assert!(farthest(&tile, &cpu) <= 12);
    assert_eq!((halves.drawn.len(), halves.images.len()), (0, 2));
}

/// One with a pattern that there is no room for at all is the CPU's, and so is
/// one with a pattern that is; nothing of either is left.
#[test]
fn a_pattern_without_room_is_the_cpus() {
    let gpu = gpu();
    let limits = GpuRasterLimits {
        image_bytes: 20 * 20 * 4,
        ..LIMITS
    };
    let mut halves = Halves::new(&gpu, &limits);
    let params = params(0.0, 0.0, 64.0, 1.0);
    let of = |op: PaintOp, side: f32| {
        let small = patterned(two_squares(), gfx::SizeF::new(4.0, 4.0), 0.0);
        let square = gfx::SizeF::new(side, side);
        list_of(vec![
            small,
            patterned(recorded(vec![op], side), square, 0.0),
        ])
    };
    let cleared = cpus_alone(RectF::new(0.0, 0.0, 3.0, 3.0));
    for list in [of(square_at(0.0, 0.0), 21.0), of(cleared, 9.0)] {
        assert_eq!(halves.record(0, &list, &params), Err(NotRecorded::CpuOnly));
        assert_eq!(halves.finish(&gpu, &[]), Vec::<Vec<u8>>::new());
        assert_eq!((halves.drawn.len(), halves.images.len()), (0, 0));
    }
    let list = of(square_at(0.0, 0.0), 19.0);
    let tile = halves.draw(&gpu, &list, &params);
    let cpu = crate::playback(&list, &params, &halves.cache).pixels;
    assert!(farthest(&tile, &cpu) <= 2);
    assert_eq!((halves.drawn.len(), halves.images.len()), (2, 2));
}

/// What an image was sent as is drawn from again by later batches, which
/// neither send nor decode it; until nobody has it, and it goes.
#[test]
fn an_image_on_the_gpu_is_decoded_no_more() {
    let gpu = gpu();
    let mut halves = Halves::new(&gpu, &LIMITS);
    let image = ImageData::new(GREEN_BLUE);
    let list = |image: &ImageData, side: f32| {
        let dst = RectF::new(3.0, 3.0, side, side);
        list_of(vec![picture(image, None, dst, FilterQuality::Medium)])
    };
    let params = params(0.0, 0.0, 32.0, 1.0);
    let drawn = halves.draw(&gpu, &list(&image, 20.0), &params);
    assert_eq!(halves.cache.vello.decodes(), 1);
    assert_eq!(halves.images.len(), 1);

    halves.cache = RasterCache::default();
    let again = halves.draw(&gpu, &list(&image, 20.0), &params);
    assert!(again == drawn && drawn != vec![255; drawn.len()]);
    assert_eq!(halves.cache.vello.decodes(), 0);
    assert_eq!(halves.images.len(), 1);

    // Another level isn't there.
    halves.draw(&gpu, &list(&image, 2.0), &params);
    assert_eq!(halves.cache.vello.decodes(), 1);
    assert_eq!(halves.images.len(), 2);

    drop(image);
    halves.draw(&gpu, &list_of(vec![square_at(5.0, 5.0)]), &params);
    assert_eq!(halves.images.len(), 0);
}

/// The pixels of what was sent are let go of here, and only those: an image
/// that is yet to go stays, and what an animation's next frame is made from.
#[test]
fn what_was_sent_is_kept_there_alone() {
    let gpu = gpu();
    let mut halves = Halves::new(&gpu, &LIMITS);
    let image = ImageData::new(GREEN_BLUE);
    let moving = ImageData::new(crate::animation::tests::ANIM_WEBP_RED_BLUE);
    let waiting = ImageData::new(GREEN_BLUE);
    let dst = RectF::new(3.0, 3.0, 20.0, 20.0);
    let list = |image: &ImageData| list_of(vec![picture(image, None, dst, FilterQuality::Medium)]);
    let params = params(0.0, 0.0, 32.0, 1.0);
    let targets = [MipmapTarget::BaseOnly];
    halves.cache.predecode_image(&waiting, &targets);
    let kept = halves.cache.image_cache_bytes();

    let drawn = halves.draw(&gpu, &list(&image), &params);
    halves.draw(&gpu, &list(&moving), &params);
    assert!(halves.cache.image_cache_bytes() > kept);
    halves.recorder.let_go_of_sent(&halves.cache);
    assert_eq!(halves.cache.image_cache_bytes(), kept);
    assert!(halves.cache.is_image_ready(&waiting, targets[0]));
    assert!(!halves.cache.vello.has_image(image.id));
    assert!(!halves.cache.vello.has_image(moving.id));
    assert!(halves.cache.vello.has_animation_state(moving.id));

    let decodes = halves.cache.vello.decodes();
    assert!(halves.draw(&gpu, &list(&image), &params) == drawn);
    assert_eq!(halves.cache.vello.decodes(), decodes);
    // It was sent long ago: what is decoded of it since is somebody else's.
    halves.cache.predecode_image(&image, &targets);
    halves.recorder.let_go_of_sent(&halves.cache);
    assert!(halves.cache.is_image_ready(&image, targets[0]));
}

/// A tile that the CPU drew comes out as it is, transparent pixels and all,
/// beside one that is recorded; and what it was sent as is no other's: it goes
/// with the next batch.
#[test]
fn a_tile_of_the_cpus_is_drawn_as_it_is() {
    let gpu = gpu();
    let mut halves = Halves::new(&gpu, &LIMITS);
    let size = Size::new(48, 24);
    let mut pixels = TilePixels::new(size).unwrap();
    assert_eq!(pixels.size(), size);
    assert!(pixels.bytes().iter().all(|byte| *byte == 0));
    for (at, pixel) in pixels
        .bytes_mut()
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .enumerate()
    {
        let alpha = (at % 256) as u8;
        *pixel = [alpha / 3, alpha, alpha / 2, alpha];
    }
    let square = list_of(vec![square_at(5.0, 5.0)]);
    let params = params(0.0, 0.0, 32.0, 1.0);
    halves.record(0, &square, &params).unwrap();
    halves.recorder.record_pixels(1, &pixels).unwrap();
    let drawn = halves.finish(&gpu, &[Size::new(32, 32), size]);
    assert_eq!(drawn[0], play_square());
    assert_eq!(drawn[1], pixels.bytes());
    assert_eq!(halves.images.len(), 1);
    halves.draw(&gpu, &square, &params);
    assert!(halves.images.is_empty());

    assert!(TilePixels::new(Size::new(1, 65536)).is_none());
}

/// There is no more room for those than for images, in a batch or at all.
#[test]
fn tiles_of_the_cpus_stay_within_the_images() {
    let limits = GpuRasterLimits {
        image_bytes: 32 * 32 * 4,
        ..LIMITS
    };
    let mut recorder = TileRecorder::new(&limits);
    let tile = |side| TilePixels::new(Size::new(side, side)).unwrap();
    recorder.record_pixels(0, &tile(32)).unwrap();
    let full = Err(NotRecorded::BatchFull);
    assert_eq!(recorder.record_pixels(1, &tile(32)), full);
    recorder.finish(&mut Vec::new());
    recorder.record_pixels(0, &tile(32)).unwrap();
    let changes = recorder.finish(&mut Vec::new());
    assert_eq!((changes.gone.len(), changes.new.len()), (1, 1));
    let too_large = Err(NotRecorded::CpuOnly);
    assert_eq!(recorder.record_pixels(0, &tile(33)), too_large);

    // A batch is sent before that, once it has a sixteenth.
    let mut recorder = TileRecorder::new(&GpuRasterLimits {
        image_bytes: 32 * limits.image_bytes,
        ..limits
    });
    for target in 0..3 {
        recorder.record_pixels(target, &tile(32)).unwrap();
    }
    assert_eq!(recorder.record_pixels(3, &tile(32)), full);

    // One that isn't drawn isn't sent either.
    let mut recorder = TileRecorder::new(&GpuRasterLimits {
        batch_commands: 1,
        ..limits
    });
    let too_large = Err(NotRecorded::TooLarge);
    assert_eq!(recorder.record_pixels(0, &tile(32)), too_large);
    assert!(recorder.finish(&mut Vec::new()).new.is_empty());
}

/// An image that isn't one, or has no pixels, is not drawn, and the rest of
/// its tile is.
#[test]
fn an_image_that_isnt_one_is_left_out() {
    let gpu = gpu();
    let mut halves = Halves::new(&gpu, &LIMITS);
    let dst = RectF::new(0.0, 0.0, 20.0, 20.0);
    let broken = ImageData::new(&b"not an image"[..]);
    let empty = ImageData::decoded(Size::new(0, 5), Vec::new());
    let list = list_of(vec![
        picture(&broken, None, dst, FilterQuality::Medium),
        picture(&empty, None, dst, FilterQuality::Medium),
        square_at(5.0, 5.0),
    ]);
    let drawn = halves.draw(&gpu, &list, &params(0.0, 0.0, 32.0, 1.0));
    assert_eq!(drawn, play_square());
    assert!(halves.images.is_empty());
}

/// While images may not be decoded, one that is on the GPU is drawn and
/// another left out, and told of; and only that is to be decoded ahead.
#[test]
fn an_image_not_on_the_gpu_is_left_for_later() {
    let gpu = gpu();
    let skip = PlaybackOptions {
        skip_uncached_images: true,
    };
    let image = ImageData::new(big_valid_png(64, 64, 255, 0, 0));
    let dst = RectF::new(3.0, 3.0, 20.0, 20.0);
    let draw = picture(&image, None, dst, FilterQuality::Medium);
    let pattern = PaintOp::DrawRect {
        rect: dst,
        flags: PaintFlags::shader(PaintShader::from(TiledShader {
            image: ShaderImage::Image(image.clone()),
            ..image_shader(dst, gfx::SizeF::new(0.0, 0.0), true)
        })),
    };
    let params = params(0.0, 0.0, 32.0, 1.0);
    let target = MipmapTarget::TargetPixels(20, 20);
    for op in [draw, pattern] {
        let mut halves = Halves::new(&gpu, &LIMITS);
        let list = list_of(vec![square_at(5.0, 5.0), op]);
        let skipped = halves.record_with(0, &list, &params, skip).unwrap();
        let [request] = &skipped[..] else {
            panic!("{skipped:?}");
        };
        assert_eq!(
            (request.image.id, &request.targets[..]),
            (image.id, &[target][..])
        );
        assert!(!halves.recorder.images().has(&image, target));
        assert_eq!(halves.finish(&gpu, &[Size::new(32, 32)])[0], play_square());

        // Decoded, it is drawn; and then without being so.
        halves.cache.predecode_image(&image, &[target]);
        let mut drawn = Vec::new();
        for _ in 0..2 {
            let skipped = halves.record_with(0, &list, &params, skip).unwrap();
            assert!(skipped.is_empty());
            assert!(halves.recorder.images().has(&image, target));
            drawn.push(halves.finish(&gpu, &[Size::new(32, 32)]).remove(0));
            halves.cache = RasterCache::default();
        }
        assert!(drawn[0] == drawn[1] && drawn[0] != play_square());
        assert_eq!(halves.cache.vello.image_count(), 0);

        let (ops, cache) = (crate::ops_for(&list, &params), &halves.cache);
        let all = |on_gpu| crate::collect_uncached_images(&list, &ops, &params, cache, on_gpu);
        assert_eq!(all(None).len(), 1);
        assert!(all(Some(&halves.recorder)).is_empty());
        let frame = |frame, on_gpu| {
            let wanted = [(image.id, frame)];
            crate::collect_uncached_images_for_frames(&list, &ops, &params, cache, on_gpu, &wanted)
        };
        assert_eq!(frame(0, None).len(), 1);
        assert!(frame(0, Some(&halves.recorder)).is_empty());
        assert_eq!(frame(1, Some(&halves.recorder)).len(), 1);
    }
}

/// A batch ends where its images have no room, or have come to a sixteenth
/// of it; a tile whose own are too many, or one too large, is the CPU's.
#[test]
fn a_batch_ends_where_images_have_no_room() {
    let gpu = gpu();
    let image = |side: u32| {
        let pixels = [0, 0, 255, 255].repeat((side * side) as usize);
        ImageData::decoded(Size::new(side, side), pixels)
    };
    let list = |images: &[&ImageData]| {
        let dst = RectF::new(0.0, 0.0, 32.0, 32.0);
        let draw = |image: &&ImageData| picture(image, None, dst, FilterQuality::Low);
        list_of(images.iter().map(draw).collect())
    };
    let params = params(0.0, 0.0, 32.0, 1.0);
    let blue = [0, 0, 255, 255].repeat(32 * 32);
    let limits = |image_bytes, images| GpuRasterLimits {
        image_bytes,
        images,
        ..LIMITS
    };
    let (a, b, c) = (image(16), image(16), image(16));

    // Two fit.
    for limits in [limits(2 * 1024, 64), limits(1 << 20, 2)] {
        let mut halves = Halves::new(&gpu, &limits);
        // Not ended for the sixteenth.
        let few = limits.image_bytes == 1 << 20;
        if few {
            halves.record(0, &list(&[&a, &b]), &params).unwrap();
        } else {
            halves.draw(&gpu, &list(&[&a, &b]), &params);
            halves.record(0, &list(&[&a, &b]), &params).unwrap();
        }
        assert_eq!(
            halves.record(1, &list(&[&c]), &params),
            Err(NotRecorded::BatchFull)
        );
        assert_eq!(halves.finish(&gpu, &[Size::new(32, 32)])[0], blue);
        assert_eq!(halves.draw(&gpu, &list(&[&c]), &params), blue);
        assert_eq!(halves.images.len(), 2);
        let all = list(&[&a, &b, &c]);
        for _ in 0..2 {
            assert_eq!(halves.record(0, &all, &params), Err(NotRecorded::TooLarge));
        }
        assert_eq!(halves.draw(&gpu, &list(&[&a, &b]), &params), blue);
    }

    // One is a sixteenth, and one pixel more than one is past it.
    let mut halves = Halves::new(&gpu, &limits(16 * 1024, 64));
    halves.record(0, &list(&[&a]), &params).unwrap();
    halves.record(1, &list(&[&a, &image(1)]), &params).unwrap();
    let more = halves.record(2, &list(&[&a]), &params);
    assert_eq!(more, Err(NotRecorded::BatchFull));
    halves.finish(&gpu, &[Size::new(32, 32); 2]);
    halves.record(0, &list(&[&a, &b]), &params).unwrap();
    halves.record(1, &list(&[&a, &b]), &params).unwrap();

    // With one that can't be drawn, those after it aren't decoded.
    let long = ImageData::decoded(Size::new(2049, 1), vec![255; 2049 * 4]);
    let mut halves = Halves::new(&gpu, &LIMITS);
    let recorded = halves.record(0, &list(&[&long, &ImageData::new(GREEN_BLUE)]), &params);
    assert_eq!(recorded, Err(NotRecorded::CpuOnly));
    assert_eq!(halves.cache.vello.image_count(), 1);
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
        let (cache, options) = (RasterCache::default(), PlaybackOptions::default());
        let recorded = recorder.record(0, &list, &[0], &params, &cache, options);
        recorded.map(|_| ())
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
        layer_size: (32, 32),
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
    let pixels = TilePixels::new(Size::new(1, 1)).unwrap();
    let recorded = halves.recorder.record_pixels(1, &pixels);
    assert_eq!(recorded, Err(NotRecorded::Broken));
    assert!(format!("{:?}", halves.recorder).contains("broken: true"));
    let mut halves = Halves::new(&gpu, &LIMITS);
    assert_eq!(halves.draw(&gpu, &list, &params), play_square());
}
