use compositor_paint::{
    ColorInterpolation, GradientShaderKind, GradientStop, PaintFlags, PaintOp, TileMode,
};
use gfx::{Affine, Color, PointF, RectF};

use super::*;

/// Room for ten images of 16 by 16, or five of any size.
const LIMITS: GpuRasterLimits = GpuRasterLimits {
    max_texture_side: 64,
    glyph_pages: 1,
    glyph_page_side: 64,
    layer_textures: 1,
    layer_size: (64, 64),
    batch_commands: 1,
    batch_bytes: 1,
    image_bytes: 10 * 16 * 16 * 4,
    images: 5,
    batch_images: 3,
    batch_lent: 2,
    batch_videos: 1,
};

fn image(side: u32) -> ImageData {
    let pixels = (side * side * 4) as usize;
    ImageData::decoded(Size::new(side, side), vec![255; pixels])
}

struct Table(GpuImages);

impl Table {
    fn new() -> Self {
        Self(GpuImages::new(&LIMITS))
    }

    /// The texture of `level` of `image`, which has to be made of pixels
    /// the first time.
    fn draw(&mut self, image: &ImageData, level: u32) -> Option<TextureId> {
        let whole = image.decoded.unwrap();
        let whole = (whole.width as u16, whole.height as u16);
        let size = (level_side(whole.0, level), level_side(whole.1, level));
        let pixels = || Some(Arc::new(Pixmap::new(size.0, size.1)));
        let (id, drawn) = self.0.texture(image, whole, level, pixels)?;
        assert_eq!(drawn, size);
        assert_eq!(self.0.size(id), Some(size));
        Some(id)
    }

    /// A tile of `images`, and whether it is in the batch.
    fn tile(&mut self, images: &[&ImageData]) -> bool {
        self.0.begin_tile();
        let drawn = images.iter().all(|image| self.draw(image, 0).is_some());
        assert_eq!(drawn, self.0.no_room().is_none());
        self.0.end_tile(drawn);
        drawn
    }

    /// The ids of those let go of, and of the new ones.
    fn end_batch(&mut self) -> (Vec<u64>, Vec<u64>) {
        let ImageChanges { gone, new, .. } = self.0.end_batch();
        (gone, new.iter().map(NewImage::id).collect())
    }

    fn has(&self, image: &ImageData) -> bool {
        self.0.has(image, MipmapTarget::BaseOnly)
    }
}

/// An image is sent with the first batch that draws it, and each of its
/// levels and frames is one of its own.
#[test]
fn an_image_is_sent_once() {
    let mut table = Table::new();
    let picture = image(16);
    let frame = picture.with_frame_index(1);
    assert_eq!(table.0.whole(&picture), None);
    table.0.begin_tile();
    let whole = table.draw(&picture, 0).unwrap();
    assert_eq!(table.draw(&picture, 0), Some(whole));
    let half = table.draw(&picture, 1).unwrap();
    table.0.end_tile(true);
    table.0.begin_tile();
    assert_eq!(table.draw(&picture, 0), Some(whole));
    let other = table.draw(&frame, 0).unwrap();
    // Not one this tile draws.
    assert_eq!(table.0.size(half), None);
    table.0.end_tile(true);
    assert_eq!(table.0.new_bytes(), (256 + 64 + 256) * 4);
    let changes = table.0.end_batch();
    let ImageChanges {
        gone,
        new,
        drawn,
        lent,
        videos,
    } = changes;
    assert_eq!((drawn, lent, videos), (vec![], vec![], vec![]));
    assert_eq!(gone, []);
    let sizes: Vec<_> = new.iter().map(|i| (i.id(), i.size().width)).collect();
    assert_eq!(sizes, [(whole.0, 16), (half.0, 8), (other.0, 16)]);
    for image in &new {
        assert_eq!(
            image.pixels().len(),
            image.size().checked_byte_size().unwrap()
        );
    }
    assert_eq!(table.0.new_bytes(), 0);
    assert_eq!(table.0.whole(&picture), Some((16, 16)));
    assert!(table.tile(&[&picture, &frame]));
    assert_eq!(table.end_batch(), (vec![], vec![]));
}

