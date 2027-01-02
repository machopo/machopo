//! Batches that `raster` records with the limits that both ends share, drawn on
//! the process's adapter, and held to what the CPU draws.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use bytes::Bytes;
use compositor_paint::{
    DisplayItemList, FilterQuality, PaintFlags, PaintOp, ShaderImage, TiledShader,
};
use gfx::{
    Affine, Color, FontData, ImageData, PointF, RectF, Size, SizeF, TextureBacking, Vector2dF,
    VideoRotation,
};
use protocol::SharedBuffer;
use protocol::frame_sink_channel::TILE_REGION_LEN;
use protocol::gpu_raster::{
    CanvasRead, GpuRasterClient, IMAGE_MEMORY_PER_CLIENT, LentPicture, MAX_BATCH_IMAGES,
    MAX_BATCH_LENT, MAX_BATCH_VIDEOS, MAX_IMAGES, MAX_READ_BYTES, TilePart,
};
use protocol::viz::{MAX_TEXTURE_SIZE, Mailbox};
use protocol::webgl::VideoConversion;
use raster::{
    CanvasDrawing, DrawnImage, GpuRasterLimits, ImageChanges, LentImage, NewImage, PlaybackOptions,
    PlaybackParams, RasterCache, TileRecorder,
};

use super::*;
use crate::display::DirectRenderer;
use crate::gpu_context::Tolerating;
use crate::picture_reader::PictureToRead;
use crate::wgpu_renderer::drawing_tests::video::decoded::{
    Later, Textures, on_gpu_till, surrounded,
};
use crate::wgpu_renderer::drawing_tests::video::{ALL_COLOR_SPACES, HD, Picture};
use crate::wgpu_renderer::{AlphaType, SurfaceOrigin, drawing_tests, shared_image_of_tile};
use crate::{CanvasReading, GpuSharedImages, WgpuRenderer};

static LATO: &[u8] = include_bytes!("../../../../resources/test_fonts/Lato-Medium.ttf");

const ONE: RecorderId = tiles_of(1);
const OTHER: RecorderId = tiles_of(2);

/// The recorder of a process's tiles.
const fn tiles_of(process: u64) -> RecorderId {
    RecorderId {
        process: ChildProcessId(process),
        recorder: RasterRecorder::Tiles,
    }
}

/// Longer than the shaders take to compile on a machine as busy as it gets.
const TIMEOUT: Duration = Duration::from_secs(60);

/// What a recorder is made with.
fn limits(recorder: RasterRecorder) -> GpuRasterLimits {
    GpuRasterLimits {
        max_texture_side: MAX_TEXTURE_SIZE.try_into().unwrap(),
        glyph_pages: GLYPH_PAGES,
        glyph_page_side: GLYPH_PAGE_SIDE,
        layer_textures: LAYER_TEXTURES,
        layer_size: recorder.layer_size(),
        batch_commands: MAX_BATCH_COMMANDS,
        batch_bytes: MAX_BATCH_BYTES,
        image_bytes: IMAGE_MEMORY_PER_CLIENT.try_into().unwrap(),
        images: MAX_IMAGES,
        batch_images: MAX_BATCH_IMAGES,
        batch_lent: MAX_BATCH_LENT,
        batch_videos: MAX_BATCH_VIDEOS,
    }
}

/// A renderer process: what records its tiles, and whether it has yet to.
struct Process {
    id: RecorderId,
    recorder: TileRecorder,
    first: bool,
    cache: RasterCache,
}

impl Process {
    fn new(id: RecorderId) -> Self {
        Self::with(id, &limits(id.recorder))
    }

    fn with(id: RecorderId, limits: &GpuRasterLimits) -> Self {
        Self {
            id,
            recorder: TileRecorder::new(limits),
            first: true,
            cache: RasterCache::default(),
        }
    }

    /// The words of a batch of `tiles`, and what is done before it is drawn.
    fn batch(&mut self, tiles: &[(&DisplayItemList, PlaybackParams)]) -> (Vec<u32>, ImageChanges) {
        let options = PlaybackOptions::default();
        for (target, (list, params)) in (0..).zip(tiles) {
            let ops = raster::ops_for(list, params);
            self.recorder
                .record(target, list, &ops, params, &self.cache, options)
                .unwrap();
        }
        let mut words = Vec::new();
        let images = self.recorder.finish(&mut words);
        (words, images)
    }

    /// Has `renderer` draw `tiles`, a batch of this one's.
    fn draw(
        &mut self,
        renderer: &mut WgpuRenderer,
        tiles: &[(&DisplayItemList, PlaybackParams)],
    ) -> Result<Vec<SharedImageHandle>, TilesNotDrawn> {
        let (words, images) = self.batch(tiles);
        let sizes: Vec<_> = tiles
            .iter()
            .map(|(_, params)| raster::playback_size(params))
            .collect();
        if std::mem::take(&mut self.first) {
            assert!(renderer.before_tiles(self.id, BeforeTiles::Begin));
        }
        self.send(renderer, &images);
        let drawn = draw_images(renderer, self.id, &sizes, &its_own(&images), &words)?;
        Ok(drawn.into_iter().map(Option::unwrap).collect())
    }

    /// Has `renderer` do what `images` says, a region at a time.
    fn send(&self, renderer: &mut WgpuRenderer, images: &ImageChanges) {
        let gone = BeforeTiles::LetGoOfImages(images.gone.clone());
        assert!(renderer.before_tiles(self.id, gone));
        for (parts, pixels) in in_regions(&images.new) {
            let images = BeforeTiles::Images { parts, pixels };
            assert!(renderer.before_tiles(self.id, images));
        }
    }

    /// What the CPU draws `list` as.
    fn on_cpu(&self, list: &DisplayItemList, params: &PlaybackParams) -> Vec<u8> {
        raster::playback(list, params, &self.cache).pixels
    }
}

/// Those of `images` that the batch draws itself.
fn its_own(images: &ImageChanges) -> Vec<BatchImage> {
    let image = |image: &DrawnImage| BatchImage {
        image: image.id,
        size: image.size,
        after: image.after,
    };
    images.drawn.iter().map(image).collect()
}

/// The images' rows in regions, each with as many as it has room for.
fn in_regions(images: &[NewImage]) -> Vec<(Vec<ImagePart>, SharedBuffer)> {
    let mut regions = Vec::new();
    let (mut parts, mut pixels) = (Vec::new(), Vec::new());
    for image in images {
        let (size, row) = (image.size(), image.size().width as usize * 4);
        let mut left = image.pixels();
        while !left.is_empty() {
            let rows = (TILE_REGION_LEN - pixels.len()) / row;
            let (now, after) = left.split_at(left.len().min(rows * row));
            if !now.is_empty() {
                parts.push(ImagePart {
                    image: image.id(),
                    size,
                    rows: (now.len() / row).try_into().unwrap(),
                });
                pixels.extend_from_slice(now);
            }
            left = after;
            if !left.is_empty() {
                pixels.resize(TILE_REGION_LEN, 0xA5);
                let full = Bytes::from(std::mem::take(&mut pixels)).into();
                regions.push((std::mem::take(&mut parts), full));
            }
        }
    }
    if !parts.is_empty() {
        regions.push((parts, Bytes::from(pixels).into()));
    }
    regions
}

/// `words` in regions as they are sent, each of them as long as the others, the last
/// with what was there before.
fn regions(words: &[u32]) -> Vec<SharedBuffer> {
    let region = |bytes: &[u8]| {
        let mut region = bytes.to_vec();
        region.resize(TILE_REGION_LEN, 0xA5);
        Bytes::from(region).into()
    };
    bytemuck::cast_slice::<u32, u8>(words)
        .chunks(TILE_REGION_LEN)
        .map(region)
        .collect()
}

/// A tile, all of which is drawn.
fn whole(size: Size) -> TileToDraw<'static> {
    TileToDraw {
        size,
        over: DrawnOver::Nothing,
        was: None,
    }
}

/// A tile of which `rect` is drawn, over `was` if that is there.
fn part_of(size: Size, rect: gfx::Rect, was: Option<&SharedImageHandle>) -> TileToDraw<'_> {
    let of = Mailbox(1);
    TileToDraw {
        size,
        over: DrawnOver::Part(TilePart { of, rect }),
        was,
    }
}

fn draw_words(
    renderer: &mut WgpuRenderer,
    of: RecorderId,
    sizes: &[Size],
    words: &[u32],
) -> Result<Vec<SharedImageHandle>, TilesNotDrawn> {
    let tiles: Vec<_> = sizes.iter().copied().map(whole).collect();
    let drawn = draw_parts(renderer, of, &tiles, words)?;
    Ok(drawn.into_iter().map(Option::unwrap).collect())
}

/// As [`draw_words`], with `images` drawn among the tiles.
fn draw_images(
    renderer: &mut WgpuRenderer,
    of: RecorderId,
    sizes: &[Size],
    images: &[BatchImage],
    words: &[u32],
) -> Result<Vec<Option<SharedImageHandle>>, TilesNotDrawn> {
    renderer.draw_tiles(Tiles {
        of,
        tiles: &sizes.iter().copied().map(whole).collect::<Vec<_>>(),
        images,
        lent: &[],
        videos: Vec::new(),
        words: words.len().try_into().unwrap(),
        commands: regions(words),
    })
}

