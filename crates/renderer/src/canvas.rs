//! Drawing canvases' 2D contexts: what a context recorded (the DOM records
//! each call as paint ops, kept with the context) is played onto its
//! bitmap (`raster`), before a frame is painted, when script
//! reads the pixels, or when it recorded too much (Blink's
//! `CanvasResourceProvider` flushing the context's
//! `MemoryManagedPaintRecorder`). The bitmap is moved to the canvas raster
//! thread (`canvas_raster`) the first time it is drawn on, as Chromium's
//! accelerated canvas is in the GPU process; one made with
//! `willReadFrequently` stays on the main thread, drawn there (Blink's
//! `kPreferCPU`). Or that thread has the GPU process draw it, once that does, if it is of
//! some size or drawn with what that process has. A worker draws what the GPU process
//! doesn't itself: nobody waits for it.

use base::memory::{self, Part};
use canvas::{CanvasData, CanvasFlush};
use compositor_paint::{DisplayItemList, PaintOp};
use gfx::Size;

use crate::canvas_raster::{BitmapInfo, CanvasOf, CanvasRaster, Item, Wanted};

/// Draws what a context made with `settings` recorded in its `data` onto
/// its bitmap, or adds it to `items` for the thread that has the bitmap,
/// the recording gone after; for `Read`, with a snapshot of what it draws,
/// which that thread fills in. A bitmap whose size can have no pixels (or
/// that can't get the memory for them) draws nothing, and so does a context that is
/// lost. It is the context of `of`.
pub(crate) fn flush_data(
    data: &mut CanvasData,
    settings: canvas::CanvasSettings,
    flush: CanvasFlush,
    of: CanvasOf,
    raster: &mut CanvasRaster,
    items: &mut Vec<Item>,
) {
    let _part = memory::part(Part::Canvas);
    let data = &mut *data;
    if data.is_lost {
        data.drop_drawn();
        return;
    }
    let background = canvas::background(settings);
    let mut ops = std::mem::take(&mut data.ops);
    data.matrix = None;
    // Read often, as script says or as it did: drawn here, where reading
    // waits for nothing (Blink's CPU canvas).
    if settings.will_read_frequently || data.drawn_here {
        draw_here(data, ops, !settings.alpha, background, raster.cache());
        return;
    }
    let info = BitmapInfo {
        size: size(data),
        opaque: !settings.alpha,
        background,
    };
    // One of another local root's, from which the canvas was moved to this one's: what it
    // had stays there, and it begins anew.
    if data.resource.as_ref().is_some_and(|it| !raster.has(it)) {
        data.resource = None;
        data.snapshot = None;
    }
    let wanted = Wanted {
        by: of,
        with_its_images: !data.kept_images.is_empty(),
    };
    let id = match &data.resource {
        Some(resource) => resource.id(),
        None if ops.is_empty() || !data.has_valid_size() => return,
        // Moved to the thread or the GPU process, with the pixels it had here, if any.
        None => {
            let size = info.size;
            let on_gpu = raster.new_resource_on_gpu(wanted, size);
            if on_gpu.is_none() && !raster.has_bitmaps() {
                draw_here(data, ops, info.opaque, background, raster.cache());
                return;
            }
            let pixels = data.pixels.take();
            let resource = match on_gpu {
                Some(resource) => {
                    if let Some(pixels) = pixels {
                        let pixels = pixels.into();
                        let (x, y) = (0, 0);
                        ops.insert(0, PaintOp::WritePixels { x, y, size, pixels });
                    }
                    resource
                }
                None => {
                    let resource = raster.new_resource();
                    items.push(Item::Create {
                        id: resource.id(),
                        size,
                        opaque: info.opaque,
                        background,
                        pixels,
                    });
                    resource
                }
            };
            let id = resource.id();
            data.resource = Some(resource);
            data.snapshot = None;
            id
        }
    };
    if !ops.is_empty() {
        data.snapshot = None;
        raster.draw(id, ops, info, wanted, items);
    }
    if flush == CanvasFlush::Read && data.snapshot.is_none() {
        data.snapshot = Some(raster.snapshot(id, info, items));
    }
}

fn size(data: &CanvasData) -> Size {
    let (width, height) = data.size;
    Size::new(width, height)
}