/// The images that went with batches are told of once, by which frame each is:
/// not one of a tile that isn't in the batch, nor pixels that are no image's.
#[test]
fn it_tells_what_was_sent() {
    let mut table = Table::new();
    let picture = image(16);
    let frame = picture.with_frame_index(1);
    table.0.begin_tile();
    table.draw(&picture, 1).unwrap();
    table.0.texture_once(&Arc::new(Pixmap::new(4, 4))).unwrap();
    table.0.end_tile(true);
    table.0.begin_tile();
    table.draw(&image(8), 0).unwrap();
    table.0.end_tile(false);
    assert_eq!(table.0.take_sent(), []);
    table.end_batch();
    assert!(table.tile(&[&picture, &frame]));
    table.end_batch();
    let id = picture.id;
    assert_eq!(table.0.take_sent(), [(id, 0), (id, 0), (id, 1)]);
    assert!(table.tile(&[&picture]));
    table.end_batch();
    assert_eq!(table.0.take_sent(), []);
}

/// What is lent is the batch's alone, which calls it by a name of its own, however often
/// it is drawn: it isn't sent, nor takes room from what is. A batch has as many as it may.
#[test]
fn an_image_is_lent_to_each_batch() {
    let mut table = Table::new();
    let images: Vec<_> = (0..4).map(|_| image(40)).collect();
    let mut batch = |lent: &[&ImageData], drawn: &[&ImageData]| {
        table.0.begin_tile();
        let lent: Vec<_> = lent.iter().copied().cloned().collect();
        table.0.lend(&lent, &[]);
        let ids: Option<Vec<_>> = drawn.iter().map(|image| table.0.lent(image)).collect();
        let why = table.0.no_room();
        table.0.end_tile(why.is_none());
        (ids.unwrap_or_default(), why)
    };
    let all: Vec<_> = images.iter().collect();
    let (ids, why) = batch(&all[..2], &[all[1], all[0], all[1]]);
    assert_eq!((ids.len(), why), (3, None));
    assert_eq!(ids[0], ids[2]);
    assert_ne!(ids[0].0, ids[1].0);
    assert_eq!(ids[0].1, (40, 40));
    // Of this tile, which draws it itself.
    let (again, why) = batch(&all[..1], &[all[0]]);
    assert_eq!((again, why), (vec![ids[1]], None));
    assert_eq!(
        batch(&all, &[all[1], all[2]]),
        (vec![], Some(NoRoom::InBatch))
    );
    assert_eq!(batch(&all[..1], &[all[1]]), (vec![], None), "it isn't lent");
    assert_eq!(table.0.bytes, 0);
    let ImageChanges { new, lent, .. } = table.0.end_batch();
    assert!(new.is_empty());
    let lent: Vec<_> = lent.into_iter().map(|it| (it.id, it.image)).collect();
    let (first, second) = (ids[0].0.0, ids[1].0.0);
    assert_eq!(
        lent,
        [(second, images[0].clone()), (first, images[1].clone())]
    );

    // The next has others, which one that isn't in it leaves no room for.
    let two = [image(8), image(8)];
    table.0.begin_tile();
    table.0.lend(&two, &[]);
    for image in &two {
        assert!(table.0.lent(image).is_some());
    }
    table.0.end_tile(false);
    table.0.begin_tile();
    table.0.lend(&images, &[]);
    let id = table.0.lent(&images[3]).unwrap().0;
    assert_eq!(table.0.size(id), Some((40, 40)));
    assert!(!ids.iter().any(|(old, _)| *old == id));
    assert!(table.0.lent(&images[0]).is_some());
    table.0.end_tile(true);
    assert_eq!(table.0.end_batch().lent.len(), 2);
    assert!(table.0.end_batch().lent.is_empty());

    table.0.begin_tile();
    let (fits, large) = (image(64), image(65));
    table.0.lend(&[fits.clone(), large.clone()], &[]);
    assert!(table.0.lent(&fits).is_some());
    assert_eq!(table.0.lent(&large), None);
    assert_eq!(table.0.no_room(), Some(NoRoom::AtAll));
}

