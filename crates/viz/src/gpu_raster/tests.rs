//! Batches that `raster` records with the limits that both ends share, drawn on
//! the process's adapter, and held to what the CPU draws.

use std::sync::atomic::Ordering;
use std::time::Duration;

use bytes::Bytes;
use compositor_paint::{
    DisplayItemList, FilterQuality, PaintFlags, PaintOp, ShaderImage, TiledShader,
};
use gfx::{Affine, Color, FontData, ImageData, PointF, RectF, Size, SizeF, Vector2dF};
use protocol::SharedBuffer;
use protocol::frame_sink_channel::TILE_REGION_LEN;
use protocol::gpu_raster::{IMAGE_MEMORY_PER_CLIENT, MAX_BATCH_IMAGES, MAX_IMAGES};
use protocol::viz::MAX_TEXTURE_SIZE;
use raster::{
    DrawnImage, GpuRasterLimits, ImageChanges, NewImage, PlaybackOptions, PlaybackParams,
    RasterCache, TileRecorder,
};

use super::*;
use crate::display::{DirectRenderer, PartToDraw};
use crate::wgpu_renderer::drawing_tests;
use crate::{GpuSharedImages, WgpuRenderer};

static LATO: &[u8] = include_bytes!("../../../../resources/test_fonts/Lato-Medium.ttf");

const ONE: ChildProcessId = ChildProcessId(1);
const OTHER: ChildProcessId = ChildProcessId(2);

/// Longer than the shaders take to compile on a machine as busy as it gets.
const TIMEOUT: Duration = Duration::from_secs(60);

/// What a renderer process's recorder is made with.
fn limits() -> GpuRasterLimits {
    GpuRasterLimits {
        max_texture_side: MAX_TEXTURE_SIZE.try_into().unwrap(),
        glyph_pages: GLYPH_PAGES,
        glyph_page_side: GLYPH_PAGE_SIDE,
        layer_textures: LAYER_TEXTURES,
        layer_size: LAYER_SIZE,
        batch_commands: MAX_BATCH_COMMANDS,
        batch_bytes: MAX_BATCH_BYTES,
        image_bytes: IMAGE_MEMORY_PER_CLIENT.try_into().unwrap(),
        images: MAX_IMAGES,
        batch_images: MAX_BATCH_IMAGES,
    }
}

/// A renderer process: what records its tiles, and whether it has yet to.
struct Process {
    id: ChildProcessId,
    recorder: TileRecorder,
    first: bool,
    cache: RasterCache,
}

impl Process {
    fn new(id: ChildProcessId) -> Self {
        Self::with(id, &limits())
    }