/// As [`draw_words`], of `tiles` that may have been there before.
fn draw_parts(
    renderer: &mut WgpuRenderer,
    of: RecorderId,
    tiles: &[TileToDraw<'_>],
    words: &[u32],
) -> Result<Vec<Option<SharedImageHandle>>, TilesNotDrawn> {
    renderer.draw_tiles(Tiles {
        of,
        tiles,
        images: &[],
        lent: &[],
        videos: Vec::new(),
        words: words.len().try_into().unwrap(),
        commands: regions(words),
    })
}

/// As [`draw_words`], of a process that begins anew.
fn draw_anew(
    renderer: &mut WgpuRenderer,
    of: RecorderId,
    sizes: &[Size],
    words: &[u32],
) -> Result<Vec<SharedImageHandle>, TilesNotDrawn> {
    assert!(renderer.before_tiles(of, BeforeTiles::Begin));
    draw_words(renderer, of, sizes, words)
}

/// A renderer whose shaders for tiles are compiled.
fn renderer(images: &Arc<GpuSharedImages>) -> WgpuRenderer {
    let mut renderer = WgpuRenderer::offscreen(Size::new(8, 8), images.clone()).unwrap();
    assert!(renderer.compiling().is_none());
    renderer.open_gpu_raster(GpuRasterDrivers::Any);
    compiled(&mut renderer);
    renderer
}

fn compiled(renderer: &mut WgpuRenderer) {
    let compiling = renderer.compiling().expect("its shaders are compiled");
    let over = compiling.recv_timeout(TIMEOUT);
    assert_eq!(over, Err(crossbeam_channel::RecvTimeoutError::Disconnected));
    assert!(renderer.compiled());
    assert!(renderer.compiling().is_none());
}

/// Whether `drawn` is what the CPU drew, but for how each rounds.
fn assert_is(images: &GpuSharedImages, drawn: &SharedImageHandle, expected: &[u8]) {
    let off = off(images, drawn, expected);
    assert!(off <= 2, "{off}");
}

/// The most that `drawn` differs from `expected`.
fn off(images: &GpuSharedImages, drawn: &SharedImageHandle, expected: &[u8]) -> u8 {
    let rows = crate::picture_reader::read_rows(&images.gpu().unwrap(), drawn, 0, usize::MAX);
    let bytes = rows.unwrap().bytes;
    assert_eq!(bytes.len(), expected.len());
    let off = bytes.iter().zip(expected).map(|(a, b)| a.abs_diff(*b));
    off.max().unwrap()
}

fn params(x: f32, y: f32, width: f32, height: f32) -> PlaybackParams {
    PlaybackParams {
        content_rect: RectF::new(x, y, width, height),
        contents_scale: Vector2dF::new(1.0, 1.0),
        clear_color: Color::TRANSPARENT,
    }
}

fn list(ops: Vec<PaintOp>) -> DisplayItemList {
    let mut list = DisplayItemList::new();
    for op in ops {
        list.push_op(op);
    }
    list.finalize();
    list
}

fn square(color: Color) -> PaintOp {
    PaintOp::DrawRect {
        rect: RectF::new(4.0, 4.0, 20.0, 20.0),
        flags: PaintFlags::fill(color),
    }
}

/// Some text, whose upper side is about at `y`.
fn glyphs(size: f32, y: f32, color: Color) -> PaintOp {
    PaintOp::DrawGlyphs {
        font: FontData {
            bytes: Arc::new(LATO.to_vec()),
            index: 0,
            id: 1,
        },
        size,
        glyphs: (30..38).collect::<Vec<u16>>().into(),
        positions: (0..8_u8)
            .map(|n| PointF::new(2.0 + 9.0 * f32::from(n), y + size))
            .collect::<Vec<_>>()
            .into(),
        rotations: Vec::new().into(),
        flags: PaintFlags::fill(color),
        embolden: false,
        skew: 0.0,
        variations: Arc::new([]),
        bounds: RectF::new(0.0, y, 120.0, 2.0 * size),
    }
}

/// A line of text and a square in a layer.
fn page(color: Color) -> DisplayItemList {
    list(vec![
        glyphs(14.0, 26.0, color),
        PaintOp::SaveLayerAlpha {
            bounds: None,
            alpha: 0.5,
        },
        square(color),
        PaintOp::Restore,
    ])
}

/// Each process's tiles are drawn as its recorder has them, each batch with the
/// glyphs of those before, whatever another's are drawn between.
#[test]
fn tiles_are_drawn_as_their_process_recorded_them() {
    let _gpu = drawing_tests::gpu();
    let images = GpuSharedImages::new();
    let mut renderer = renderer(&images);
    let pages = [page(Color::BLACK), page(Color::rgb(200, 30, 0))];
    let mut processes = [Process::new(ONE), Process::new(OTHER)];
    for round in 0..3 {
        for (process, page) in processes.iter_mut().zip(&pages) {
            let x = 4.0 * round as f32;
            let tiles = [
                (page, params(x, 0.0, 64.0, 64.0)),
                (page, params(10.0, 20.0, 33.0, 17.0)),
            ];
            let drawn = process.draw(&mut renderer, &tiles).unwrap();
            assert_eq!(drawn.len(), 2);
            for (drawn, (page, params)) in drawn.iter().zip(&tiles) {
                assert_is(&images, drawn, &process.on_cpu(page, params));
            }
        }
    }
}

/// A [`GpuRaster`] by itself, whose shaders are compiled, and what it draws on.
fn raster(images: &Arc<GpuSharedImages>) -> (GpuRaster, Arc<GpuContext>) {
    let _renderer = renderer(images);
    let (mut raster, gpu) = (GpuRaster::default(), images.gpu().unwrap());
    raster.open(&gpu, GpuRasterDrivers::Any);
    assert!(raster.compiled());
    (raster, gpu)
}

/// Has `raster` draw a batch of `process`'s: `page`, 64 pixels wide and high.
fn draw_page(
    raster: &mut GpuRaster,
    gpu: &GpuContext,
    process: &mut Process,
    page: &DisplayItemList,
) -> SharedImageHandle {
    let (words, images) = process.batch(&[(page, params(0.0, 0.0, 64.0, 64.0))]);
    let gone = BeforeTiles::LetGoOfImages(images.gone.clone());
    let new = in_regions(&images.new);
    let new = new
        .into_iter()
        .map(|(parts, pixels)| BeforeTiles::Images { parts, pixels });
    for before in [gone].into_iter().chain(new) {
        assert!(raster.before_tiles(gpu, process.id, before));
    }
    let tiles = Tiles {
        of: process.id,
        tiles: &[whole(Size::new(64, 64))],
        images: &its_own(&images),
        lent: &[],
        videos: Vec::new(),
        words: words.len().try_into().unwrap(),
        commands: regions(&words),
    };
    raster.draw(gpu, tiles).unwrap().remove(0).unwrap()
}

/// What a recorder's batches are drawn with is counted, as large as it has grown; what
/// they draw is apart from it, a canvas's picture as a canvas's.
#[test]
fn what_batches_are_drawn_with_is_counted() {
    let _gpu = drawing_tests::gpu();
    let (mut raster, gpu) = raster(&GpuSharedImages::new());
    for (of, kind) in [(ONE, Kind::Tiles), (CANVASES, Kind::Canvases)] {
        let counted = |raster: &GpuRaster| {
            let Drawn {
                player, counted, ..
            } = &raster.clients[&of];
            assert_eq!(counted.kind(), Kind::Raster);
            assert_eq!(counted.bytes(), player.gpu_bytes());
            counted.bytes()
        };
        assert!(raster.before_tiles(&gpu, of, BeforeTiles::Begin));
        let before = counted(&raster);
        assert!(before > 0);
        let process = &mut Process::new(of);
        let drawn = draw_page(&mut raster, &gpu, process, &page(Color::BLACK));
        // The first page of glyphs, and a texture for the layer.
        let glyphs = u64::from(GLYPH_PAGE_SIDE) * u64::from(GLYPH_PAGE_SIDE) * 4;
        assert!(counted(&raster) > before + glyphs);
        let drawn = uploaded(&gpu, &drawn).unwrap();
        assert_eq!(drawn.texture.counted(), Some((kind, 64 * 64 * 4)));
    }
}

/// An image is counted for as long as there is one to draw with, whether it was sent or a
/// batch drew it.
#[test]
fn images_are_counted_till_they_are_let_go_of() {
    let _gpu = drawing_tests::gpu();
    let (mut raster, gpu) = raster(&GpuSharedImages::new());
    assert!(raster.before_tiles(&gpu, ONE, BeforeTiles::Begin));
    let counted = |raster: &GpuRaster| {
        let own = raster.clients[&ONE].images.own.values();
        let mut counted: Vec<_> = own
            .map(|texture| {
                let (kind, bytes) = texture.counted().unwrap();
                assert_eq!(
                    (kind, bytes),
                    (Kind::Images, crate::gpu_texture::bytes(texture))
                );
                bytes
            })
            .collect();
        counted.sort_unstable();
        counted
    };
    let process = &mut Process::new(ONE);
    let shown = list(vec![shown(&picture(Size::new(50, 40), 1), 2.0, 3.0)]);
    let repeated = list(vec![pattern(20.0, Color::BLACK)]);
    draw_page(&mut raster, &gpu, process, &shown);
    assert_eq!(counted(&raster), [50 * 40 * 4]);
    draw_page(&mut raster, &gpu, process, &repeated);
    let both = counted(&raster);
    assert!(both.len() == 2 && both.contains(&(50 * 40 * 4)), "{both:?}");
    // Each goes as the next batch is recorded.
    drop(shown);
    let plain = page(Color::BLACK);
    draw_page(&mut raster, &gpu, process, &plain);
    assert_eq!(counted(&raster).len(), 1);
    drop(repeated);
    draw_page(&mut raster, &gpu, process, &plain);
    assert!(counted(&raster).is_empty());
}

/// A batch that builds on one that isn't there isn't drawn, nor any after it,
/// till one that begins anew: with no player yet, one let go of, or one whose
/// process's channel was over.
#[test]
fn a_batch_without_those_before_it_isnt_drawn() {
    let _gpu = drawing_tests::gpu();
    let images = GpuSharedImages::new();
    let mut renderer = renderer(&images);
    let page = page(Color::BLACK);
    let tiles = [(&page, params(0.0, 0.0, 64.0, 64.0))];
    let mut other = Process::new(OTHER);
    other.draw(&mut renderer, &tiles).unwrap();
    let forgets: [fn(&mut WgpuRenderer); 3] = [
        |_| {},
        |renderer| assert!(renderer.before_tiles(ONE, BeforeTiles::LetGo)),
        |renderer| renderer.no_more_tiles(ONE.process, NoMoreTiles::Gone),
    ];
    let mut process = Process::new(ONE);
    process.first = false;
    for forget in forgets {
        forget(&mut renderer);
        for _ in 0..2 {
            let drawn = process.draw(&mut renderer, &tiles);
            assert_eq!(drawn.err(), Some(TilesNotDrawn::Dropped));
        }
        process = Process::new(ONE);
        for _ in 0..2 {
            let drawn = process.draw(&mut renderer, &tiles).unwrap();
            assert_is(&images, &drawn[0], &process.on_cpu(&page, &tiles[0].1));
        }
    }
    // Nothing of the other's went.
    other.draw(&mut renderer, &tiles).unwrap();
}

/// A picture of `size` that no other is as.
fn picture(size: Size, seed: u8) -> ImageData {
    let of = |x: u32, y: u32| [(x * 5) as u8, (y * 3) as u8, seed, 255];
    let pixels = (0..size.height).flat_map(|y| (0..size.width).flat_map(move |x| of(x, y)));
    ImageData::decoded(size, pixels.collect())
}

/// `image` as large as it is, its upper left corner at `(x, y)`.
fn shown(image: &ImageData, x: f32, y: f32) -> PaintOp {
    let size = image.decoded.unwrap();
    let (width, height) = (size.width as f32, size.height as f32);
    PaintOp::DrawImage {
        image: image.clone(),
        src: None,
        dst: RectF::new(x, y, width, height),
        filter: FilterQuality::Low,
        flags: None,
    }
}

/// Images are drawn with once all of their rows have come, however those are
/// divided: some are longer than a region, and more of them than wait for a batch.
/// Those that came for one batch are there for the next, whatever goes, and a
/// process's are its own.
#[test]
fn tiles_are_drawn_with_the_images_sent_before_them() {
    let _gpu = drawing_tests::gpu();
    let images = GpuSharedImages::new();
    let mut renderer = renderer(&images);
    let sizes = [(3, 2), (700, 300), (5, 90), (1900, 1300), (31, 1)];
    let pages = [7, 9].map(|seed| {
        let pictures = sizes.map(|(width, height)| picture(Size::new(width, height), seed));
        let at = [
            (4.0, 3.0),
            (9.0, 11.0),
            (30.0, 7.0),
            (60.0, 20.0),
            (3.0, 1.0),
        ];
        let shown = pictures
            .iter()
            .zip(at)
            .map(|(picture, (x, y))| shown(picture, x, y));
        (list(shown.collect()), pictures)
    });
    let bytes: u32 = sizes.iter().map(|(width, height)| 4 * width * height).sum();
    assert!(bytes as usize > MAX_WAITING_BYTES);
    let mut processes = [Process::new(ONE), Process::new(OTHER)];
    let views = [(0.0, 0.0), (650.0, 250.0), (1700.0, 1064.0)];
    for (x, y) in views {
        for (process, (page, _)) in processes.iter_mut().zip(&pages) {
            let tiles = [(page, params(x, y, 256.0, 256.0))];
            let drawn = process.draw(&mut renderer, &tiles).unwrap();
            assert_is(&images, &drawn[0], &process.on_cpu(page, &tiles[0].1));
        }
    }
    // The one that nobody has any more goes, and the others stay.
    let [(page, mut pictures), _] = pages;
    drop(page);
    pictures[1] = picture(Size::new(80, 70), 11);
    let page = list(vec![
        shown(&pictures[1], 5.0, 6.0),
        shown(&pictures[2], 90.0, 3.0),
    ]);
    let tiles = [(&page, params(0.0, 0.0, 128.0, 128.0))];
    let process = &mut processes[0];
    for goes in [true, false] {
        let (words, changes) = process.batch(&tiles);
        assert_eq!(!changes.gone.is_empty(), goes);
        process.send(&mut renderer, &changes);
        let drawn = draw_words(&mut renderer, ONE, &[Size::new(128, 128)], &words).unwrap();
        assert_is(&images, &drawn[0], &process.on_cpu(&page, &tiles[0].1));
    }
}

/// Tiles of an image that isn't there, or not all of it, or not any more, or that
/// only another process has, are their process's fault.
#[test]
fn tiles_of_images_that_arent_there_are_refused() {
    let _gpu = drawing_tests::gpu();
    let images = GpuSharedImages::new();
    let mut renderer = renderer(&images);
    let page = list(vec![shown(&picture(Size::new(9, 8), 1), 2.0, 3.0)]);
    let tiles = [(&page, params(0.0, 0.0, 16.0, 16.0))];
    let size = Size::new(16, 16);
    let mut other = Process::new(OTHER);
    other.draw(&mut renderer, &tiles).unwrap();
    let (words, changes) = Process::new(ONE).batch(&tiles);
    let [(parts, pixels)] = &in_regions(&changes.new)[..] else {
        panic!("one region has it");
    };
    let sent = |rows| BeforeTiles::Images {
        parts: vec![ImagePart { rows, ..parts[0] }],
        pixels: pixels.clone(),
    };
    let gone = || BeforeTiles::LetGoOfImages(vec![parts[0].image]);
    for (n, (before, is_there)) in (10..).zip([
        (vec![], false),
        (vec![sent(7)], false),
        (vec![sent(7), sent(1)], true),
        (vec![sent(8)], true),
        (vec![sent(8), gone()], false),
        (vec![sent(8), BeforeTiles::Begin], false),
    ]) {
        let id = tiles_of(n);
        assert!(renderer.before_tiles(id, BeforeTiles::Begin));
        for what in before {
            assert!(renderer.before_tiles(id, what));
        }
        let drawn = draw_words(&mut renderer, id, &[size], &words);
        let why = (!is_there).then_some(TilesNotDrawn::Invalid);
        assert_eq!(drawn.err(), why, "{n}");
    }
}

/// A record of `side`, a square of which is of `color`, all over a tile.
fn pattern(side: f32, color: Color) -> PaintOp {
    let mut record = DisplayItemList::record();
    record.push(square(color), None);
    record.finalize();
    let shader = TiledShader {
        image: ShaderImage::Record {
            record: Arc::new(record),
            size: SizeF::new(40.0, 40.0),
        },
        tile: RectF::new(1.0, 2.0, side, side),
        spacing: SizeF::new(0.0, 0.0),
        repeat_x: true,
        repeat_y: true,
        transform: Affine::IDENTITY,
        filter: FilterQuality::Medium,
        decal: false,
    };
    PaintOp::DrawRect {
        rect: RectF::new(0.0, 0.0, 128.0, 128.0),
        flags: PaintFlags::shader(shader),
    }
}

/// What a pattern repeats is drawn by the batch that first has it, among its tiles,
/// and is there for those after it, till it is let go of.
#[test]
fn a_batch_draws_images_for_its_tiles() {
    let _gpu = drawing_tests::gpu();
    let images = GpuSharedImages::new();
    let mut renderer = renderer(&images);
    let mut process = Process::new(ONE);
    let red = list(vec![pattern(20.0, Color::rgb(255, 0, 0))]);
    let blue = |side| list(vec![pattern(side, Color::rgb(0, 0, 255))]);
    let (one, other) = (blue(17.0), blue(16.0));
    let plain = page(Color::BLACK);
    let at = |x| params(x, 0.0, 64.0, 64.0);
    // The images that a batch draws, each after how many tiles.
    for (tiles, drawn) in [
        (
            vec![
                (&plain, at(0.0)),
                (&red, at(0.0)),
                (&red, at(9.0)),
                (&one, at(0.0)),
            ],
            vec![1, 3],
        ),
        (vec![(&red, at(0.0)), (&plain, at(64.0))], vec![]),
        (vec![(&one, at(3.0)), (&other, at(0.0))], vec![1]),
    ] {
        let (words, changes) = process.batch(&tiles);
        let own = its_own(&changes);
        let after: Vec<_> = own.iter().map(|image| image.after).collect();
        assert_eq!(after, drawn);
        if std::mem::take(&mut process.first) {
            assert!(renderer.before_tiles(ONE, BeforeTiles::Begin));
        }
        process.send(&mut renderer, &changes);
        let sizes = vec![Size::new(64, 64); tiles.len()];
        let made = draw_images(&mut renderer, ONE, &sizes, &own, &words).unwrap();
        for ((list, params), made) in tiles.iter().zip(made) {
            assert_is(&images, &made.unwrap(), &process.on_cpu(list, params));
        }
    }
    drop((red, one, other));
    let (_, changes) = process.batch(&[(&plain, at(0.0))]);
    assert_eq!(changes.gone.len(), 3);
}

/// Images that aren't where the commands have them, or that they draw with as they
/// draw them, or that the GPU doesn't make, are their process's fault, or its last.
#[test]
fn images_that_a_batch_draws_wrong_are_refused() {
    let _gpu = drawing_tests::gpu();
    let images = GpuSharedImages::new();
    let mut renderer = renderer(&images);
    let red = list(vec![pattern(20.0, Color::rgb(255, 0, 0))]);
    // As large as what the pattern repeats.
    let tiles = [(&red, params(0.0, 0.0, 20.0, 20.0))];
    let size = [Size::new(20, 20)];
    let (words, changes) = Process::new(ONE).batch(&tiles);
    let own = its_own(&changes)[0];
    let changed = |change: fn(&mut BatchImage)| {
        let mut image = own;
        change(&mut image);
        vec![image]
    };
    let too_many = vec![own, BatchImage { image: 77, ..own }];
    let (invalid, failed) = (TilesNotDrawn::Invalid, TilesNotDrawn::Failed);
    for (n, (drawn, why)) in (10..).zip([
        (vec![own], None),
        (vec![], Some(invalid)),
        (too_many, Some(invalid)),
        (changed(|own| own.image += 1), Some(invalid)),
        (changed(|own| own.size.width += 1), Some(invalid)),
        // The tile's commands draw on it, and with it.
        (changed(|own| own.after = 1), Some(failed)),
        // No texture is as large.
        (changed(|own| own.size.width = 1 << 20), Some(failed)),
    ]) {
        let process = tiles_of(n);
        assert!(renderer.before_tiles(process, BeforeTiles::Begin));
        let tolerating = (why == Some(failed)).then(Tolerating::new);
        let made = draw_images(&mut renderer, process, &size, &drawn, &words);
        drop(tolerating);
        assert_eq!(made.err(), why, "{drawn:?}");
    }
    let mut other = Process::new(OTHER);
    let drawn = other.draw(&mut renderer, &tiles).unwrap();
    assert_is(&images, &drawn[0], &other.on_cpu(&red, &tiles[0].1));
}

/// Images that the GPU doesn't make are the last of their process's, as is what it
/// is refused for: nothing of it is drawn, begun anew or not, till its channel is
/// over. Another's are.
#[test]
fn images_that_fail_are_their_processs_last() {
    let _gpu = drawing_tests::gpu();
    let images = GpuSharedImages::new();
    let mut renderer = renderer(&images);
    let page = list(vec![shown(&picture(Size::new(9, 8), 1), 2.0, 3.0)]);
    let tiles = [(&page, params(0.0, 0.0, 16.0, 16.0))];
    let mut other = Process::new(OTHER);
    other.draw(&mut renderer, &tiles).unwrap();
    let too_large = || BeforeTiles::Images {
        parts: vec![ImagePart {
            image: 7,
            size: Size::new(1 << 20, 1),
            rows: 1,
        }],
        pixels: Bytes::from(vec![0; 4 << 20]).into(),
    };
    for refused in [false, true] {
        Process::new(ONE).draw(&mut renderer, &tiles).unwrap();
        if refused {
            renderer.no_more_tiles(ONE.process, NoMoreTiles::Refused);
        } else {
            let tolerating = Tolerating::new();
            let made = renderer.before_tiles(ONE, too_large());
            drop(tolerating);
            assert!(!made);
        }
        for before in [BeforeTiles::LetGo, too_large(), BeforeTiles::Begin] {
            // Nothing is made: it would fail.
            assert!(renderer.before_tiles(ONE, before));
            let drawn = Process::new(ONE).draw(&mut renderer, &tiles);
            assert_eq!(drawn.err(), Some(TilesNotDrawn::Dropped));
        }
        renderer.no_more_tiles(ONE.process, NoMoreTiles::Gone);
    }
    let drawn = other.draw(&mut renderer, &tiles).unwrap();
    assert_is(&images, &drawn[0], &other.on_cpu(&page, &tiles[0].1));
}

/// One that begins anew has nothing of those before it, whose layers were in textures
/// larger than its are.
#[test]
fn a_batch_begun_anew_takes_the_place_of_those_before_it() {
    let _gpu = drawing_tests::gpu();
    let images = GpuSharedImages::new();
    let mut renderer = renderer(&images);
    let layer = layer();
    let large = [(&layer, params(0.0, 0.0, 2100.0, 600.0))];
    let page = page(Color::BLACK);
    let small = [(&page, params(0.0, 0.0, 64.0, 64.0))];
    for tiles in [large, small] {
        let mut process = Process::new(ONE);
        for _ in 0..2 {
            let drawn = process.draw(&mut renderer, &tiles).unwrap();
            assert_is(&images, &drawn[0], &process.on_cpu(tiles[0].0, &tiles[0].1));
        }
    }
}

/// A layer as large as its tile, however wide that is.
fn layer() -> DisplayItemList {
    list(vec![
        PaintOp::SaveLayerAlpha {
            bounds: None,
            alpha: 0.9,
        },
        PaintOp::DrawRect {
            rect: RectF::new(0.0, 0.0, 4200.0, 600.0),
            flags: PaintFlags::fill(Color::rgba(0, 0, 200, 100)),
        },
        PaintOp::Restore,
    ])
}

/// A recorder keeps to what both ends have agreed on; words that don't are refused:
/// here of one that was told that there is more room.
#[test]
fn a_batch_past_what_was_agreed_on_is_refused() {
    let _gpu = drawing_tests::gpu();
    let images = GpuSharedImages::new();
    let mut renderer = renderer(&images);
    let text = list(
        (0..12_u8)
            .map(|line| glyphs(20.0 + f32::from(line), 40.0 * f32::from(line), Color::BLACK))
            .collect(),
    );
    let agreed = limits(RasterRecorder::Tiles);
    let layer = layer();
    for (n, (limits, tiles)) in (10..).zip([
        (
            GpuRasterLimits {
                layer_size: (agreed.layer_size.0 * 2, agreed.layer_size.1 * 2),
                ..agreed
            },
            (&layer, params(0.0, 0.0, 4100.0, 8.0)),
        ),
        (
            GpuRasterLimits {
                glyph_page_side: agreed.glyph_page_side * 2,
                ..agreed
            },
            (&text, params(0.0, 0.0, 512.0, 512.0)),
        ),
    ]) {
        let id = tiles_of(n);
        let drawn = Process::with(id, &limits).draw(&mut renderer, &[tiles]);
        assert_eq!(drawn.err(), Some(TilesNotDrawn::Invalid), "{limits:?}");
    }
    // A canvas's may be as large.
    let mut canvases = Process::new(CANVASES);
    let tiles = [(&layer, params(0.0, 0.0, 4100.0, 8.0))];
    canvases.draw(&mut renderer, &tiles).unwrap();
    // No list has a recorder want so many textures for layers: the words that say how
    // many, after the scene's size and theirs, are changed.
    let (mut words, _) = Process::new(ONE).batch(&[(&layer, params(0.0, 0.0, 64.0, 64.0))]);
    let one = |words: &[u32]| words[0] == 64 << 16 | 64 && words[2..] == [0, 1, 0];
    let at = words.windows(5).position(one).unwrap();
    words[at + 2] = agreed.layer_textures.into();
    let drawn = draw_anew(&mut renderer, ONE, &[Size::new(64, 64)], &words);
    assert_eq!(drawn.err(), Some(TilesNotDrawn::Invalid));
    // As are those that say how many pages the glyph cache has, before which one a
    // glyph is drawn into and a page's size.
    let (mut words, _) = Process::new(OTHER).batch(&[(&text, params(0.0, 0.0, 64.0, 64.0))]);
    let side = u32::from(agreed.glyph_page_side);
    let at = words
        .windows(3)
        .position(|words| words == [1, 0, side << 16 | side]);
    words[at.unwrap()] = u32::from(agreed.glyph_pages) + 1;
    let drawn = draw_anew(&mut renderer, OTHER, &[Size::new(64, 64)], &words);
    assert_eq!(drawn.err(), Some(TilesNotDrawn::Invalid));
}

/// Words that no recorder writes are their process's fault, which has none of
/// its drawn from then on, begun anew or not; another's are.
#[test]
fn words_of_no_recorder_are_refused() {
    let _gpu = drawing_tests::gpu();
    let images = GpuSharedImages::new();
    let mut renderer = renderer(&images);
    let page = page(Color::BLACK);
    let tiles = [(&page, params(0.0, 0.0, 64.0, 64.0))];
    let mut process = Process::new(OTHER);
    process.draw(&mut renderer, &tiles).unwrap();
    let size = Size::new(64, 64);
    let (mut words, _) = Process::new(ONE).batch(&tiles);
    let more = [&words[..], &[0]].concat();
    let fewer = words[..words.len() - 1].to_vec();
    let mut other = words.clone();
    other[0] = u32::MAX;
    let wrong = [
        (&[size][..], Vec::new()),
        (&[size], vec![7; 100]),
        (&[size], more),
        (&[size], fewer),
        (&[size], other),
        // Another tile than was recorded, one more, and none.
        (&[Size::new(64, 65)], words.clone()),
        (&[size, size], words.clone()),
        (&[], std::mem::take(&mut words)),
    ];
    for (n, (sizes, words)) in (10..).zip(wrong) {
        let id = tiles_of(n);
        let drawn = draw_anew(&mut renderer, id, sizes, &words);
        assert_eq!(drawn.err(), Some(TilesNotDrawn::Invalid), "{n}");
        assert!(renderer.before_tiles(id, BeforeTiles::LetGo));
        for _ in 0..2 {
            let drawn = Process::new(id).draw(&mut renderer, &tiles);
            assert_eq!(drawn.err(), Some(TilesNotDrawn::Dropped), "{n}");
        }
        process.draw(&mut renderer, &tiles).unwrap();
    }
    // Words that aren't there aren't those of the batch before.
    let (words, _) = Process::new(ONE).batch(&tiles);
    draw_anew(&mut renderer, ONE, &[size], &words).unwrap();
    let of = tiles_of(20);
    assert!(renderer.before_tiles(of, BeforeTiles::Begin));
    let drawn = renderer.draw_tiles(Tiles {
        of,
        tiles: &[whole(size)],
        images: &[],
        lent: &[],
        videos: Vec::new(),
        words: words.len().try_into().unwrap(),
        commands: Vec::new(),
    });
    assert_eq!(drawn.err(), Some(TilesNotDrawn::Invalid));
}

/// What fails in drawing a process's tiles ends no one else's: there it is a
/// texture that the device doesn't make.
#[test]
fn tiles_that_fail_are_their_processs_last() {
    let _gpu = drawing_tests::gpu();
    let images = GpuSharedImages::new();
    let mut renderer = renderer(&images);
    let page = page(Color::BLACK);
    let tiles = [(&page, params(0.0, 0.0, 64.0, 64.0))];
    let mut process = Process::new(OTHER);
    process.draw(&mut renderer, &tiles).unwrap();
    let (words, _) = Process::new(ONE).batch(&tiles);
    let size = Size::new(1 << 20, 1);
    let tolerating = Tolerating::new();
    let drawn = draw_anew(&mut renderer, ONE, &[size], &words);
    drop(tolerating);
    assert_eq!(drawn.err(), Some(TilesNotDrawn::Failed));
    let drawn = Process::new(ONE).draw(&mut renderer, &tiles);
    assert_eq!(drawn.err(), Some(TilesNotDrawn::Dropped));
    let drawn = process.draw(&mut renderer, &tiles).unwrap();
    assert_is(&images, &drawn[0], &process.on_cpu(&page, &tiles[0].1));
}

/// A tile let go of gives its texture to the next of its size, which has none of
/// it; pixels that come to be copied don't take it, nor a tile theirs.
#[test]
fn a_tiles_texture_is_the_next_tiles() {
    let _gpu = drawing_tests::gpu();
    let images = GpuSharedImages::new();
    let mut renderer = renderer(&images);
    // A size no other test's have: the pool is the process's.
    let size = Size::new(41, 43);
    let pool = images.gpu().unwrap().pool.clone();
    let pooled = || pool.sizes().iter().filter(|&&s| s == size).count();
    let mut process = Process::new(ONE);
    let mut draw = |color| {
        let page = list(vec![square(color)]);
        let tiles = [(&page, params(0.0, 0.0, 41.0, 43.0))];
        let drawn = process.draw(&mut renderer, &tiles).unwrap().remove(0);
        assert_is(&images, &drawn, &process.on_cpu(&page, &tiles[0].1));
        drawn
    };
    drop(draw(Color::BLACK));
    assert_eq!(pooled(), 1);
    let pixels = [9; 41 * 43 * 4];
    let copied = images.create_shared_image(size, &pixels).unwrap();
    images.flush();
    assert_eq!(pooled(), 1, "a tile's is no upload's");
    assert_is(&images, &copied, &pixels);
    drop(copied);
    assert_eq!(pooled(), 2);
    let drawn = [Color::rgba(0, 200, 0, 100), Color::rgb(0, 0, 200)].map(&mut draw);
    assert_eq!(pooled(), 1, "an upload's is no tile's");
    drop(drawn);
    assert_eq!(pooled(), 3);
}

/// A part of a tile that is drawn is what is new of it: the rest is as it was,
/// which stays as it is.
#[test]
fn a_part_of_a_tile_is_drawn_over_what_it_was() {
    let _gpu = drawing_tests::gpu();
    let images = GpuSharedImages::new();
    let mut renderer = renderer(&images);
    let mut process = Process::new(ONE);
    let (before, after) = (page(Color::BLACK), page(Color::rgb(200, 30, 0)));
    // Sizes no other test's have: the pool is the process's.
    let size = Size::new(103, 61);
    let rects = [gfx::Rect::new(0, 0, 21, 19), gfx::Rect::new(12, 23, 71, 38)];
    let pool = images.gpu().unwrap().pool.clone();
    let pooled = |size| pool.sizes().iter().filter(|&&s| s == size).count();

    let whole = params(3.0, 0.0, 103.0, 61.0);
    let was = process.draw(&mut renderer, &[(&before, whole)]).unwrap();
    let (old, new) = (
        process.on_cpu(&before, &whole),
        process.on_cpu(&after, &whole),
    );
    let part = |rect: gfx::Rect| {
        let (x, y) = (3 + rect.x, rect.y);
        let part = params(x as f32, y as f32, rect.width as f32, rect.height as f32);
        (&after, part)
    };
    let (words, _) = process.batch(&[part(rects[0]), (&after, whole), part(rects[1])]);
    let of = |rect| part_of(size, rect, Some(&was[0]));
    let tiles = [of(rects[0]), self::whole(size), of(rects[1])];
    let drawn = draw_parts(&mut renderer, ONE, &tiles, &words).unwrap();
    let expected = |rect: gfx::Rect| {
        let mut expected = old.clone();
        let row = size.width as usize * 4;
        let columns = rect.x as usize * 4..(rect.x as usize + rect.width as usize) * 4;
        for y in rect.y as usize..rect.y as usize + rect.height as usize {
            let row = y * row + columns.start..y * row + columns.end;
            expected[row.clone()].copy_from_slice(&new[row]);
        }
        expected
    };
    let expected = [expected(rects[0]), new.clone(), expected(rects[1])];
    for (drawn, expected) in drawn.iter().zip(&expected) {
        assert_ne!(expected, &old);
        assert_is(&images, drawn.as_ref().unwrap(), expected);
    }
    assert_is(&images, &was[0], &old);
    // What the parts were drawn on is the next parts'.
    for rect in rects {
        assert_eq!(pooled(rect.size()), 1);
    }
    let (words, _) = process.batch(&[part(rects[0])]);
    let again = draw_parts(&mut renderer, ONE, &[of(rects[0])], &words).unwrap();
    assert_is(&images, again[0].as_ref().unwrap(), &expected[0]);
    assert_eq!(pooled(rects[0].size()), 1);
}

/// The recorder of the canvases of the process that has [`ONE`].
const CANVASES: RecorderId = RecorderId {
    process: ONE.process,
    recorder: RasterRecorder::Canvases,
};

/// A 2D canvas, and what the CPU draws it as.
struct Canvas {
    size: Size,
    picture: Option<SharedImageHandle>,
    pixels: Vec<u8>,
}

/// What a canvas's picture was, and what the CPU draws it as.
struct Snapshot {
    picture: SharedImageHandle,
    pixels: Vec<u8>,
}

impl TextureBacking for Snapshot {
    fn read(&self) -> Option<Vec<u8>> {
        Some(self.pixels.clone())
    }

    fn is_lost(&self) -> bool {
        false
    }
}

/// Those of the images that `ops` draw that are snapshots, each once.
fn snapshots(ops: &[PaintOp]) -> Vec<ImageData> {
    let mut all: Vec<ImageData> = Vec::new();
    for op in ops {
        compositor_paint::images_of(op, &mut |image| {
            if image.is_on_gpu() && all.iter().all(|it| it.id != image.id) {
                all.push(image.clone());
            }
        });
    }
    all
}

/// What is lent to the batch that `changes` are before.
fn lent(changes: &ImageChanges) -> Vec<Lent<'_>> {
    let mut lent = Vec::new();
    for LentImage { id, image } in &changes.lent {
        let of = image.backing::<Snapshot>().unwrap();
        lent.push(Lent {
            image: *id,
            picture: Some(&of.picture),
        });
    }
    lent
}