/// Videos are told apart from what else is lent, and are fewer: neither takes the other's
/// room.
#[test]
fn a_batch_has_room_of_its_own_for_videos() {
    let mut table = Table::new();
    let [one, two, video, next] = [20, 21, 22, 23].map(image);
    let mut tile = |drawn: &ImageData| {
        table.0.begin_tile();
        table
            .0
            .lend(&[one.clone(), two.clone()], &[video.clone(), next.clone()]);
        let id = table.0.lent(drawn).map(|(id, _)| id.0);
        let why = table.0.no_room();
        table.0.end_tile(why.is_none());
        id.ok_or(why)
    };
    let ids = [&one, &video, &two].map(|image| tile(image).unwrap());
    assert_eq!(tile(&video), Ok(ids[1]));
    assert_eq!(tile(&next), Err(Some(NoRoom::InBatch)));
    let ImageChanges { lent, videos, .. } = table.0.end_batch();
    let of = |lent: Vec<LentImage>| -> Vec<_> {
        let mut of: Vec<_> = lent.into_iter().map(|it| (it.id, it.image)).collect();
        of.sort_by_key(|(id, _)| *id);
        of
    };
    assert_eq!(of(lent), [(ids[0], one), (ids[2], two)]);
    assert_eq!(of(videos), [(ids[1], video)]);
}

/// It is known by the level it is to be drawn from: another is none.
#[test]
fn it_tells_the_levels_it_has() {
    let mut table = Table::new();
    let picture = image(16);
    let at = |side| MipmapTarget::TargetPixels(side, side);
    assert!(!table.0.has(&picture, at(8)));
    table.0.begin_tile();
    table.draw(&picture, 1).unwrap();
    table.0.end_tile(true);
    for (side, has) in [(16, false), (9, false), (8, true), (5, true), (4, false)] {
        assert_eq!(table.0.has(&picture, at(side)), has, "{side}");
    }
    assert!(!table.has(&picture));
    assert!(!table.0.has(&picture.with_frame_index(1), at(8)));
    assert!(!table.0.has(&image(16), at(8)));
}

/// Those drawn the longest ago make room, no more than have to, and none
/// that the batch draws.
#[test]
fn the_longest_unused_make_room() {
    let mut table = Table::new();
    let images: Vec<_> = (0..4).map(|_| image(24)).collect();
    for image in &images {
        assert!(table.tile(&[image]));
    }
    let (_, ids) = table.end_batch();
    // Nine of ten: the first is drawn again, so the second goes.
    assert!(table.tile(&[&images[0]]));
    assert_eq!(table.end_batch(), (vec![], vec![]));
    let more = image(20);
    assert!(table.tile(&[&more]));
    assert_eq!(table.end_batch().0, [ids[1]]);
    assert!(!table.has(&images[1]));
    assert!(table.has(&images[0]) && table.has(&images[2]) && table.has(&images[3]));

    // Of two that would do for room, the one of the batch stays.
    assert!(table.tile(&[&images[2]]));
    let large = image(32);
    assert!(table.tile(&[&large]));
    let (gone, new) = table.end_batch();
    assert_eq!((gone, new.len()), (vec![ids[3], ids[0]], 1));
    assert!(table.has(&images[2]) && table.has(&more) && table.has(&large));
    assert_eq!(table.0.bytes, (24 * 24 + 20 * 20 + 32 * 32) * 4);
}

/// Exactly as much as there may be fits, and not a pixel more; so does as
/// many, and not one more.
#[test]
fn the_limits_are_kept_to() {
    let mut table = Table::new();
    let four = [image(16), image(16), image(32), image(32)];
    assert!(table.tile(&four.each_ref()));
    assert_eq!(table.0.bytes, LIMITS.image_bytes);
    table.end_batch();
    assert!(table.tile(&[&image(1)]));
    let (gone, _) = table.end_batch();
    assert_eq!(gone.len(), 1);

    let mut table = Table::new();
    let small: Vec<_> = (0..6).map(|_| image(1)).collect();
    assert!(table.tile(&small[..5].iter().collect::<Vec<_>>()));
    let (_, ids) = table.end_batch();
    assert!(table.tile(&[&small[5]]));
    let (gone, new) = table.end_batch();
    assert_eq!((gone.len(), new.len()), (1, 1));
    assert!(ids.contains(&gone[0]));
}

