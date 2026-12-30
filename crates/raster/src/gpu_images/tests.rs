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
        let ImageChanges { gone, new } = self.0.end_batch();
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
    let ImageChanges { gone, new } = table.0.end_batch();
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

    let dropped = image(16);
    assert!(table.tile(&[&dropped]));
    table.end_batch();
    assert!(table.has(&kept));
    drop(dropped);
    assert!(table.tile(&[&image(46)]));
    assert!(table.has(&kept));
}