/// Draws `ops` onto the bitmap on this thread using `cache`, allocating the
/// backing pixels the first time.
fn draw_here(
    data: &mut CanvasData,
    ops: Vec<compositor_paint::PaintOp>,
    opaque: bool,
    background: [u8; 4],
    cache: &raster::RasterCache,
) {
    if ops.is_empty() {
        return;
    }
    let size = size(data);
    let Some(pixels) = data.pixels_mut(background) else {
        return;
    };
    let mut list = DisplayItemList::record();
    for op in ops {
        list.push(op, None);
    }
    list.finalize();
    raster::draw_into(&list, cache, size, opaque, pixels);
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use canvas::CanvasSettings;
    use compositor::{CanvasToDraw, ClientSharedImage, Texture};
    use compositor_paint::{PaintFlags, PaintOp};
    use computed_style::{CanvasFont, CanvasTextStyle, Direction, FontFamily, FontKerning};
    use gfx::{Affine, Color, ImageData, RectF};
    use protocol::gpu_raster::GpuRasterClientMsg;

    use super::*;
    use crate::canvas_raster::tests::{ELEMENT, on_gpu, on_gpu_that_has};

    const OF: CanvasOf = CanvasOf::Element(ELEMENT);

    /// A 2×1 canvas's context's data.
    fn data() -> CanvasData {
        CanvasData::new((2, 1))
    }

    /// Records a red fill of the left pixel, as the DOM would.
    fn record_red(data: &mut CanvasData) {
        data.ops.push(PaintOp::SetMatrix {
            transform: Affine::IDENTITY,
        });
        data.ops.push(PaintOp::DrawRect {
            rect: RectF::new(0.0, 0.0, 1.0, 1.0),
            flags: PaintFlags::fill(Color::rgba(255, 0, 0, 128)),
        });
        data.matrix = Some(Affine::IDENTITY);
    }

    /// `flush_data`, what is for the thread sent at once.
    fn flush(
        data: &mut CanvasData,
        settings: CanvasSettings,
        flush: CanvasFlush,
        raster: &mut CanvasRaster,
    ) {
        let mut items = Vec::new();
        flush_data(data, settings, flush, OF, raster, &mut items);
        raster.send(items, false);
    }

    /// The bitmap as script reads it: a `Read` flush, and its snapshot
    /// once the thread filled it in.
    fn read_back(
        data: &mut CanvasData,
        settings: CanvasSettings,
        raster: &mut CanvasRaster,
    ) -> Vec<u8> {
        flush(data, settings, CanvasFlush::Read, raster);
        let snapshot = data.snapshot.clone().expect("a read makes a snapshot");
        assert!(snapshot.wait_ready());
        snapshot.as_bytes().to_vec()
    }

    /// The pixels of a blue canvas 4 by 1 after an SVG file 2 by 1 is drawn on the two in its
    /// middle, whose own two things are over each other: green, and on its right half red.
    fn with_svg(state: canvas::CanvasDrawingState) -> [[u8; 4]; 4] {
        use canvas::image::{CanvasImage, SourceImage, SvgDrawing, draw_image_ops};
        let mut list = DisplayItemList::record();
        for (x, color) in [
            (0.0, Color::rgba(0, 255, 0, 255)),
            (1.0, Color::rgba(255, 0, 0, 255)),
        ] {
            list.push_op(PaintOp::DrawRect {
                rect: RectF::new(x, 0.0, 9.0, 1.0),
                flags: PaintFlags::fill(color),
            });
        }
        list.finalize();
        let svg = SourceImage {
            data: Some(CanvasImage::Svg(SvgDrawing {
                record: Arc::new(list),
                size: gfx::SizeF::new(2.0, 1.0),
            })),
            size: (2.0, 1.0),
            density: (1.0, 1.0),
            origin_clean: true,
        };
        let mut data = CanvasData::new((4, 1));
        let identity = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];
        let blue = PaintOp::DrawRect {
            rect: RectF::new(0.0, 0.0, 4.0, 1.0),
            flags: PaintFlags::fill(Color::rgba(0, 0, 255, 255)),
        };
        let draw = |data: &mut CanvasData, ops| {
            canvas::context::record_ops_into(data, false, identity, ops, true);
            let ops = std::mem::take(&mut data.ops);
            data.matrix = None;
            let cache = raster::RasterCache::default();
            draw_here(data, ops, false, [0; 4], &cache);
        };
        draw(&mut data, vec![blue]);
        *data.state_mut() = state;
        let ops = draw_image_ops(data.state(), &svg, None, ([1.0, 0.0], None));
        draw(&mut data, ops);
        data.pixels.unwrap().as_chunks::<4>().0.try_into().unwrap()
    }

    /// An SVG file on a canvas is one thing, whatever is in it: what is under another in it
    /// doesn't show through, and a mode is of all of it with what the canvas has.
    #[test]
    fn an_svg_file_is_on_a_canvas_as_one_thing() {
        use compositor_paint::BlendMode;
        const BLUE: [u8; 4] = [0, 0, 255, 255];
        const NONE: [u8; 4] = [0; 4];
        let state = canvas::CanvasDrawingState::default;
        let with = |global_composite| {
            with_svg(canvas::CanvasDrawingState {
                global_composite,
                ..state()
            })
        };
        let (green, red) = ([0, 255, 0, 255], [255, 0, 0, 255]);
        assert_eq!(with(BlendMode::SrcOver), [BLUE, green, red, BLUE]);
        assert_eq!(with(BlendMode::Src), [NONE, green, red, NONE]);
        assert_eq!(with(BlendMode::SrcIn), [NONE, green, red, NONE]);
        assert_eq!(with(BlendMode::DstOver), [BLUE; 4]);
        assert_eq!(with(BlendMode::DstOut), [BLUE, NONE, NONE, BLUE]);
        assert_eq!(with(BlendMode::Xor), [BLUE, NONE, NONE, BLUE]);
        let black = [0, 0, 0, 255];
        assert_eq!(with(BlendMode::Multiply), [BLUE, black, black, BLUE]);
        let (cyan, magenta) = ([0, 255, 255, 255], [255, 0, 255, 255]);
        assert_eq!(with(BlendMode::Screen), [BLUE, cyan, magenta, BLUE]);

        let halved = with_svg(canvas::CanvasDrawingState {
            global_alpha: 0.5,
            ..state()
        });
        let near = |pixel: [u8; 4], wanted: [u8; 4]| {
            std::iter::zip(pixel, wanted).all(|(one, other)| one.abs_diff(other) <= 2)
        };
        assert_eq!([halved[0], halved[3]], [BLUE; 2]);
        assert!(near(halved[1], [0, 128, 128, 255]), "{halved:?}");
        assert!(near(halved[2], [128, 0, 128, 255]), "{halved:?}");
        let copied = with_svg(canvas::CanvasDrawingState {
            global_alpha: 0.5,
            global_composite: BlendMode::Src,
            ..state()
        });
        assert_eq!([copied[0], copied[3]], [NONE; 2]);
        assert!(near(copied[1], [0, 128, 0, 128]), "{copied:?}");
        assert!(near(copied[2], [128, 0, 0, 128]), "{copied:?}");
        // Only what is clipped to is replaced.
        let mut path = gfx::Path::new();
        path.add_rect(gfx::PointF::new(0.0, 0.0), gfx::PointF::new(2.0, 1.0));
        let clipped = with_svg(canvas::CanvasDrawingState {
            global_composite: BlendMode::Src,
            clips: vec![path],
            ..state()
        });
        assert_eq!(clipped, [NONE, green, BLUE, BLUE]);
    }

    /// What a flush of `data` has for the thread.
    fn flushed(
        data: &mut CanvasData,
        settings: CanvasSettings,
        raster: &mut CanvasRaster,
    ) -> Vec<Item> {
        let mut items = Vec::new();
        let draw = CanvasFlush::Draw;
        flush_data(data, settings, draw, OF, raster, &mut items);
        items
    }

    /// The canvas that the GPU process is to draw by `items`, and nothing else is to be.
    fn drawn_on_gpu(items: Vec<Item>) -> CanvasToDraw {
        let count = items.len();
        let mut items = items.into_iter();
        let (Some(Item::DrawOnGpu(canvas)), 1) = (items.next(), count) else {
            panic!("{count} items, not one for the GPU");
        };
        canvas
    }

    /// The picture that `data`'s bitmap has in the GPU process.
    fn picture(data: &CanvasData, raster: &CanvasRaster) -> Option<ClientSharedImage> {
        match raster.texture(data.resource.as_ref()?.id())? {
            Texture::Image { image, size } => {
                assert_eq!((size.width, size.height), data.size);
                Some(image)
            }
            texture => panic!("{texture:?}"),
        }
    }

    /// The GPU process draws the canvases of elements, over what it drew of them before; not
    /// those that are small, that no element shows, or that are read often.
    #[test]
    fn a_canvas_an_element_shows_is_drawn_by_the_gpu_process() {
        let (mut raster, _, _) = on_gpu();
        let settings = CanvasSettings::default();
        let mut data = CanvasData::new((200, 100));
        assert!(flushed(&mut data, settings, &mut raster).is_empty());
        assert!(data.resource.is_none());
        record_red(&mut data);
        let ops = data.ops.clone();
        let canvas = drawn_on_gpu(flushed(&mut data, settings, &mut raster));
        assert!(canvas.over.is_none() && !canvas.opaque);
        assert_eq!(canvas.ops, ops);
        let first = picture(&data, &raster);
        assert!(first.is_some() && data.pixels.is_none());

        assert!(flushed(&mut data, settings, &mut raster).is_empty());
        assert_eq!(picture(&data, &raster), first);
        record_red(&mut data);
        let canvas = drawn_on_gpu(flushed(&mut data, settings, &mut raster));
        assert_eq!(canvas.over, first);
        assert_ne!(picture(&data, &raster), first);

        let opaque = CanvasSettings {
            alpha: false,
            ..settings
        };
        let mut data = CanvasData::new((200, 100));
        record_red(&mut data);
        assert!(drawn_on_gpu(flushed(&mut data, opaque, &mut raster)).opaque);

        let mut data = CanvasData::new((200, 10));
        record_red(&mut data);
        assert!(matches!(
            flushed(&mut data, settings, &mut raster)[..],
            [Item::Create { .. }, Item::Draw { .. }]
        ));
        assert!(picture(&data, &raster).is_none());
        let read_often = CanvasSettings {
            will_read_frequently: true,
            ..settings
        };
        let mut data = CanvasData::new((200, 100));
        record_red(&mut data);
        assert!(flushed(&mut data, read_often, &mut raster).is_empty());
        assert!(data.pixels.is_some() && data.resource.is_none());
    }

    /// A small canvas is drawn by the GPU process once it is drawn with what that has, and
    /// from then on: what it has would have to be read for the thread, each time. Not one
    /// that is read often.
    #[test]
    fn a_small_canvas_goes_to_the_gpu_process_for_its_images() {
        struct There;
        impl gfx::TextureBacking for There {
            fn read(&self) -> Option<Vec<u8>> {
                None
            }

            fn is_lost(&self) -> bool {
                false
            }
        }
        let (mut raster, _, _) = on_gpu();
        let settings = CanvasSettings::default();
        let image_of = |image: &ImageData| PaintOp::DrawImage {
            image: image.clone(),
            src: None,
            dst: RectF::new(0.0, 0.0, 1.0, 1.0),
            filter: compositor_paint::FilterQuality::Low,
            flags: None,
        };
        let there = image_of(&ImageData::on_gpu(Size::new(300, 300), There));
        let here = image_of(&ImageData::decoded(Size::new(1, 1), vec![0; 4]));
        let drawn = |data: &mut CanvasData, settings, image: &PaintOp, raster: &mut _| {
            canvas::context::record_op(data, image.clone());
            flushed(data, settings, raster)
        };

        let mut data = data();
        let items = drawn(&mut data, settings, &here, &mut raster);
        assert!(matches!(
            items[..],
            [Item::Create { .. }, Item::Draw { .. }]
        ));
        let items = drawn(&mut data, settings, &there, &mut raster);
        assert!(matches!(items[..], [Item::MoveToGpu { .. }]));
        drawn_on_gpu(drawn(&mut data, settings, &here, &mut raster));

        let mut new = CanvasData::new((2, 1));
        drawn_on_gpu(drawn(&mut new, settings, &there, &mut raster));

        let read_often = CanvasSettings {
            will_read_frequently: true,
            ..settings
        };
        let mut data = CanvasData::new((2, 1));
        assert!(drawn(&mut data, read_often, &there, &mut raster).is_empty());
        assert!(data.resource.is_none());
    }

    /// What a bitmap had here is the first that is drawn there.
    #[test]
    fn a_canvas_goes_to_the_gpu_process_with_its_pixels() {
        let (mut raster, _, _) = on_gpu();
        let mut data = CanvasData::new((200, 100));
        let had: Vec<u8> = (0..200 * 100 * 4).map(|at| at as u8).collect();
        data.pixels = Some(had.clone());
        record_red(&mut data);
        let settings = CanvasSettings::default();
        let canvas = drawn_on_gpu(flushed(&mut data, settings, &mut raster));
        let [
            PaintOp::WritePixels {
                x: 0,
                y: 0,
                size,
                pixels,
            },
            rest @ ..,
        ] = &canvas.ops[..]
        else {
            panic!("{:?}", canvas.ops);
        };
        assert!(*size == Size::new(200, 100) && **pixels == had[..]);
        assert_eq!(rest.len(), 2);
        assert!(data.pixels.is_none());
    }

    /// One that is moved to another window's page has nothing there of what it had, nor is
    /// it drawn on any of that page's own, whose ids are the same.
    #[test]
    fn a_canvas_of_another_local_root_begins_anew() {
        const LEFT: [u8; 8] = [128, 0, 0, 128, 0, 0, 0, 0];
        let settings = CanvasSettings::default();
        let (mut one, mut other) = (CanvasRaster::default(), CanvasRaster::default());
        let (mut moved, mut its) = (data(), data());
        let right = PaintOp::DrawRect {
            rect: RectF::new(1.0, 0.0, 1.0, 1.0),
            flags: PaintFlags::fill(Color::BLACK),
        };
        moved.ops.push(right.clone());
        assert_ne!(read_back(&mut moved, settings, &mut one)[4..], [0; 4]);
        record_red(&mut its);
        assert_eq!(read_back(&mut its, settings, &mut other), LEFT);
        let id = |data: &CanvasData| data.resource.as_ref().unwrap().id();
        assert_eq!(id(&moved), id(&its));

        flush(&mut moved, settings, CanvasFlush::Read, &mut other);
        assert!(moved.resource.is_none() && moved.snapshot.is_none());
        record_red(&mut moved);
        assert_eq!(read_back(&mut moved, settings, &mut other), LEFT);
        its.ops.push(right);
        assert_eq!(read_back(&mut its, settings, &mut other)[..4], LEFT[..4]);
        assert_eq!((one.releases().len(), other.releases().len()), (1, 0));
    }

    /// Nothing is drawn on one that the GPU process lost, which has nothing to read, till its
    /// context is lost; nor then, till that has another bitmap. That one is new: there, or
    /// on the thread once the GPU process draws none any more, till it does again.
    #[test]
    fn a_canvas_that_was_lost_begins_anew_once_its_page_heard() {
        let (mut raster, canvases, _) = on_gpu();
        let settings = CanvasSettings::default();
        let (mut data, mut other) = (CanvasData::new((200, 100)), CanvasData::new((200, 100)));
        let draw = |raster: &mut _, data: &mut _| {
            record_red(data);
            flushed(data, settings, raster)
        };
        // With no room for two.
        let on = GpuRasterClientMsg::On {
            image_bytes: 0,
            canvas_bytes: 200 * 100 * 4 * protocol::viz::CANVAS_PICTURES as u64,
        };
        canvases.told(on);
        drawn_on_gpu(draw(&mut raster, &mut data));
        assert!(drawn_on_gpu(draw(&mut raster, &mut data)).over.is_some());
        // The thread's own, which isn't lost.
        assert_eq!(draw(&mut raster, &mut other).len(), 2);
        assert!(raster.lost().is_empty());

        canvases.told(on);
        let bitmap = data.resource.clone().unwrap();
        assert!(matches!(&raster.lost()[..], [(OF, lost)] if Arc::ptr_eq(lost, &bitmap)));
        assert!(draw(&mut raster, &mut data).is_empty());
        assert!(data.ops.is_empty());
        flush(&mut data, settings, CanvasFlush::Read, &mut raster);
        assert!(canvas::pixels::count_readback(&mut data).is_none());
        let snapshot = canvas::pixels::count_readback(&mut data).unwrap();
        assert!(
            !snapshot.wait_ready(),
            "it isn't to be drawn here with nothing on it"
        );

        data.reset((200, 100));
        data.is_lost = true;
        record_red(&mut data);
        data.pixels = Some(Vec::new());
        assert!(draw(&mut raster, &mut data).is_empty());
        assert!(data.resource.is_none() && data.pixels.is_none() && data.ops.is_empty());
        data.is_lost = false;
        drop((snapshot, bitmap));
        // What the one that is lost took there is given back.
        raster.releases();
        assert!(raster.lost().is_empty());
        assert!(drawn_on_gpu(draw(&mut raster, &mut data)).over.is_none());

        canvases.told(GpuRasterClientMsg::Off);
        assert_eq!(raster.lost().len(), 1);
        data.reset((200, 100));
        let items = draw(&mut raster, &mut data);
        let [Item::Create { pixels: None, .. }, Item::Draw { .. }] = &items[..] else {
            panic!("{} items", items.len());
        };
        assert!(picture(&data, &raster).is_none());
        raster.releases();
        canvases.told(on);
        assert!(raster.lost().is_empty());
        assert!(matches!(
            draw(&mut raster, &mut data)[..],
            [Item::MoveToGpu { .. }]
        ));
    }

    /// Script reads what the GPU process has of a canvas, and the second time it is drawn
    /// here from then on, over that: on no layer of its own any more.
    #[test]
    fn a_canvas_that_is_read_often_comes_back_from_the_gpu_process() {
        let (mut raster, _, _) = on_gpu_that_has(|_, size| {
            Some([0, 255, 0, 255].repeat(size.checked_byte_size().unwrap() / 4))
        });
        let settings = CanvasSettings::default();
        let mut data = CanvasData::new((200, 100));
        record_red(&mut data);
        drawn_on_gpu(flushed(&mut data, settings, &mut raster));
        for is_last in [false, true] {
            let pixels = read_back(&mut data, settings, &mut raster);
            assert_eq!(pixels[..4], [0, 255, 0, 255]);
            let taken = canvas::pixels::count_readback(&mut data);
            assert_eq!(taken.is_some(), is_last);
            if let Some(snapshot) = taken {
                canvas::pixels::take_back(&mut data, &snapshot);
            }
            assert_eq!(picture(&data, &raster).is_none(), is_last);
        }
        record_red(&mut data);
        assert!(flushed(&mut data, settings, &mut raster).is_empty());
        assert_eq!(
            data.pixels.unwrap()[..8],
            [128, 127, 0, 255, 0, 255, 0, 255]
        );
    }

    /// A worker draws what the GPU process doesn't, with no thread, and gives a canvas to
    /// that with its pixels once it takes it. What is read often comes back for good.
    #[test]
    fn a_worker_draws_itself_what_the_gpu_process_does_not() {
        let (_, canvases, _) = on_gpu_that_has(|_, size| {
            Some([0, 255, 0, 255].repeat(size.checked_byte_size().unwrap() / 4))
        });
        let draws = raster::draws_into_for_testing().map(|n| n + 2);
        let mut raster = CanvasRaster::of_worker();
        let settings = CanvasSettings::default();
        let drawn_here = |data: &CanvasData| {
            assert!(data.resource.is_none());
            data.pixels.as_ref().map(|pixels| pixels[..8].to_vec())
        };
        let red = Some(vec![128, 0, 0, 128, 0, 0, 0, 0]);

        let (mut small, mut data) = (data(), CanvasData::new((200, 100)));
        for data in [&mut small, &mut data] {
            record_red(data);
            flush(data, settings, CanvasFlush::Read, &mut raster);
            assert_eq!(drawn_here(data), red);
        }
        assert_eq!(raster::draws_into_for_testing(), draws);
        raster.draw_by(|| Some(canvases.clone()));
        raster.draw_by(|| unreachable!("it has them"));
        record_red(&mut small);
        assert!(flushed(&mut small, settings, &mut raster).is_empty());
        assert!(drawn_here(&small).is_some_and(|pixels| Some(pixels) != red));
        assert_eq!(raster.batches_sent_for_testing(), 0);

        record_red(&mut data);
        let canvas = drawn_on_gpu(flushed(&mut data, settings, &mut raster));
        assert!(canvas.over.is_none());
        assert!(
            matches!(&canvas.ops[..], [PaintOp::WritePixels { pixels, .. }, _, _]
                if Some(pixels[..8].to_vec()) == red)
        );
        // Who reads it waits for who has yet to draw it.
        drop(canvas);
        assert!(picture(&data, &raster).is_some() && data.pixels.is_none());
        for _ in 0..2 {
            let pixels = read_back(&mut data, settings, &mut raster);
            assert_eq!(pixels[..4], [0, 255, 0, 255]);
            if let Some(snapshot) = canvas::pixels::count_readback(&mut data) {
                canvas::pixels::take_back(&mut data, &snapshot);
            }
        }
        record_red(&mut data);
        assert!(flushed(&mut data, settings, &mut raster).is_empty());
        let over_green = vec![128, 127, 0, 255, 0, 255, 0, 255];
        assert_eq!(drawn_here(&data), Some(over_green));
    }

    #[test]
    fn a_flush_sends_the_recording_to_the_thread_and_forgets_it() {
        let draws = raster::draws_into_for_testing();
        let mut raster = CanvasRaster::default();
        let settings = CanvasSettings::default();
        let mut data = data();
        record_red(&mut data);
        flush(&mut data, settings, CanvasFlush::Draw, &mut raster);
        assert!(data.ops.is_empty() && data.matrix.is_none());
        assert!(data.resource.is_some() && data.pixels.is_none());
        // Nothing read: no snapshot made.
        assert!(data.snapshot.is_none());
        assert_eq!(raster.batches_sent_for_testing(), 1);
        assert_eq!(
            read_back(&mut data, settings, &mut raster),
            [128, 0, 0, 128, 0, 0, 0, 0]
        );
        // Drawn again over what is there: 128 and 127 of 255 of the 128
        // under it, 191.75, which Vello's 8-bit blending rounds down.
        record_red(&mut data);
        assert_eq!(
            read_back(&mut data, settings, &mut raster),
            [191, 0, 0, 191, 0, 0, 0, 0]
        );
        assert_eq!(raster::draws_into_for_testing(), draws, "not drawn here");
        // Read again with nothing recorded: the same snapshot, nothing sent.
        let snapshot = data.snapshot.clone();
        assert_eq!(raster.batches_sent_for_testing(), 3);
        flush(&mut data, settings, CanvasFlush::Read, &mut raster);
        assert_eq!(raster.batches_sent_for_testing(), 3);
        assert_eq!(data.snapshot, snapshot);
    }

    /// A drawing that panics, on the thread or here, leaves the bitmap
    /// as it was and is there for the page's log to be told of; the thread
    /// goes on drawing what comes after.
    #[test]
    fn a_drawing_that_fails_is_left_out_and_the_next_is_drawn() {
        for will_read_frequently in [false, true] {
            let settings = CanvasSettings {
                will_read_frequently,
                ..CanvasSettings::default()
            };
            let mut raster = CanvasRaster::default();
            let mut data = data();
            // What script would read: the thread's snapshot, or the
            // pixels here.
            let read = |data: &mut CanvasData, raster: &mut CanvasRaster| {
                if will_read_frequently {
                    flush(data, settings, CanvasFlush::Read, raster);
                    data.pixels.clone().expect("drawn here")
                } else {
                    read_back(data, settings, raster)
                }
            };
            record_red(&mut data);
            let first = [128, 0, 0, 128, 0, 0, 0, 0];
            assert_eq!(read(&mut data, &mut raster), first);
            assert_eq!(raster.cache().take_failure(), None);

            raster.cache().fail_next_for_testing(1);
            record_red(&mut data);
            assert_eq!(read(&mut data, &mut raster), first);
            let failure = raster.cache().take_failure().expect("told");
            assert_eq!(failure.count, 1);
            assert_eq!(raster.cache().take_failure(), None);

            record_red(&mut data);
            assert_eq!(read(&mut data, &mut raster), [191, 0, 0, 191, 0, 0, 0, 0]);
        }
    }

    /// `willReadFrequently`, or read back often: drawn on the main thread,
    /// which reads it at once (Blink's `kPreferCPU`, and its canvas that
    /// disabled acceleration).
    #[test]
    fn a_canvas_read_frequently_is_drawn_here() {
        for (will_read_frequently, drawn_here) in [(true, false), (false, true)] {
            let settings = CanvasSettings {
                will_read_frequently,
                ..CanvasSettings::default()
            };
            let draws = raster::draws_into_for_testing().map(|n| n + 1);
            let mut raster = CanvasRaster::default();
            let mut data = data();
            data.drawn_here = drawn_here;
            record_red(&mut data);
            flush(&mut data, settings, CanvasFlush::Draw, &mut raster);
            assert_eq!(data.pixels, Some(vec![128, 0, 0, 128, 0, 0, 0, 0]));
            assert_eq!(raster::draws_into_for_testing(), draws, "drawn here");
            assert!(data.resource.is_none());
            assert_eq!(raster.batches_sent_for_testing(), 0);
        }
    }

    /// An opaque bitmap starts black, and the pixels it had on the main
    /// thread move with it.
    #[test]
    fn an_opaque_bitmap_starts_black() {
        let opaque = CanvasSettings {
            alpha: false,
            ..CanvasSettings::default()
        };
        let mut raster = CanvasRaster::default();
        let mut data = data();
        record_red(&mut data);
        assert_eq!(
            read_back(&mut data, opaque, &mut raster),
            [128, 0, 0, 255, 0, 0, 0, 255]
        );
        let mut moved = self::data();
        moved.pixels = Some(vec![0, 0, 0, 0, 0, 0, 9, 9]);
        record_red(&mut moved);
        assert_eq!(
            read_back(&mut moved, CanvasSettings::default(), &mut raster),
            [128, 0, 0, 128, 0, 0, 9, 9]
        );
    }

    #[test]
    fn a_bitmap_that_can_have_no_pixels_drops_the_recording() {
        let mut raster = CanvasRaster::default();
        let mut data = data();
        record_red(&mut data);
        data.size = (0, 1);
        flush(
            &mut data,
            CanvasSettings::default(),
            CanvasFlush::Read,
            &mut raster,
        );
        assert!(data.ops.is_empty() && data.resource.is_none() && data.snapshot.is_none());
        assert_eq!(raster.batches_sent_for_testing(), 0);
    }

    #[test]
    fn the_typefaces_drawn_with_stay_cached_for_the_next_flush() {
        let mut data = data();
        let style = CanvasTextStyle {
            font: CanvasFont {
                family: Arc::new([FontFamily::Named("Ahem".into())]),
                ..CanvasFont::default()
            },
            direction: Direction::Ltr,
            letter_spacing: 0.0,
            word_spacing: 0.0,
            kerning: FontKerning::Auto,
            locale: None,
        };
        let text = layout::shape_canvas_text(&mut layout::TextContext::new(true), "X", &style);
        let run = text.runs[0].clone();
        data.ops.push(PaintOp::SetMatrix {
            transform: Affine::IDENTITY,
        });
        data.ops.push(PaintOp::DrawGlyphs {
            font: run.font,
            size: run.size,
            glyphs: run.glyphs.into(),
            positions: run.positions.into(),
            rotations: Arc::default(),
            flags: PaintFlags::fill(Color::rgba(0, 0, 0, 255)),
            embolden: false,
            skew: 0.0,
            variations: run.variations,
            bounds: RectF::new(0.0, -10.0, 20.0, 20.0),
        });
        let mut raster = CanvasRaster::default();
        flush(
            &mut data,
            CanvasSettings::default(),
            CanvasFlush::Draw,
            &mut raster,
        );
        raster.wait_for_idle_for_testing();
        assert_eq!(
            format!("{:?}", raster.cache()),
            "RasterCache { fonts: 1, images: 0 }"
        );
    }
}