/// What the batch draws stays till it is over: an image there is no room
/// for beside it has to wait, and lets go of nothing in vain. One too large
/// waits for nothing.
#[test]
fn an_image_without_room_is_told_why() {
    let mut table = Table::new();
    let old = image(8);
    assert!(table.tile(&[&old]));
    let (_, mut before) = table.end_batch();
    let (first, second) = (image(40), image(40));
    assert!(table.tile(&[&first]));
    assert!(!table.tile(&[&second]));
    assert_eq!(table.0.no_room(), Some(NoRoom::InBatch));
    assert!(table.has(&old) && table.has(&first) && !table.has(&second));
    // It is of the tile that asked: the next may be drawn.
    assert!(table.tile(&[&first]));
    let (gone, new) = table.end_batch();
    assert_eq!((gone.len(), new.len()), (0, 1));
    before.extend(new);
    assert!(table.tile(&[&second]));
    assert_eq!(table.end_batch().0, before);

    // The tile's own have to stay too.
    let mut table = Table::new();
    assert!(!table.tile(&[&first, &second]));
    assert_eq!(table.0.no_room(), Some(NoRoom::InBatch));

    for side in [51, 65] {
        let mut table = Table::new();
        assert!(!table.tile(&[&image(side)]), "{side}");
        assert_eq!(table.0.no_room(), Some(NoRoom::AtAll), "{side}");
        assert_eq!(table.0.bytes, 0);
    }
    // Its side, whatever it takes in all; and a level of it may do.
    let mut table = Table::new();
    table.0.begin_tile();
    let long = ImageData::decoded(Size::new(64, 1), vec![255; 64 * 4]);
    assert!(table.draw(&long, 0).is_some());
    let long = ImageData::decoded(Size::new(65, 1), vec![255; 65 * 4]);
    assert_eq!(table.draw(&long, 0), None);
    assert_eq!(table.0.no_room(), Some(NoRoom::AtAll));
    table.0.begin_tile();
    assert!(table.draw(&long, 1).is_some());
}

/// A tile that isn't in the batch in the end leaves no images of its own to
/// send, and keeps none from making room.
#[test]
fn a_tile_left_out_takes_its_images_back() {
    let mut table = Table::new();
    let (shared, own, sent) = (image(16), image(16), image(16));
    assert!(table.tile(&[&sent]));
    table.end_batch();
    assert!(table.tile(&[&shared]));
    table.0.begin_tile();
    for image in [&shared, &own, &sent] {
        assert!(table.draw(image, 0).is_some());
    }
    table.0.end_tile(false);
    assert!(table.has(&shared) && !table.has(&own) && table.has(&sent));
    assert_eq!(table.0.bytes, 2 * 16 * 16 * 4);
    // Of the two that are left, only the batch's stays.
    assert!(table.tile(&[&image(46)]));
    assert!(table.has(&shared) && !table.has(&sent));
    let (gone, new) = table.end_batch();
    assert_eq!((gone.len(), new.len()), (1, 2));
}

/// What isn't an image has no texture, and takes no room.
#[test]
fn no_pixels_are_no_texture() {
    let mut table = Table::new();
    table.0.begin_tile();
    let drawn = table.0.texture(&image(16), (16, 16), 0, || None);
    assert_eq!((drawn, table.0.no_room()), (None, None));
    table.0.end_tile(true);
    assert_eq!((table.0.bytes, table.end_batch()), (0, (vec![], vec![])));
}

/// An image that nobody has any more goes with the batch after the last
/// that draws it, and before any other if room is needed first.
#[test]
fn images_nobody_has_go() {
    let mut table = Table::new();
    let (kept, dropped) = (image(16), image(16));
    assert!(table.tile(&[&kept, &dropped]));
    drop(dropped);
    let (gone, ids) = table.end_batch();
    assert_eq!((gone, ids.len()), (vec![], 2));
    assert_eq!(table.end_batch(), (vec![ids[1]], vec![]));
    assert_eq!(table.0.bytes, 16 * 16 * 4);
    assert_eq!(table.end_batch(), (vec![], vec![]));

    // And without a batch, as soon as that is asked.
    let dropped = image(16);
    assert!(table.tile(&[&dropped]));
    let (_, ids) = table.end_batch();
    assert!(table.0.take_gone().is_empty());
    drop(dropped);
    assert_eq!(table.0.take_gone(), ids);
    assert!(table.0.take_gone().is_empty() && table.has(&kept));
    assert_eq!(table.0.bytes, 16 * 16 * 4);

    let dropped = image(16);
    assert!(table.tile(&[&dropped]));
    table.end_batch();
    assert!(table.has(&kept));
    drop(dropped);
    assert!(table.tile(&[&image(46)]));
    assert!(table.has(&kept));
}