impl Canvas {
    fn new(size: Size) -> Self {
        Self {
            size,
            picture: None,
            pixels: vec![0; size.checked_byte_size().unwrap()],
        }
    }

    /// What is on it, for another to be drawn with.
    fn snapshot(&self) -> ImageData {
        let (picture, pixels) = (self.picture.clone().unwrap(), self.pixels.clone());
        ImageData::on_gpu(self.size, Snapshot { picture, pixels })
    }

    /// The words of a batch that draws `ops` on it, and what it is.
    fn batch(&mut self, process: &mut Process, ops: &[PaintOp]) -> (Vec<u32>, ImageChanges, u64) {
        let drawing = CanvasDrawing {
            ops,
            part: 0..ops.len(),
            size: self.size,
            opaque: false,
            has_picture: true,
            on_gpu: &snapshots(ops),
            videos: &[],
        };
        let recorded = process.recorder.record_canvas(0, &drawing, &process.cache);
        let mut words = Vec::new();
        let changes = process.recorder.finish(&mut words);
        raster::draw_into(
            &list(ops.to_vec()),
            &process.cache,
            self.size,
            false,
            &mut self.pixels,
        );
        (words, changes, recorded.unwrap().unwrap())
    }

    /// Has it be drawn with `ops`, over the picture it has.
    fn draw(&mut self, renderer: &mut WgpuRenderer, process: &mut Process, ops: &[PaintOp]) {
        let (words, changes, image) = self.batch(process, ops);
        if std::mem::take(&mut process.first) {
            assert!(renderer.before_tiles(process.id, BeforeTiles::Begin));
        }
        process.send(renderer, &changes);
        let tile = picture_over(self.size, image, self.picture.as_ref());
        let drawn = renderer.draw_tiles(Tiles {
            of: process.id,
            tiles: &[tile],
            images: &its_own(&changes),
            lent: &lent(&changes),
            videos: Vec::new(),
            words: words.len().try_into().unwrap(),
            commands: regions(&words),
        });
        self.picture = Some(drawn.unwrap().remove(0).unwrap());
    }