    fn with(id: ChildProcessId, limits: &GpuRasterLimits) -> Self {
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

fn draw_words(
    renderer: &mut WgpuRenderer,
    process: ChildProcessId,
    sizes: &[Size],
    words: &[u32],
) -> Result<Vec<SharedImageHandle>, TilesNotDrawn> {
    let whole = |&size: &Size| TileToDraw { size, part: None };
    let tiles: Vec<_> = sizes.iter().map(whole).collect();
    let drawn = draw_parts(renderer, process, &tiles, words)?;
    Ok(drawn.into_iter().map(Option::unwrap).collect())
}

/// As [`draw_words`], with `images` drawn among the tiles.
fn draw_images(
    renderer: &mut WgpuRenderer,
    process: ChildProcessId,
    sizes: &[Size],
    images: &[BatchImage],
    words: &[u32],
) -> Result<Vec<Option<SharedImageHandle>>, TilesNotDrawn> {
    let whole = |&size: &Size| TileToDraw { size, part: None };
    renderer.draw_tiles(Tiles {
        process,
        tiles: &sizes.iter().map(whole).collect::<Vec<_>>(),
        images,
        words: words.len().try_into().unwrap(),
        commands: regions(words),
    })
}

/// As [`draw_words`], of `tiles` that may have been there before.
fn draw_parts(
    renderer: &mut WgpuRenderer,
    process: ChildProcessId,
    tiles: &[TileToDraw<'_>],
    words: &[u32],
) -> Result<Vec<Option<SharedImageHandle>>, TilesNotDrawn> {
    renderer.draw_tiles(Tiles {
        process,
        tiles,
        images: &[],
        words: words.len().try_into().unwrap(),
        commands: regions(words),
    })
}

/// As [`draw_words`], of a process that begins anew.
fn draw_anew(
    renderer: &mut WgpuRenderer,
    process: ChildProcessId,
    sizes: &[Size],
    words: &[u32],
) -> Result<Vec<SharedImageHandle>, TilesNotDrawn> {
    assert!(renderer.before_tiles(process, BeforeTiles::Begin));
    draw_words(renderer, process, sizes, words)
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
    let rows = crate::picture_reader::read_rows(&images.gpu().unwrap(), drawn, 0, usize::MAX);
    let bytes = rows.unwrap().bytes;
    assert_eq!(bytes.len(), expected.len());
    let off = bytes.iter().zip(expected).map(|(a, b)| a.abs_diff(*b));
    assert!(off.max().unwrap() <= 2);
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
        |renderer| assert!(renderer.before_tiles(ONE, BeforeTiles::Remove)),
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
        let id = ChildProcessId(n);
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
        let process = ChildProcessId(n);
        assert!(renderer.before_tiles(process, BeforeTiles::Begin));
        crate::gpu_context::TOLERATE_VALIDATION.store(why == Some(failed), Ordering::Release);
        let made = draw_images(&mut renderer, process, &size, &drawn, &words);
        crate::gpu_context::TOLERATE_VALIDATION.store(false, Ordering::Release);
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
            assert!(renderer.before_tiles(ONE, BeforeTiles::Refuse));
        } else {
            crate::gpu_context::TOLERATE_VALIDATION.store(true, Ordering::Release);
            let made = renderer.before_tiles(ONE, too_large());
            crate::gpu_context::TOLERATE_VALIDATION.store(false, Ordering::Release);
            assert!(!made);
        }
        for before in [BeforeTiles::LetGo, too_large(), BeforeTiles::Begin] {
            // Nothing is made: it would fail.
            assert!(renderer.before_tiles(ONE, before));
            let drawn = Process::new(ONE).draw(&mut renderer, &tiles);
            assert_eq!(drawn.err(), Some(TilesNotDrawn::Dropped));
        }
        assert!(renderer.before_tiles(ONE, BeforeTiles::Remove));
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
    let agreed = limits();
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
        let id = ChildProcessId(n);
        let drawn = Process::with(id, &limits).draw(&mut renderer, &[tiles]);
        assert_eq!(drawn.err(), Some(TilesNotDrawn::Invalid), "{limits:?}");
    }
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
        let id = ChildProcessId(n);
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
    let process = ChildProcessId(20);
    assert!(renderer.before_tiles(process, BeforeTiles::Begin));
    let drawn = renderer.draw_tiles(Tiles {
        process,
        tiles: &[TileToDraw { size, part: None }],
        images: &[],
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
    crate::gpu_context::TOLERATE_VALIDATION.store(true, Ordering::Release);
    let drawn = draw_anew(&mut renderer, ONE, &[size], &words);
    crate::gpu_context::TOLERATE_VALIDATION.store(false, Ordering::Release);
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
    let of = |rect| TileToDraw {
        size,
        part: Some(PartToDraw {
            rect,
            of: Some(&was[0]),
        }),
    };
    let tiles = [of(rects[0]), TileToDraw { size, part: None }, of(rects[1])];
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
    let of = |of| TileToDraw {
        size,
        part: Some(PartToDraw { rect, of }),
    };
    let mut process = Process::new(ONE);
    let was = process.draw(display.renderer_mut(), &[whole]).unwrap();
    let none_and_whole = |renderer: &mut WgpuRenderer, process: &mut Process, was| {
        let (words, _) = process.batch(&[part, whole]);
        let tiles = [of(was), TileToDraw { size, part: None }];
        let drawn = draw_parts(renderer, ONE, &tiles, &words).unwrap();
        assert!(drawn[0].is_none());
        let expected = process.on_cpu(whole.0, &whole.1);
        assert_is(&images, drawn[1].as_ref().unwrap(), &expected);
    };
    none_and_whole(display.renderer_mut(), &mut process, None);

    let narrower = (&page, params(0.0, 0.0, 63.0, 64.0));
    let narrower = process.draw(display.renderer_mut(), &[narrower]).unwrap();
    let copied = images.create_shared_image(size, &[9; 64 * 64 * 4]).unwrap();
    for (id, was) in (3..).map(ChildProcessId).zip([&narrower[0], &copied]) {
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
    let mut idle = Process::new(ChildProcessId(3));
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