fn tiled(image: ShaderImage) -> TiledShader {
    TiledShader {
        image,
        tile: RectF::new(3.0, 4.0, 10.0, 12.0),
        spacing: SizeF::new(1.0, 2.0),
        repeat_x: true,
        repeat_y: true,
        transform: Affine::IDENTITY,
        filter: FilterQuality::Low,
        decal: false,
    }
}

fn gradient(end: f32) -> ShaderImage {
    let stop = |offset, color| GradientStop { offset, color };
    ShaderImage::Gradient(GradientShader {
        kind: GradientShaderKind::Linear {
            start: PointF::new(0.0, 0.0),
            end: PointF::new(end, 0.0),
        },
        stops: vec![stop(0.0, Color::BLACK), stop(1.0, Color::WHITE)],
        tile_mode: TileMode::Clamp,
        transform: Affine::IDENTITY,
        interpolation: ColorInterpolation::Premultiplied,
    })
}

fn record() -> ShaderImage {
    let mut record = DisplayItemList::record();
    let rect = RectF::new(0.0, 0.0, 1.0, 1.0);
    let flags = PaintFlags::fill(Color::BLACK);
    record.push(PaintOp::DrawRect { rect, flags }, None);
    record.finalize();
    ShaderImage::Record {
        record: Arc::new(record),
        size: SizeF::new(5.0, 5.0),
    }
}

/// The texture of `tiled`, `size` large, and whether it is a new one.
fn draw_cell(images: &mut GpuImages, tiled: &TiledShader, size: (u16, u16)) -> (TextureId, bool) {
    let shader = Arc::new(PaintShader::Tiled(tiled.clone()));
    let cell = CellOf {
        shader: &shader,
        tiled,
        size,
    };
    images.cell(&cell).map_or_else(
        || {
            let id = images.add_cell(&cell, true).unwrap();
            images.drew_cell(id, 0);
            (id, true)
        },
        |id| (id, false),
    )
}

/// A pattern's cell is another's if it is of the same, as large and drawn alike:
/// where it is, and what is seen of it, is no matter.
#[test]
fn a_cell_is_told_by_what_it_is_of() {
    let picture = image(16);
    let size = (11, 14);
    let [one, other] = [record(), record()];
    let ShaderImage::Record { record, .. } = &one else {
        unreachable!("a record");
    };
    let larger = ShaderImage::Record {
        record: Arc::clone(record),
        size: SizeF::new(5.0, 6.0),
    };
    let of_image = |image: &ImageData| ShaderImage::Image(image.clone());
    for (first, others) in [
        (one.clone(), vec![other, larger, gradient(5.0)]),
        (gradient(5.0), vec![gradient(6.0), of_image(&picture)]),
        (
            of_image(&picture),
            vec![
                of_image(&image(16)),
                of_image(&picture.with_frame_index(1)),
                one,
            ],
        ),
    ] {
        let name = format!("{first:?}");
        let mut images = GpuImages::new(&GpuRasterLimits {
            images: 64,
            ..LIMITS
        });
        images.begin_tile();
        let first = tiled(first);
        let (id, is_new) = draw_cell(&mut images, &first, size);
        assert!(is_new);
        let elsewhere = TiledShader {
            tile: RectF::new(30.0, 40.0, 10.0, 12.0),
            repeat_x: false,
            transform: Affine::translate(3.0, 3.0),
            decal: true,
            ..first.clone()
        };
        assert_eq!(
            draw_cell(&mut images, &elsewhere, size),
            (id, false),
            "{name}"
        );
        let mut unlike: Vec<_> = others.into_iter().map(tiled).collect();
        unlike.extend([
            TiledShader {
                tile: RectF::new(3.0, 4.0, 10.0, 13.0),
                ..first.clone()
            },
            TiledShader {
                spacing: SizeF::new(1.0, 1.0),
                ..first.clone()
            },
            TiledShader {
                filter: FilterQuality::High,
                ..first.clone()
            },
        ]);
        for tiled in &unlike {
            assert!(draw_cell(&mut images, tiled, size).1, "{name}: {tiled:?}");
        }
        assert!(draw_cell(&mut images, &first, (11, 15)).1, "{name}");
        assert_eq!(draw_cell(&mut images, &first, size), (id, false));
        // It is no image's level.
        assert_eq!(images.whole(&picture), None);
    }
}