    fn assert_is_drawn(&self, images: &GpuSharedImages) {
        assert_is(images, self.picture.as_ref().unwrap(), &self.pixels);
    }
}

/// A canvas's next picture, over `was`, which its batch calls `image`.
fn picture_over(size: Size, image: u64, was: Option<&SharedImageHandle>) -> TileToDraw<'_> {
    let picture = Mailbox(1);
    TileToDraw {
        size,
        over: DrawnOver::Picture(LentPicture { picture, image }),
        was,
    }
}

/// A square that is a half of `color` over what there is.
fn half(x: f32, color: Color) -> PaintOp {
    let [r, g, b] = [color.r, color.g, color.b];
    PaintOp::DrawRect {
        rect: RectF::new(x, 6.0, 20.0, 20.0),
        flags: PaintFlags::fill(Color::rgba(r, g, b, 128)),
    }
}

/// A canvas's picture is drawn over the one before it, which stays as it is, by a
/// recorder that has its own glyphs and images: the tiles' of the same process may be
/// called the same.
#[test]
fn a_canvas_is_drawn_over_its_picture() {
    let _gpu = drawing_tests::gpu();
    let images = GpuSharedImages::new();
    let mut renderer = renderer(&images);
    let mut process = [ONE, CANVASES].map(Process::new);
    let [tiles, canvases] = &mut process;
    let mut canvas = Canvas::new(Size::new(80, 60));
    let shows = |seed| {
        vec![
            shown(&picture(Size::new(9, 8), seed), 40.0, 3.0),
            glyphs(14.0, 26.0, Color::BLACK),
        ]
    };
    let (page, frames) = (list(shows(200)), [shows(1), shows(2)]);
    let tile = [(&page, params(0.0, 0.0, 64.0, 64.0))];
    for (n, frame) in frames.into_iter().enumerate() {
        let drawn = tiles.draw(&mut renderer, &tile).unwrap();
        assert_is(&images, &drawn[0], &tiles.on_cpu(&page, &tile[0].1));
        let (was, before) = (canvas.picture.clone(), canvas.pixels.clone());
        let x = 4.0 + 8.0 * n as f32;
        let ops = [frame, vec![half(x, Color::rgb(0, 90, 200))]].concat();
        canvas.draw(&mut renderer, canvases, &ops);
        canvas.assert_is_drawn(&images);
        if let Some(was) = was {
            assert_ne!(before, canvas.pixels);
            assert_is(&images, &was, &before);
        }
    }
    // One goes, and the other has what it had.
    assert!(renderer.before_tiles(ONE, BeforeTiles::LetGo));
    canvas.draw(&mut renderer, canvases, &[half(50.0, Color::BLACK)]);
    canvas.assert_is_drawn(&images);
    let drawn = tiles.draw(&mut renderer, &tile);
    assert_eq!(drawn.err(), Some(TilesNotDrawn::Dropped));
}

/// Canvases are drawn with each other's pictures, as they were when they were taken, as
/// large as they are and smaller: none of their pixels are sent. What one batch is lent
/// the next may be lent again.
#[test]
fn a_canvas_is_drawn_with_anothers_picture() {
    let _gpu = drawing_tests::gpu();
    let images = GpuSharedImages::new();
    let mut renderer = renderer(&images);
    let mut process = Process::new(CANVASES);
    let sizes = [Size::new(80, 60), Size::new(64, 64)];
    let [mut one, mut other] = sizes.map(Canvas::new);
    let red = half(4.0, Color::rgb(200, 0, 0));
    one.draw(&mut renderer, &mut process, &[red]);
    for x in [30.0, 44.0] {
        let was = one.snapshot();
        let mut smaller = shown(&was, 2.0, 30.0);
        let PaintOp::DrawImage { dst, filter, .. } = &mut smaller else {
            unreachable!()
        };
        (dst.width, dst.height, *filter) = (20.0, 15.0, FilterQuality::Medium);
        let blue = half(x, Color::rgb(0, 0, 200));
        one.draw(&mut renderer, &mut process, std::slice::from_ref(&blue));
        let ops = [shown(&was, x - 30.0, 1.0), blue, smaller];
        other.draw(&mut renderer, &mut process, &ops);
        other.assert_is_drawn(&images);
        // And with that, on which it is itself.
        let back = [shown(&other.snapshot(), 8.0, 2.0)];
        one.draw(&mut renderer, &mut process, &back);
        one.assert_is_drawn(&images);
    }
}

/// How WebGL has what a page drew, upright and as its colors are multiplied or not.
type HowDrawn = (SurfaceOrigin, AlphaType, gfx::PredefinedColorSpace);

const HOW_DRAWN: [HowDrawn; 8] = {
    use AlphaType::{Premultiplied, Unpremultiplied};
    use SurfaceOrigin::{BottomLeft, TopLeft};
    use gfx::PredefinedColorSpace::{DisplayP3, Srgb};
    [
        (TopLeft, Premultiplied, Srgb),
        (BottomLeft, Premultiplied, Srgb),
        (TopLeft, Unpremultiplied, Srgb),
        (BottomLeft, Unpremultiplied, Srgb),
        (TopLeft, Premultiplied, DisplayP3),
        (BottomLeft, Premultiplied, DisplayP3),
        (TopLeft, Unpremultiplied, DisplayP3),
        (BottomLeft, Unpremultiplied, DisplayP3),
    ]
};

/// `pixels`, as WebGL has drawn them so.
fn of_webgl(
    images: &GpuSharedImages,
    size: Size,
    pixels: &[u8],
    (origin, alpha_type, color_space): HowDrawn,
) -> SharedImageHandle {
    let gpu = images.gpu().unwrap();
    let drawn = UploadedResource {
        origin,
        alpha_type,
        color_space,
        ..gpu.upload(size, pixels)
    };
    gpu.queue.submit(gpu.take_staged());
    shared_image_of_tile(&gpu, drawn)
}

/// A pixel that isn't multiplied by its alpha, as sRGB has it.
fn of_srgb([red, green, blue, alpha]: [u8; 4]) -> [u8; 4] {
    let light = [red, green, blue].map(|byte| {
        let value = f64::from(byte) / 255.0;
        if value <= 0.040_45 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    });
    let [red, green, blue] = [
        [1.224_940_2, -0.224_940_2, 0.0],
        [-0.042_057, 1.042_057, 0.0],
        [-0.019_637_6, -0.078_636, 1.098_273_6],
    ]
    .map(|of: [f64; 3]| {
        let light: f64 = of.iter().zip(light).map(|(of, light)| of * light).sum();
        let light = light.clamp(0.0, 1.0);
        let value = if light <= 0.003_130_8 {
            light * 12.92
        } else {
            1.055 * light.powf(1.0 / 2.4) - 0.055
        };
        (value * 255.0).round() as u8
    });
    [red, green, blue, alpha]
}

fn premultiplied([red, green, blue, alpha]: [u8; 4]) -> [u8; 4] {
    let by = |byte: u8| (f32::from(byte) * f32::from(alpha) / 255.0).round() as u8;
    [by(red), by(green), by(blue), alpha]
}