/// One goes with the last who has what it is of: a gradient, which each paint has
/// one of its own of, with the last paint that drew with it.
#[test]
fn a_cell_nobody_has_goes() {
    let size = (4, 4);
    let picture = image(16);
    for kept in [record(), ShaderImage::Image(picture)] {
        let mut images = GpuImages::new(&LIMITS);
        let kept = tiled(kept);
        images.begin_tile();
        let (id, _) = draw_cell(&mut images, &kept, size);
        images.end_tile(true);
        for _ in 0..2 {
            assert_eq!(images.end_batch().gone, []);
        }
        drop(kept);
        assert_eq!(images.end_batch().gone, [id.0]);
    }

    let mut images = GpuImages::new(&LIMITS);
    let [first, second] = [(); 2].map(|()| Arc::new(PaintShader::Tiled(tiled(gradient(5.0)))));
    let draw = |images: &mut GpuImages, shader: &Arc<PaintShader>| {
        let PaintShader::Tiled(tiled) = &**shader else {
            unreachable!("a pattern");
        };
        let cell = CellOf {
            shader,
            tiled,
            size,
        };
        images.begin_tile();
        let id = images.cell(&cell).or_else(|| images.add_cell(&cell, true));
        images.end_tile(true);
        id.unwrap()
    };
    let id = draw(&mut images, &first);
    assert_eq!(draw(&mut images, &second), id);
    images.end_batch();
    drop(first);
    assert_eq!(images.end_batch().gone, []);
    drop(second);
    assert_eq!(images.end_batch().gone, [id.0]);
}

/// Those drawn the longest ago make room for others, as images do.
#[test]
fn cells_make_room_as_images_do() {
    let mut images = GpuImages::new(&LIMITS);
    let all: Vec<_> = (0..6).map(|_| tiled(record())).collect();
    let mut draw = |at: usize| {
        images.begin_tile();
        let (id, is_new) = draw_cell(&mut images, &all[at], (4, 4));
        images.end_tile(true);
        (id.0, is_new, images.end_batch().gone)
    };
    let ids: Vec<_> = (0..5).map(|at| draw(at).0).collect();
    assert_eq!(draw(0), (ids[0], false, vec![]));
    let (_, is_new, gone) = draw(5);
    assert_eq!((is_new, gone), (true, vec![ids[1]]));
    assert_eq!(draw(0), (ids[0], false, vec![]));
    assert!(draw(1).1);
}

/// A tile that isn't in the batch leaves no image there, if none of its cells is
/// either: that another tile's is changes nothing.
#[test]
fn what_a_tile_that_failed_drew_goes() {
    for (has_cell, stays) in [(false, false), (true, true)] {
        let mut images = GpuImages::new(&LIMITS);
        let [first, second] = [tiled(record()), tiled(record())];
        images.begin_tile();
        draw_cell(&mut images, &first, (4, 4));
        images.end_tile(true);

        images.begin_tile();
        if has_cell {
            draw_cell(&mut images, &second, (4, 4));
        }
        let picture = image(16);
        let pixels = || Some(Arc::new(Pixmap::new(16, 16)));
        images.texture(&picture, (16, 16), 0, pixels).unwrap();
        images.end_tile(false);
        assert_eq!(images.whole(&picture).is_some(), stays);
        let batch = images.end_batch();
        assert_eq!(batch.new.len(), usize::from(stays));
        assert_eq!(batch.drawn.len(), 1 + usize::from(has_cell));
    }
}