/// However WebGL has it, it is as 2D canvases have their pictures: its uppermost row first,
/// of sRGB, and multiplied by its alpha. Others are drawn with it then.
#[test]
fn what_webgl_drew_is_as_canvases_are() {
    let _gpu = drawing_tests::gpu();
    let images = GpuSharedImages::new();
    let mut renderer = renderer(&images);
    let mut process = Process::new(CANVASES);
    let size = Size::new(17, 6);
    // Each another, with all of one color and others that sRGB has none of.
    let pixel = |at: u32| -> [u8; 4] {
        let alpha = [255, 128, 0, 51, 254][at as usize % 5];
        let part = |times: u32| (at * times % 256) as u8;
        match at % 7 {
            0 => [255, 0, 0, alpha],
            1 => [0, 255, 0, alpha],
            _ => [part(5), part(11), part(29), alpha],
        }
    };
    let pixels: Vec<_> = (0..size.width * size.height).map(pixel).collect();
    for how @ (origin, alpha_type, color_space) in HOW_DRAWN {
        let is_multiplied = alpha_type == AlphaType::Premultiplied;
        let had = if is_multiplied {
            pixels.iter().copied().map(premultiplied).collect()
        } else {
            pixels.clone()
        };
        let drawn = of_webgl(&images, size, had.as_flattened(), how);
        let made = renderer.draw_webgl(ONE.process, &drawn, size);
        let made = made.unwrap().unwrap();
        let of_srgb = |pixel: &[u8; 4]| {
            let pixel = match color_space {
                gfx::PredefinedColorSpace::Srgb => *pixel,
                gfx::PredefinedColorSpace::DisplayP3 => of_srgb(*pixel),
            };
            premultiplied(pixel)
        };
        let mut rows: Vec<_> = pixels.chunks(size.width as usize).collect();
        if origin == SurfaceOrigin::BottomLeft {
            rows.reverse();
        }
        let wanted: Vec<_> = rows.concat().iter().map(of_srgb).collect();
        // What was multiplied by less has less of its color left.
        let of_little = is_multiplied && color_space == gfx::PredefinedColorSpace::DisplayP3;
        let off = off(&images, &made, wanted.as_flattened());
        assert!(off <= if of_little { 2 } else { 1 }, "{how:?}: {off}");

        let snapshot = Snapshot {
            picture: made,
            pixels: wanted.into_flattened(),
        };
        let image = ImageData::on_gpu(size, snapshot);
        let mut canvas = Canvas::new(Size::new(80, 60));
        let red = half(1.0, Color::rgb(200, 0, 0));
        canvas.draw(&mut renderer, &mut process, &[red, shown(&image, 4.0, 3.0)]);
        canvas.assert_is_drawn(&images);
    }
}

/// A page may have more of a color than its alpha has room for: it is all of that color then,
/// before it is one of sRGB's, as where the CPU does this.
#[test]
fn what_webgl_drew_has_no_more_than_all_of_a_color() {
    let _gpu = drawing_tests::gpu();
    let images = GpuSharedImages::new();
    let mut renderer = renderer(&images);
    let how = (
        SurfaceOrigin::TopLeft,
        AlphaType::Premultiplied,
        gfx::PredefinedColorSpace::DisplayP3,
    );
    let size = Size::new(1, 1);
    let drawn = of_webgl(&images, size, &[200, 60, 30, 100], how);
    let made = renderer.draw_webgl(ONE.process, &drawn, size);
    let wanted = premultiplied(of_srgb([255, 153, 77, 100]));
    let off = off(&images, &made.unwrap().unwrap(), &wanted);
    assert!(off <= 2, "{off}");
}

/// There is none of what isn't as large as the process said, or is on a device that is lost,
/// nor for a process that draws its canvases itself: as it does once the GPU couldn't make
/// one.
#[test]
fn there_is_no_picture_of_what_webgl_didnt_draw_so() {
    let _gpu = drawing_tests::gpu();
    let images = GpuSharedImages::new();
    let mut renderer = renderer(&images);
    let size = Size::new(5, 3);
    let drawn = of_webgl(&images, size, &[200; 5 * 3 * 4], HOW_DRAWN[1]);
    let (one, other) = (ONE.process, OTHER.process);
    let is_there = |made: Result<Option<SharedImageHandle>, _>| made.map(|made| made.is_some());
    for size in [Size::new(5, 4), Size::new(3, 5), Size::new(4, 3)] {
        let made = renderer.draw_webgl(one, &drawn, size);
        assert_eq!(is_there(made), Ok(false), "{size:?}");
    }
    assert_eq!(is_there(renderer.draw_webgl(one, &drawn, size)), Ok(true));

    // No texture is as large.
    let large = Size::new(1 << 20, 1);
    let gpu = images.gpu().unwrap();
    let claimed = UploadedResource {
        size: large,
        ..gpu.upload(size, &[200; 5 * 3 * 4])
    };
    let claimed = shared_image_of_tile(&gpu, claimed);
    let tolerating = Tolerating::new();
    let made = renderer.draw_webgl(one, &claimed, large);
    assert_eq!(is_there(made), Err(TilesNotDrawn::Failed));
    drop(tolerating);
    assert_eq!(is_there(renderer.draw_webgl(one, &drawn, size)), Ok(false));
    assert_eq!(is_there(renderer.draw_webgl(other, &drawn, size)), Ok(true));

    let mut display = crate::Display::new(renderer, drawing_tests::SINK);
    display.lose_context();
    let made = display.renderer_mut().draw_webgl(other, &drawn, size);
    assert_eq!(is_there(made), Ok(false));
    let frame = drawing_tests::frame(Size::new(8, 8), Default::default(), Vec::new());
    display.submit_compositor_frame(drawing_tests::SINK, Default::default(), frame);
    assert!(display.draw_and_swap());
    let made = display.renderer_mut().draw_webgl(other, &drawn, size);
    assert_eq!(is_there(made), Ok(false));
}

/// A batch is lent what its recorders drew, and nothing that is called as another image:
/// then none of its process's tiles are drawn. One that isn't there is an empty picture.
#[test]
fn only_pictures_are_lent() {
    let _gpu = drawing_tests::gpu();
    let images = GpuSharedImages::new();
    let mut renderer = renderer(&images);
    let size = Size::new(80, 60);
    let red = [half(4.0, Color::rgb(200, 0, 0))];
    let mut canvas = Canvas::new(size);
    canvas.draw(&mut renderer, &mut Process::new(CANVASES), &red);
    let snapshot = canvas.snapshot();
    let made = canvas.picture.clone().unwrap();
    let copied = images.create_shared_image(size, &[9; 80 * 60 * 4]).unwrap();
    let blue = half(12.0, Color::rgb(0, 0, 200));
    let (mut with, mut without) = (Canvas::new(size), Canvas::new(size));
    for (n, (picture, is_called_as_its_own, why)) in (10..).zip([
        (Some(&made), false, None),
        (None, false, None),
        (Some(&copied), false, Some(TilesNotDrawn::Invalid)),
        (Some(&made), true, Some(TilesNotDrawn::Invalid)),
        (None, true, Some(TilesNotDrawn::Invalid)),
    ]) {
        let of = RecorderId {
            process: ChildProcessId(n),
            ..CANVASES
        };
        with.pixels.fill(0);
        without.pixels.fill(0);
        let mut process = Process::new(of);
        without.batch(&mut Process::new(of), std::slice::from_ref(&blue));
        let ops = [shown(&snapshot, 0.0, 0.0), blue.clone()];
        let (words, changes, image) = with.batch(&mut process, &ops);
        let [LentImage { id, .. }] = changes.lent[..] else {
            panic!("one");
        };
        let its_own = BatchImage {
            image: id,
            size: Size::new(1, 1),
            after: 0,
        };
        assert!(renderer.before_tiles(of, BeforeTiles::Begin));
        let drawn = renderer.draw_tiles(Tiles {
            of,
            tiles: &[picture_over(size, image, None)],
            images: if is_called_as_its_own {
                std::slice::from_ref(&its_own)
            } else {
                &[]
            },
            lent: &[Lent { image: id, picture }],
            videos: Vec::new(),
            words: words.len().try_into().unwrap(),
            commands: regions(&words),
        });
        match drawn {
            Ok(drawn) => {
                let expected = if picture.is_some() { &with } else { &without };
                assert_eq!(why, None);
                assert_is(&images, drawn[0].as_ref().unwrap(), &expected.pixels);
            }
            Err(error) => assert_eq!(Some(error), why, "{n}"),
        }
    }
    assert_ne!(with.pixels, without.pixels);
}

/// What a canvas of 64 by 64 is drawn with, a video's picture: as it is and smaller, under
/// other things; and the batch of it, in which it is `video`.
fn with_video(
    process: &mut Process,
    picture: &Picture,
    conversion: VideoConversion,
    video: Option<PictureToRead>,
) -> (Vec<u32>, ImageChanges, Vec<VideoToLend>, Vec<u8>) {
    let (size, pixels) = (Size::new(64, 64), picture.converted(&conversion).concat());
    let image = ImageData::decoded(conversion.rotation.turned(picture.size()), pixels);
    let mut smaller = shown(&image, 30.0, 34.0);
    if let PaintOp::DrawImage { dst, filter, .. } = &mut smaller {
        (dst.width, dst.height) = (dst.width / 2.0, dst.height / 2.0);
        *filter = FilterQuality::Medium;
    }
    let ops = [
        shown(&image, 3.0, 2.0),
        half(8.0, Color::rgb(0, 90, 200)),
        smaller,
    ];
    let drawing = CanvasDrawing {
        ops: &ops,
        part: 0..ops.len(),
        size,
        opaque: false,
        has_picture: false,
        on_gpu: &[],
        videos: std::slice::from_ref(&image),
    };
    let recorded = process.recorder.record_canvas(0, &drawing, &process.cache);
    assert_eq!(recorded, Ok(None));
    let mut words = Vec::new();
    let changes = process.recorder.finish(&mut words);
    assert!(changes.new.is_empty() && changes.lent.is_empty());
    let [LentImage { id, .. }] = changes.videos[..] else {
        panic!("{:?}", changes.videos);
    };
    let video = VideoToLend {
        image: id,
        conversion,
        picture: video.map(Arc::new),
    };
    let mut on_cpu = vec![0; size.checked_byte_size().unwrap()];
    let all = list(ops.to_vec());
    raster::draw_into(&all, &process.cache, size, false, &mut on_cpu);
    (words, changes, vec![video], on_cpu)
}

/// Has a canvas of 64 by 64 be drawn as [`with_video`] says.
fn draw_with_video(
    renderer: &mut WgpuRenderer,
    of: RecorderId,
    words: &[u32],
    changes: &ImageChanges,
    videos: Vec<VideoToLend>,
) -> Result<SharedImageHandle, TilesNotDrawn> {
    let drawn = renderer.draw_tiles(Tiles {
        of,
        tiles: &[whole(Size::new(64, 64))],
        images: &its_own(changes),
        lent: &[],
        videos,
        words: words.len().try_into().unwrap(),
        commands: regions(words),
    })?;
    Ok(drawn.into_iter().next().flatten().unwrap())
}

/// What that is with no picture.
fn without_video() -> Vec<u8> {
    let mut canvas = Canvas::new(Size::new(64, 64));
    let over = half(8.0, Color::rgb(0, 90, 200));
    canvas.batch(&mut Process::new(CANVASES), &[over]);
    canvas.pixels
}

const UPRIGHT: VideoConversion = VideoConversion {
    color_space: HD,
    rotation: VideoRotation::None,
    is_flipped: false,
};

/// Canvases are drawn with what decoders left on the GPU, whichever way, as if that had been
/// made RGB and sent: turned upright, and smaller. One that isn't there is an empty picture.
#[test]
fn a_canvas_is_drawn_with_a_videos_picture() {
    let _gpu = drawing_tests::gpu();
    let images = GpuSharedImages::new();
    let mut renderer = renderer(&images);
    let device = images.decoding_device().unwrap();
    let mut process = Process::new(CANVASES);
    assert!(renderer.before_tiles(CANVASES, BeforeTiles::Begin));
    let rotations = [
        VideoRotation::None,
        VideoRotation::Quarter,
        VideoRotation::Half,
        VideoRotation::ThreeQuarters,
    ];
    for (salt, (rotation, color_space)) in (0..).zip(rotations.into_iter().zip(ALL_COLOR_SPACES)) {
        let conversion = VideoConversion {
            color_space,
            rotation,
            is_flipped: false,
        };
        let picture = Picture::varied(Size::new(24, 16), color_space, salt);
        let (coded, visible) = surrounded(&picture);
        for textures in &Textures::each(&device, &coded) {
            let left = on_gpu_till(&images, textures, visible, ());
            let (words, changes, videos, on_cpu) =
                with_video(&mut process, &picture, conversion, Some(left));
            process.send(&mut renderer, &changes);
            let drawn = draw_with_video(&mut renderer, CANVASES, &words, &changes, videos);
            let off = off(&images, &drawn.unwrap(), &on_cpu);
            assert!(off <= 3, "{off}: {conversion:?}");
        }
    }
    // What it was made RGB on is for the next.
    let gpu = images.gpu().unwrap();
    let its = |size| {
        let sizes = gpu.pool.sizes();
        sizes.into_iter().filter(|&it| it == size).count()
    };
    assert_eq!((its(Size::new(24, 16)), its(Size::new(16, 24))), (1, 1));
    let made_on = || {
        let made_on = gpu.converted(Size::new(24, 16));
        gpu.pool.put(made_on.clone());
        wgpu::Texture::clone(&made_on.texture)
    };
    let picture = Picture::solid(Size::new(24, 16), HD, [126, 128, 128]);
    let textures = &Textures::each(&device, &picture)[0];
    let left = on_gpu_till(&images, textures, gfx::Rect::new(0, 0, 24, 16), ());
    let before = made_on();
    let (words, changes, videos, _) = with_video(&mut process, &picture, UPRIGHT, Some(left));
    process.send(&mut renderer, &changes);
    draw_with_video(&mut renderer, CANVASES, &words, &changes, videos).unwrap();
    assert_eq!(made_on(), before);

    let (words, changes, videos, _) = with_video(&mut process, &picture, UPRIGHT, None);
    process.send(&mut renderer, &changes);
    let drawn = draw_with_video(&mut renderer, CANVASES, &words, &changes, videos).unwrap();
    assert_is(&images, &drawn, &without_video());
}

/// Its decoder has it back once the GPU has drawn with it, and has nothing else written to
/// it till then; and if nothing is drawn.
#[test]
fn a_decoder_has_its_picture_back_once_canvases_are_drawn() {
    let _gpu = drawing_tests::gpu();
    let images = GpuSharedImages::new();
    let mut renderer = renderer(&images);
    let device = images.decoding_device().unwrap();
    let gpu = images.gpu().unwrap();
    let picture = Picture::solid(Size::new(24, 16), HD, [126, 128, 128]);
    let textures = &Textures::each(&device, &picture)[0];
    let visible = gfx::Rect::new(0, 0, 24, 16);
    for is_right in [true, false] {
        let mut process = Process::new(CANVASES);
        assert!(renderer.before_tiles(CANVASES, BeforeTiles::Begin));
        let (give_back, given_back) = crossbeam_channel::bounded::<()>(0);
        let is_back =
            || given_back.try_recv() == Err(crossbeam_channel::TryRecvError::Disconnected);
        let left = on_gpu_till(&images, textures, visible, give_back);
        let (mut words, changes, videos, _) =
            with_video(&mut process, &picture, UPRIGHT, Some(left));
        process.send(&mut renderer, &changes);
        if !is_right {
            words.truncate(words.len() / 2);
        }
        gpu.finish();
        assert!(!is_back());
        let later = Later::new(&gpu);
        let drawn = draw_with_video(&mut renderer, CANVASES, &words, &changes, videos);
        assert!(!is_back() || later.is_now());
        assert_eq!(drawn.is_ok(), is_right);
        gpu.finish();
        assert!(!gpu.still_reads());
        assert!(is_back());
    }
}

/// A picture that was left on the device before is none on the next.
#[test]
fn a_video_of_a_lost_device_is_an_empty_picture() {
    let _gpu = drawing_tests::gpu();
    let images = GpuSharedImages::new();
    let mut display = crate::Display::new(renderer(&images), drawing_tests::SINK);
    display.add_frame_sink(drawing_tests::SINK, ChildProcessId::BROWSER);
    let picture = Picture::solid(Size::new(24, 16), HD, [126, 128, 128]);
    let textures = &Textures::each(&images.decoding_device().unwrap(), &picture)[0];
    let visible = gfx::Rect::new(0, 0, 24, 16);
    let left = on_gpu_till(&images, textures, visible, ());
    display.lose_context();
    let frame = drawing_tests::frame(Size::new(8, 8), Default::default(), Vec::new());
    display.submit_compositor_frame(drawing_tests::SINK, Default::default(), frame);
    assert!(display.draw_and_swap());
    let renderer = display.renderer_mut();
    compiled(renderer);
    let mut process = Process::new(CANVASES);
    assert!(renderer.before_tiles(CANVASES, BeforeTiles::Begin));
    let (words, changes, videos, _) = with_video(&mut process, &picture, UPRIGHT, Some(left));
    process.send(renderer, &changes);
    let drawn = draw_with_video(renderer, CANVASES, &words, &changes, videos).unwrap();
    assert_is(&images, &drawn, &without_video());
}

/// A process is given the pixels of what was drawn, as many rows as go into an answer at a
/// time, and may ask for the next as it hears; and nothing of rows or of a picture that
/// aren't there.
#[test]
fn a_canvas_is_read_in_parts() {
    let _gpu = drawing_tests::gpu();
    let images = GpuSharedImages::new();
    let mut renderer = renderer(&images);
    let mut process = Process::new(CANVASES);
    // Some rows more than go into one.
    let mut canvas = Canvas::new(Size::new(2100, 1010));
    let ops = [0.0, 700.0, 2000.0].map(|x| half(x, Color::rgb(0, 90, 200)));
    canvas.draw(&mut renderer, &mut process, &ops);
    let (told, heard) = crossbeam_channel::bounded(1);
    let is_reading = Arc::new(AtomicBool::new(false));
    let was_reading = is_reading.clone();
    let client = GpuRasterClient::new(
        |msg| panic!("{msg:?}"),
        move |rows| {
            told.send((rows, was_reading.load(Ordering::Acquire)))
                .unwrap()
        },
    );
    let mut read = |picture: &SharedImageHandle, from| {
        is_reading.store(true, Ordering::Release);
        let read = CanvasRead {
            picture: Mailbox(4),
            from,
        };
        let reading = CanvasReading::new(read, client.clone(), is_reading.clone());
        renderer.read_canvas(picture, reading);
        let (answer, is_reading) = heard.recv_timeout(TIMEOUT).unwrap();
        assert_eq!((answer.read, is_reading), (read, false));
        answer.rows.map(protocol::BoundedBigBuffer::into_bytes)
    };
    let picture = canvas.picture.as_ref().unwrap();
    let first = read(picture, 0).unwrap();
    let count = MAX_READ_BYTES / (2100 * 4);
    assert_eq!(first.len(), count * 2100 * 4);
    let rest = read(picture, u32::try_from(count).unwrap()).unwrap();
    let pixels = [first, rest].concat();
    assert_eq!(pixels.len(), canvas.pixels.len());
    let off = pixels
        .iter()
        .zip(&canvas.pixels)
        .map(|(a, b)| a.abs_diff(*b));
    assert!(off.max().unwrap() <= 2);
    assert!(read(picture, 1010).is_none());
    let none: SharedImageHandle = Arc::new(());
    assert!(read(&none, 0).is_none());
}

/// What a batch calls a picture is that one for as long as it is drawn: the next may
/// call another so, and is drawn over that.
#[test]
fn a_picture_is_called_so_by_one_batch() {
    let _gpu = drawing_tests::gpu();
    let images = GpuSharedImages::new();
    let mut renderer = renderer(&images);
    let size = Size::new(80, 60);
    let mut canvases = Process::new(CANVASES);
    let under = [Color::rgb(200, 0, 0), Color::rgb(0, 200, 0)].map(|color| {
        let mut canvas = Canvas::new(size);
        canvas.draw(&mut renderer, &mut canvases, &[half(4.0, color)]);
        canvas
    });
    let mut canvases = Process::new(CANVASES);
    assert!(renderer.before_tiles(CANVASES, BeforeTiles::Begin));
    for mut canvas in under {
        // Each time the same words.
        let ops = [half(12.0, Color::rgb(0, 0, 200))];
        let was = canvas.picture.take();
        let (words, _, image) = canvas.batch(&mut canvases, &ops);
        let tile = [picture_over(size, image, was.as_ref())];
        let drawn = draw_parts(&mut renderer, CANVASES, &tile, &words).unwrap();
        assert_is(&images, drawn[0].as_ref().unwrap(), &canvas.pixels);
        canvases = Process::new(CANVASES);
    }
}

/// A picture that isn't there is an empty one; one of another size, or that isn't
/// drawn as a tile is, no recorder said was a canvas's, nor that it is called as an
/// image that there is, or that comes with it. Then the tiles of its process aren't
/// drawn either.
#[test]
fn a_picture_that_isnt_the_canvass_is_refused() {
    let _gpu = drawing_tests::gpu();
    let images = GpuSharedImages::new();
    let mut renderer = renderer(&images);
    let size = Size::new(80, 60);
    let ops = [half(4.0, Color::BLACK)];
    // Over nothing, as its first is.
    let mut canvas = Canvas::new(size);
    let mut canvases = Process::new(CANVASES);
    canvas.draw(&mut renderer, &mut canvases, &ops);
    canvas.assert_is_drawn(&images);

    let made = canvas.picture.unwrap();
    let copied = images.create_shared_image(size, &[9; 80 * 60 * 4]).unwrap();
    let kept = ImagePart {
        image: 0,
        size: Size::new(1, 1),
        rows: 1,
    };
    let page = page(Color::BLACK);
    let tiles = [(&page, params(0.0, 0.0, 64.0, 64.0))];
    let wide = Size::new(81, 60);
    for (n, (size, was, called, why)) in (10..).zip([
        (size, &made, None, None),
        (wide, &made, None, Some(TilesNotDrawn::Invalid)),
        (size, &copied, None, Some(TilesNotDrawn::Invalid)),
        (size, &made, Some(true), Some(TilesNotDrawn::Invalid)),
        (size, &made, Some(false), Some(TilesNotDrawn::Invalid)),
    ]) {
        let [of_tiles, id] = [tiles_of(n), CANVASES].map(|of| RecorderId {
            process: ChildProcessId(n),
            ..of
        });
        let mut other = Process::new(of_tiles);
        other.draw(&mut renderer, &tiles).unwrap();
        let (words, _, image) = Canvas::new(size).batch(&mut Process::new(id), &ops);
        assert!(renderer.before_tiles(id, BeforeTiles::Begin));
        let mut its_own = Vec::new();
        match called {
            None => {}
            Some(true) => {
                let parts = vec![ImagePart { image, ..kept }];
                let pixels = Bytes::from_static(&[1; 4]).into();
                let sent = BeforeTiles::Images { parts, pixels };
                assert!(renderer.before_tiles(id, sent));
            }
            Some(false) => its_own.push(BatchImage {
                image,
                size: kept.size,
                after: 0,
            }),
        }
        let drawn = renderer.draw_tiles(Tiles {
            of: id,
            tiles: &[picture_over(size, image, Some(was))],
            images: &its_own,
            lent: &[],
            videos: Vec::new(),
            words: words.len().try_into().unwrap(),
            commands: regions(&words),
        });
        assert_eq!(drawn.err(), why, "{n}");
        let drawn = other.draw(&mut renderer, &tiles).err();
        assert_eq!(drawn, why.map(|_| TilesNotDrawn::Dropped), "{n}");
    }
}

/// A canvas's picture let go of gives its texture to the next: more are kept the more
/// pictures there are, none once they are gone, and none of a tile's.
#[test]
fn a_canvass_textures_go_with_it() {
    let _gpu = drawing_tests::gpu();
    let images = GpuSharedImages::new();
    let mut renderer = renderer(&images);
    let pool = images.gpu().unwrap().pool.clone();
    let tiles = pool.sizes().len();
    let mut canvases = Process::new(CANVASES);
    let ops = [half(4.0, Color::BLACK)];
    // Larger than all that is kept of the tiles'.
    let size = Size::new(4096, 2050);
    assert!(size.checked_byte_size().unwrap() > crate::gpu_context::POOL_BYTES);
    let mut canvas = Canvas::new(size);
    canvas.draw(&mut renderer, &mut canvases, &ops);
    assert_eq!(pool.canvas_sizes(), []);
    canvas.draw(&mut renderer, &mut canvases, &ops);
    assert_eq!(pool.canvas_sizes(), [size]);
    canvas.draw(&mut renderer, &mut canvases, &ops);
    assert_eq!(pool.canvas_sizes(), [size], "the one there was is drawn on");
    // One of the tiles' is as large as the next canvas, and stays theirs.
    let small = Size::new(40, 30);
    pool.put(images.gpu().unwrap().tile(small));
    let mut other = Canvas::new(small);
    for _ in 0..2 {
        other.draw(&mut renderer, &mut canvases, &ops);
    }
    assert_eq!(pool.canvas_sizes(), [size, small]);
    // There is as much of the other alone.
    drop(canvas);
    assert_eq!(pool.canvas_sizes(), [small]);
    assert_eq!(pool.sizes().len(), tiles + 1);
    pool.clear();
    assert_eq!(pool.canvas_sizes(), []);
    other.draw(&mut renderer, &mut canvases, &ops);
    assert_eq!(pool.canvas_sizes(), [small]);
    drop(other);
    assert_eq!(pool.canvas_sizes(), []);
}

/// Where what a tile was isn't there, or is on a device that is lost, there is no
/// tile, and the others are drawn; where it is of another size, or no tile, no
/// recorder said so.
#[test]
fn a_part_of_what_isnt_that_tile_is_none() {
    let _gpu = drawing_tests::gpu();
    let images = GpuSharedImages::new();
    let mut display = crate::Display::new(renderer(&images), drawing_tests::SINK);
    display.add_frame_sink(drawing_tests::SINK, ChildProcessId::BROWSER);
    let page = page(Color::BLACK);
    let whole = (&page, params(0.0, 0.0, 64.0, 64.0));
    let size = Size::new(64, 64);
    let rect = gfx::Rect::new(8, 8, 32, 16);
    let part = (&page, params(8.0, 8.0, 32.0, 16.0));
    let of = |was| part_of(size, rect, was);
    let mut process = Process::new(ONE);
    let was = process.draw(display.renderer_mut(), &[whole]).unwrap();
    let none_and_whole = |renderer: &mut WgpuRenderer, process: &mut Process, was| {
        let (words, _) = process.batch(&[part, whole]);
        let tiles = [of(was), self::whole(size)];
        let drawn = draw_parts(renderer, ONE, &tiles, &words).unwrap();
        assert!(drawn[0].is_none());
        let expected = process.on_cpu(whole.0, &whole.1);
        assert_is(&images, drawn[1].as_ref().unwrap(), &expected);
    };
    none_and_whole(display.renderer_mut(), &mut process, None);

    let narrower = (&page, params(0.0, 0.0, 63.0, 64.0));
    let narrower = process.draw(display.renderer_mut(), &[narrower]).unwrap();
    let copied = images.create_shared_image(size, &[9; 64 * 64 * 4]).unwrap();
    for (id, was) in (3..).map(tiles_of).zip([&narrower[0], &copied]) {
        let (words, _) = Process::new(id).batch(&[part]);
        let renderer = display.renderer_mut();
        assert!(renderer.before_tiles(id, BeforeTiles::Begin));
        let drawn = draw_parts(renderer, id, &[of(Some(was))], &words);
        assert_eq!(drawn.err(), Some(TilesNotDrawn::Invalid));
    }

    display.lose_context();
    let frame = drawing_tests::frame(Size::new(8, 8), Default::default(), Vec::new());
    display.submit_compositor_frame(drawing_tests::SINK, Default::default(), frame);
    assert!(display.draw_and_swap());
    compiled(display.renderer_mut());
    let mut process = Process::new(ONE);
    process.draw(display.renderer_mut(), &[whole]).unwrap();
    none_and_whole(display.renderer_mut(), &mut process, Some(&was[0]));
}

/// On a new device tiles are drawn once its shaders are compiled, of processes
/// that begin anew; one that was refused still is.
#[test]
fn a_new_device_draws_tiles_begun_anew() {
    let _gpu = drawing_tests::gpu();
    let images = GpuSharedImages::new();
    let mut display = crate::Display::new(renderer(&images), drawing_tests::SINK);
    display.add_frame_sink(drawing_tests::SINK, ChildProcessId::BROWSER);
    let page = page(Color::BLACK);
    let tiles = [(&page, params(0.0, 0.0, 64.0, 64.0))];
    let mut process = Process::new(ONE);
    process.draw(display.renderer_mut(), &tiles).unwrap();
    let mut idle = Process::new(tiles_of(3));
    idle.draw(display.renderer_mut(), &tiles).unwrap();
    let refused = draw_anew(display.renderer_mut(), OTHER, &[], &[]);
    assert_eq!(refused.err(), Some(TilesNotDrawn::Invalid));

    display.lose_context();
    let drawn = process.draw(display.renderer_mut(), &tiles);
    assert_eq!(drawn.err(), Some(TilesNotDrawn::Dropped), "on the lost one");
    let frame = drawing_tests::frame(Size::new(8, 8), Default::default(), Vec::new());
    display.submit_compositor_frame(drawing_tests::SINK, Default::default(), frame);
    assert!(display.draw_and_swap());
    assert!(display.took_new_device());
    let drawn = Process::new(ONE).draw(display.renderer_mut(), &tiles);
    assert_eq!(drawn.err(), Some(TilesNotDrawn::Dropped), "not compiled");
    compiled(display.renderer_mut());
    let drawn = process.draw(display.renderer_mut(), &tiles);
    assert_eq!(drawn.err(), Some(TilesNotDrawn::Dropped), "not anew");
    let drawn = idle.draw(display.renderer_mut(), &tiles);
    assert_eq!(
        drawn.err(),
        Some(TilesNotDrawn::Dropped),
        "nor of a new player's"
    );
    let drawn = Process::new(OTHER).draw(display.renderer_mut(), &tiles);
    assert_eq!(drawn.err(), Some(TilesNotDrawn::Dropped), "refused before");
    let mut process = Process::new(ONE);
    let drawn = process.draw(display.renderer_mut(), &tiles).unwrap();
    assert_is(&images, &drawn[0], &process.on_cpu(&page, &tiles[0].1));
}

/// Tiles are drawn on the kinds of devices that they are asked to be, and on no
/// other nothing is compiled.
#[test]
fn tiles_are_drawn_on_the_devices_asked_for() {
    let _gpu = drawing_tests::gpu();
    let images = GpuSharedImages::new();
    for (drivers, on_gpu, on_cpu) in [
        (GpuRasterDrivers::Off, false, false),
        (GpuRasterDrivers::Gpu, true, false),
        (GpuRasterDrivers::Any, true, true),
    ] {
        let mut renderer = WgpuRenderer::offscreen(Size::new(8, 8), images.clone()).unwrap();
        renderer.open_gpu_raster(drivers);
        let is_cpu = renderer.adapter_info().device_type == wgpu::DeviceType::Cpu;
        let expected = if is_cpu { on_cpu } else { on_gpu };
        assert_eq!(renderer.compiling().is_some(), expected, "{drivers:?}");
        let page = page(Color::BLACK);
        let tiles = [(&page, params(0.0, 0.0, 8.0, 8.0))];
        let drawn = Process::new(ONE).draw(&mut renderer, &tiles);
        assert_eq!(drawn.err(), Some(TilesNotDrawn::Dropped));
    }
}

/// Shaders compiled on a device that is lost are none.
#[test]
fn shaders_of_a_lost_device_are_none() {
    let _gpu = drawing_tests::gpu();
    let images = GpuSharedImages::new();
    let mut renderer = WgpuRenderer::offscreen(Size::new(8, 8), images).unwrap();
    renderer.lose_context();
    renderer.open_gpu_raster(GpuRasterDrivers::Any);
    let over = renderer.compiling().unwrap().recv_timeout(TIMEOUT);
    assert_eq!(over, Err(crossbeam_channel::RecvTimeoutError::Disconnected));
    assert!(!renderer.compiled());
    assert!(renderer.compiling().is_none());
    // The next test's isn't this one.
    renderer.shutdown();
}

/// The device goes with its renderer, though its shaders are being compiled as
/// that is shut down.
#[test]
fn a_renderer_shut_down_waits_for_its_shaders() {
    let _gpu = drawing_tests::gpu();
    let images = GpuSharedImages::new();
    let mut renderer = WgpuRenderer::offscreen(Size::new(8, 8), images.clone()).unwrap();
    renderer.open_gpu_raster(GpuRasterDrivers::Any);
    let device = Arc::downgrade(&images.gpu().unwrap());
    renderer.shutdown();
    drop(renderer);
    assert!(device.upgrade().is_none());
}

/// The words are those that the regions have one after another, however long each is;
/// of too few, none are.
#[test]
fn words_are_copied_out_of_their_regions() {
    let region = |bytes: &'static [u8]| SharedBuffer::from(Bytes::from_static(bytes));
    let regions = [
        region(&[1, 2, 3, 4, 5, 6]),
        region(&[]),
        region(&[7, 8, 9]),
        region(&[10, 11, 12, 13, 14]),
    ];
    let mut words = vec![7; 9];
    for (count, expected) in [
        (0, &[][..]),
        (3, &[[1, 2, 3, 4], [5, 6, 7, 8], [9, 10, 11, 12]]),
        (1, &[[1, 2, 3, 4]]),
    ] {
        assert!(copy(&regions, count, &mut words));
        let expected: Vec<u32> = expected.iter().copied().map(u32::from_ne_bytes).collect();
        assert_eq!(words, expected);
    }
    for count in [4, u32::MAX] {
        assert!(!copy(&regions, count, &mut words));
    }
    assert!(!copy(&[], 1, &mut words));
}
