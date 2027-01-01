//! Shared background thread for canvas encoding (`toBlob`,
//! `OffscreenCanvas.convertToBlob`) and `createImageBitmap()` decoding /
//! cropping / resizing: one lazy thread shared across the renderer process
//! (keeping FIFO ordering for `toBlob` callbacks while staying isolated from
//! `style::StylePool` so blocking `wait_ready()` calls and large image decodes
//! never stall main-thread parallel style recalc). Callers capture immutable
//! snapshots synchronously; pending `CanvasRaster` snapshots are waited on
//! here, never on the caller's thread. Finished results are posted back to the
//! requesting thread (`MainThreadTask` or `WorkerTask`).

use std::borrow::Cow;
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::thread::JoinHandle;

use base::memory::{self, Part};
use base::numerics::f32_from_f64;
use canvas::bitmap::{
    ImageBitmapData, ImageBitmapOptions, ImageBitmapSourceData, ImageOrientation, ResizeQuality,
    convert_alpha_in_place, crop_and_convert, flip_y_in_place, target_resize_dimensions,
};
use canvas::color::convert_colors;
use canvas::export::{ExportBitmap, ImageEncoding};
use canvas::image::SvgDrawing;
use canvas::pixels::{source_rect, zeroed_pixels};
use compositor_paint::{DisplayItemList, PaintOp};
use dom::{CanvasEncode, ImageBitmapJob};
use gfx::{PredefinedColorSpace, RectF};

use crate::task_queue::MainThreadScheduler;
use crate::worker_thread::{WorkerScheduler, WorkerTask, post_task};

enum EncodeTarget {
    Main(Arc<MainThreadScheduler>),
    Worker(Weak<WorkerScheduler>),
}

impl EncodeTarget {
    fn deliver_encoded(self, id: u64, file: Option<Vec<u8>>) {
        match self {
            Self::Main(to_main) => to_main.post_canvas_encoded(id, file),
            Self::Worker(to_worker) => {
                if let Some(tasks) = to_worker.upgrade() {
                    post_task(&tasks, WorkerTask::CanvasEncoded { id, file });
                }
            }
        }
    }

    fn deliver_bitmap(self, id: u64, bitmap: Option<Box<ImageBitmapData>>) {
        match self {
            Self::Main(to_main) => to_main.post_image_bitmap_ready(id, bitmap),
            Self::Worker(to_worker) => {
                if let Some(tasks) = to_worker.upgrade() {
                    post_task(&tasks, WorkerTask::ImageBitmapReady { id, bitmap });
                }
            }
        }
    }
}

enum CodecWork {
    Encode(CanvasEncode),
    DecodeBitmap(ImageBitmapJob),
}

struct CodecJob {
    work: CodecWork,
    target: EncodeTarget,
}

impl CodecJob {
    fn fail(self) {
        match self.work {
            CodecWork::Encode(encode) => self.target.deliver_encoded(encode.id, None),
            CodecWork::DecodeBitmap(job) => self.target.deliver_bitmap(job.id, None),
        }
    }
}

/// The process-wide lazy encoder/decoder thread shared by the main thread and workers.
pub(crate) struct CanvasEncoder {
    to_main: Arc<MainThreadScheduler>,
    thread: Mutex<Option<EncoderThread>>,
}

struct EncoderThread {
    sender: Option<mpsc::Sender<CodecJob>>,
    handle: Option<JoinHandle<()>>,
}

impl CanvasEncoder {
    pub(crate) fn new(to_main: Arc<MainThreadScheduler>) -> Self {
        Self {
            to_main,
            thread: Mutex::new(None),
        }
    }

    /// Sends `encode` on behalf of the main thread (`toBlob` or main-thread
    /// `OffscreenCanvas.convertToBlob`).
    pub(crate) fn send(&self, encode: CanvasEncode) {
        self.send_work(
            CodecWork::Encode(encode),
            EncodeTarget::Main(self.to_main.clone()),
        );
    }

    /// Sends `encode` on behalf of a worker thread (`convertToBlob`), posting
    /// the result back to `to_worker` if it is still alive.
    pub(crate) fn send_to_worker(&self, encode: CanvasEncode, to_worker: Weak<WorkerScheduler>) {
        self.send_work(CodecWork::Encode(encode), EncodeTarget::Worker(to_worker));
    }

    /// Sends a `createImageBitmap()` job on behalf of the main thread.
    pub(crate) fn send_bitmap(&self, job: ImageBitmapJob) {
        self.send_work(
            CodecWork::DecodeBitmap(job),
            EncodeTarget::Main(self.to_main.clone()),
        );
    }

    /// Sends a `createImageBitmap()` job on behalf of a worker thread.
    pub(crate) fn send_bitmap_to_worker(
        &self,
        job: ImageBitmapJob,
        to_worker: Weak<WorkerScheduler>,
    ) {
        self.send_work(
            CodecWork::DecodeBitmap(job),
            EncodeTarget::Worker(to_worker),
        );
    }

    fn send_work(&self, work: CodecWork, target: EncodeTarget) {
        let job = CodecJob { work, target };
        let sent = {
            let mut guard = self.thread.lock().unwrap_or_else(PoisonError::into_inner);
            match ensure_thread(&mut guard) {
                Some(sender) => sender.send(job).map_err(|error| error.0),
                None => Err(job),
            }
        };
        if let Err(job) = sent {
            job.fail();
        }
    }
}

fn ensure_thread(slot: &mut Option<EncoderThread>) -> Option<&mpsc::Sender<CodecJob>> {
    if slot.is_none() {
        let (sender, receiver) = mpsc::channel();
        let handle = std::thread::Builder::new()
            .name("CanvasEncoder".into())
            .spawn(move || {
                let _part = memory::part(Part::Canvas);
                run(&receiver)
            });
        let handle = match handle {
            Ok(handle) => handle,
            Err(error) => {
                tracing::error!(%error, "can't start the canvas encoder thread");
                return None;
            }
        };
        *slot = Some(EncoderThread {
            sender: Some(sender),
            handle: Some(handle),
        });
    }
    slot.as_ref()?.sender.as_ref()
}

impl Drop for CanvasEncoder {
    fn drop(&mut self) {
        let Some(mut thread) = self
            .thread
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        else {
            return;
        };
        drop(thread.sender.take());
        if let Some(handle) = thread.handle.take() {
            drop(handle.join());
        }
    }
}

fn run(receiver: &Receiver<CodecJob>) {
    while let Ok(job) = receiver.recv() {
        match job.work {
            CodecWork::Encode(encode) => {
                let _span = trace_event::trace_event!("CanvasEncoder::encode", id = encode.id);
                let file = encode
                    .bitmap
                    .as_ref()
                    .and_then(|bitmap| encode_bitmap(bitmap, encode.encoding));
                // Dropped if the requesting thread is shutting down.
                job.target.deliver_encoded(encode.id, file);
            }
            CodecWork::DecodeBitmap(request) => {
                let _span =
                    trace_event::trace_event!("CanvasEncoder::image_bitmap", id = request.id);
                let bitmap = build_image_bitmap(request.source, request.options).map(Box::new);
                job.target.deliver_bitmap(request.id, bitmap);
            }
        }
    }
}

/// Decodes, orients, crops, resizes, and converts alpha for a
/// `createImageBitmap()` request (`None` on invalid/corrupt image, oversized
/// output, allocation failure, or abandoned pending snapshot).
pub(crate) fn build_image_bitmap(
    source: ImageBitmapSourceData,
    options: ImageBitmapOptions,
) -> Option<ImageBitmapData> {
    let want_premultiplied = options.wants_premultiplied();
    let apply_exif = options.applies_exif_orientation();
    let color_space = match &source {
        ImageBitmapSourceData::Pixels { color_space, .. } => *color_space,
        // What decodes a file makes it so.
        _ => PredefinedColorSpace::Srgb,
    };

    let (origin_clean, cur_size, mut pixels) = match source {
        ImageBitmapSourceData::Pixels {
            data,
            size,
            premultiplied,
            origin_clean,
            ..
        } => {
            let shown = gfx::Size::new(size.0, size.1);
            let is_as_asked = options.crop.is_none()
                && options.resize_width.is_none()
                && options.resize_height.is_none()
                && options.image_orientation != ImageOrientation::FlipY
                && premultiplied == want_premultiplied
                && color_space == options.color_space;
            // What the GPU process has stays there, if nothing is to be done to it.
            if is_as_asked && data.is_on_gpu() && data.decoded == Some(shown) {
                let image = ImageBitmapData::new(size, data, want_premultiplied, origin_clean);
                return canvas::is_valid_bitmap_size(size).then_some(image);
            }
            let mut pixels = data.pixels()?;
            // A video's may not be square, and are fewer then than it is shown with.
            if let Some(own) = data.decoded.filter(|own| *own != shown) {
                pixels = Cow::Owned(raster::resize_rgba8(
                    pixels.into_owned(),
                    own,
                    shown,
                    raster::ResizeFilter::Low,
                    premultiplied,
                )?);
            }
            if is_as_asked {
                if !canvas::is_valid_bitmap_size(size)
                    || pixels.len() != canvas::pixels::pixel_bytes(size.0, size.1)?
                {
                    return None;
                }
                // Those that were made for this are its own.
                let made = match pixels {
                    Cow::Owned(pixels) => Some(pixels),
                    Cow::Borrowed(_) => None,
                };
                let image = made.map_or(data, |made| gfx::ImageData::decoded(shown, made));
                return Some(ImageBitmapData::new(
                    size,
                    image,
                    want_premultiplied,
                    origin_clean,
                ));
            }
            let (out_size, out) = crop_and_convert(
                size,
                Some(&pixels),
                [0; 4],
                premultiplied,
                options.crop,
                want_premultiplied,
            )?;
            (origin_clean, out_size, out)
        }
        ImageBitmapSourceData::Encoded {
            bytes,
            frame_index,
            origin_clean,
        } => {
            let (decoded_size, mut raw) = if frame_index == 0 {
                raster::decode_rgba8(bytes.as_ref().as_ref(), apply_exif)?
            } else {
                raster::decode_frame_rgba8(bytes.as_ref().as_ref(), frame_index, apply_exif)?
            };
            let src_size = (decoded_size.width, decoded_size.height);
            if options.crop.is_none() {
                if !canvas::is_valid_bitmap_size(src_size) {
                    return None;
                }
                convert_alpha_in_place(&mut raw, false, want_premultiplied);
                (origin_clean, src_size, raw)
            } else {
                let (out_size, out) = crop_and_convert(
                    src_size,
                    Some(&raw),
                    [0; 4],
                    false,
                    options.crop,
                    want_premultiplied,
                )?;
                (origin_clean, out_size, out)
            }
        }
        ImageBitmapSourceData::Svg {
            drawing,
            size,
            origin_clean,
        } => {
            let (size, pixels) = draw_svg(drawing, size, &options)?;
            (origin_clean, size, pixels)
        }
        ImageBitmapSourceData::Blank {
            size,
            background,
            origin_clean,
        } => {
            let (out_size, out) = crop_and_convert(
                size,
                None,
                background,
                true,
                options.crop,
                want_premultiplied,
            )?;
            (origin_clean, out_size, out)
        }
    };

    let dst_size = target_resize_dimensions(cur_size, options.resize_width, options.resize_height)?;
    if dst_size != cur_size {
        let filter = match options.resize_quality {
            ResizeQuality::Pixelated => raster::ResizeFilter::Nearest,
            ResizeQuality::Low => raster::ResizeFilter::Low,
            ResizeQuality::Medium => raster::ResizeFilter::Medium,
            ResizeQuality::High => raster::ResizeFilter::High,
        };
        pixels = raster::resize_rgba8(
            pixels,
            gfx::Size::new(cur_size.0, cur_size.1),
            gfx::Size::new(dst_size.0, dst_size.1),
            filter,
            want_premultiplied,
        )?;
    }
    let to = options.color_space;
    convert_colors(&mut pixels, want_premultiplied, color_space, to);
    if options.image_orientation == ImageOrientation::FlipY {
        flip_y_in_place(&mut pixels, dst_size);
    }
    Some(ImageBitmapData::new(
        dst_size,
        gfx::ImageData::decoded(gfx::Size::new(dst_size.0, dst_size.1), pixels),
        want_premultiplied,
        origin_clean,
    ))
}

/// The part of `drawing`, which is `size` big, that `options` want, at the size they want it:
/// drawn that large, not resized after (Blink's `ImageBitmap::RasterizeImageOnBackgroundThread`).
fn draw_svg(
    drawing: SvgDrawing,
    size: (u32, u32),
    options: &ImageBitmapOptions,
) -> Option<((u32, u32), Vec<u8>)> {
    let (x, y, width, height) = match options.crop {
        Some([x, y, width, height]) => source_rect(x, y, width, height),
        None => (0, 0, size.0, size.1),
    };
    let to =
        target_resize_dimensions((width, height), options.resize_width, options.resize_height)?;
    let mut pixels = zeroed_pixels(to.0, to.1)?;
    let (across, down) = (
        f64::from(to.0) / f64::from(width),
        f64::from(to.1) / f64::from(height),
    );
    #[expect(
        clippy::cast_precision_loss,
        reason = "no larger than two of a page's i32s"
    )]
    let (x, y) = (x as f64, y as f64);
    let mut list = DisplayItemList::record();
    list.push_op(PaintOp::DrawRecord {
        record: drawing.record,
        size: drawing.size,
        dst: RectF::new(
            f32_from_f64(-x * across),
            f32_from_f64(-y * down),
            f32_from_f64(f64::from(size.0) * across),
            f32_from_f64(f64::from(size.1) * down),
        ),
    });
    list.finalize();
    raster::draw_into(
        &list,
        &raster::RasterCache::default(),
        gfx::Size::new(to.0, to.1),
        false,
        &mut pixels,
    );
    convert_alpha_in_place(&mut pixels, true, options.wants_premultiplied());
    Some((to, pixels))
}

/// `bitmap` as a file of `encoding`, its pixels waited for (Blink's
/// `ImageEncoder`): `None` if they never came, or can't be encoded.
pub(crate) fn encode_bitmap(bitmap: &ExportBitmap, encoding: ImageEncoding) -> Option<Vec<u8>> {
    if !bitmap.pixels.wait_ready() {
        return None;
    }
    let pixels = bitmap.pixels.as_bytes();
    let size = gfx::Size::new(bitmap.size.0, bitmap.size.1);
    match encoding {
        ImageEncoding::Png => raster::encode_png(pixels, size, bitmap.alpha),
        ImageEncoding::Jpeg { quality } => raster::encode_jpeg(pixels, size, bitmap.alpha, quality),
        ImageEncoding::Webp => raster::encode_webp(pixels, size, bitmap.alpha),
    }
}

#[cfg(test)]
mod tests {
    use canvas::bitmap::PremultiplyAlpha;
    use compositor_paint::PaintFlags;
    use gfx::{ImageData, Size};

    use super::*;

    /// Two pixels, black and white, that are made each time they are asked for.
    struct Two(Mutex<u32>);

    impl gfx::ImageGenerator for Two {
        fn pixels(&self) -> Option<Vec<u8>> {
            *self.0.lock().unwrap() += 1;
            Some(vec![0, 0, 0, 255, 255, 255, 255, 255])
        }
    }

    fn bitmap(size: (u32, u32), options: ImageBitmapOptions) -> (Vec<u8>, Arc<Two>, ImageData) {
        let two = Arc::new(Two(Mutex::new(0)));
        let made = Arc::clone(&two) as Arc<dyn gfx::ImageGenerator>;
        let source = ImageBitmapSourceData::Pixels {
            data: ImageData::generated(Size::new(2, 1), ImageData::next_id(), made),
            size,
            premultiplied: true,
            color_space: PredefinedColorSpace::Srgb,
            origin_clean: true,
        };
        let image = build_image_bitmap(source, options).unwrap().image;
        // One channel of each.
        let pixels = image.pixels().unwrap().iter().step_by(4).copied().collect();
        (pixels, two, image)
    }

    /// The bitmap has them as they are now, whatever becomes of what made them.
    #[test]
    fn a_bitmap_has_pixels_of_its_own() {
        let (pixels, two, image) = bitmap((2, 1), ImageBitmapOptions::default());
        assert_eq!(pixels, [0, 255]);
        assert_eq!(image.pixels().unwrap().len(), 8);
        assert_eq!(*two.0.lock().unwrap(), 1);
    }

    /// What the GPU process has is read only if something is to be done to it.
    #[test]
    fn a_bitmap_of_what_the_gpu_has_stays_there() {
        struct Kept(Arc<Mutex<u32>>);
        impl gfx::TextureBacking for Kept {
            fn read(&self) -> Option<Vec<u8>> {
                *self.0.lock().unwrap() += 1;
                Some(vec![0, 0, 0, 255, 255, 255, 255, 255])
            }

            fn is_lost(&self) -> bool {
                false
            }
        }
        let reads = Arc::new(Mutex::new(0));
        let data = ImageData::on_gpu(Size::new(2, 1), Kept(reads.clone()));
        let of = |size| ImageBitmapSourceData::Pixels {
            data: data.clone(),
            size,
            premultiplied: true,
            color_space: PredefinedColorSpace::Srgb,
            origin_clean: false,
        };
        let same = build_image_bitmap(of((2, 1)), ImageBitmapOptions::default()).unwrap();
        assert_eq!((same.image.id, same.size), (data.id, (2, 1)));
        assert!(same.premultiplied && !same.origin_clean);
        assert_eq!(*reads.lock().unwrap(), 0);

        let second = ImageBitmapOptions {
            crop: Some([1, 0, 1, 1]),
            ..Default::default()
        };
        let second = build_image_bitmap(of((2, 1)), second).unwrap();
        assert!(!second.image.is_on_gpu());
        assert_eq!(second.image.as_bytes(), [255; 4]);
        let wider = build_image_bitmap(of((4, 1)), ImageBitmapOptions::default()).unwrap();
        assert_eq!((wider.size, wider.image.as_bytes().len()), ((4, 1), 16));
    }

    /// They stand for the colors that are asked for, whatever else is done to them.
    #[test]
    fn colors_are_of_the_color_space_that_is_asked_for() {
        use PredefinedColorSpace::{DisplayP3, Srgb};
        let red = |color_space| ImageBitmapSourceData::Pixels {
            data: ImageData::decoded(Size::new(1, 1), vec![255, 0, 0, 255]),
            size: (1, 1),
            premultiplied: false,
            color_space,
            origin_clean: true,
        };
        let made = |source, color_space, premultiply_alpha| {
            let options = ImageBitmapOptions {
                color_space,
                premultiply_alpha,
                ..Default::default()
            };
            let image = build_image_bitmap(source, options).unwrap().image;
            image.pixels().unwrap().into_owned()
        };
        for alpha in [PremultiplyAlpha::None, PremultiplyAlpha::Premultiply] {
            assert_eq!(made(red(Srgb), DisplayP3, alpha), [234, 51, 35, 255]);
            assert_eq!(made(red(DisplayP3), DisplayP3, alpha), [255, 0, 0, 255]);
            assert_eq!(made(red(Srgb), Srgb, alpha), [255, 0, 0, 255]);
        }
        let green = ImageBitmapSourceData::Pixels {
            data: ImageData::decoded(Size::new(1, 1), vec![204, 77, 51, 128]),
            size: (1, 1),
            premultiplied: false,
            color_space: DisplayP3,
            origin_clean: true,
        };
        let same = made(green, Srgb, PremultiplyAlpha::None);
        assert_eq!(same, [221, 64, 37, 128]);
        // A file's are of sRGB.
        let bytes = raster::encode_png(&[255, 0, 0, 255], Size::new(1, 1), gfx::AlphaType::Opaque);
        let file = ImageBitmapSourceData::Encoded {
            bytes: Arc::new(bytes.unwrap()),
            frame_index: 0,
            origin_clean: true,
        };
        let of_file = made(file, DisplayP3, PremultiplyAlpha::None);
        assert_eq!(of_file, [234, 51, 35, 255]);
    }

    /// An SVG file 4 by 2, its left half red and the other half as red and green as it is
    /// clear, in a space twice as large.
    fn svg() -> ImageBitmapSourceData {
        let mut list = DisplayItemList::record();
        for (x, color) in [(0.0, [255, 0, 0, 255]), (4.0, [255, 255, 0, 128])] {
            let [r, g, b, a] = color;
            list.push_op(PaintOp::DrawRect {
                rect: RectF::new(x, 0.0, 4.0, 4.0),
                flags: PaintFlags::fill(gfx::Color::rgba(r, g, b, a)),
            });
        }
        list.finalize();
        ImageBitmapSourceData::Svg {
            drawing: SvgDrawing {
                record: Arc::new(list),
                size: gfx::SizeF::new(8.0, 4.0),
            },
            size: (4, 2),
            origin_clean: false,
        }
    }

    /// It is drawn as large as it is wanted, and not from pixels of its own size: what is on
    /// two sides of an edge doesn't run into each other, however large it is.
    #[test]
    fn an_svg_file_is_drawn_at_the_size_that_is_wanted() {
        const RED: [u8; 4] = [255, 0, 0, 255];
        const CLEAR: [u8; 4] = [128, 128, 0, 128];
        const NONE: [u8; 4] = [0; 4];
        let made = |options| {
            let bitmap = build_image_bitmap(svg(), options).unwrap();
            assert!(!bitmap.origin_clean);
            let pixels = bitmap.image.pixels().unwrap().into_owned();
            (bitmap.size, pixels.as_chunks::<4>().0.to_vec())
        };
        let options = ImageBitmapOptions::default();
        let row = [RED, RED, CLEAR, CLEAR];
        assert_eq!(made(options), ((4, 2), [row; 2].concat()));

        let resized = ImageBitmapOptions {
            resize_width: Some(12),
            ..options
        };
        let row = [[RED; 6], [CLEAR; 6]].concat();
        assert_eq!(made(resized), ((12, 6), vec![row; 6].concat()));

        // A part of it, and past it; as many times as large as that is to be.
        let part = ImageBitmapOptions {
            crop: Some([1, 1, 4, 2]),
            ..options
        };
        let (row, empty) = ([RED, CLEAR, CLEAR, NONE], [NONE; 4]);
        assert_eq!(made(part), ((4, 2), [row, empty].concat()));
        let both = ImageBitmapOptions {
            resize_height: Some(4),
            ..part
        };
        let row = [[RED; 2], [CLEAR; 2], [CLEAR; 2], [NONE; 2]].concat();
        let rows = [&row[..], &row, &[NONE; 8], &[NONE; 8]];
        assert_eq!(made(both), ((8, 4), rows.concat()));

        let flipped = ImageBitmapOptions {
            image_orientation: ImageOrientation::FlipY,
            premultiply_alpha: PremultiplyAlpha::None,
            ..part
        };
        let row = [RED, [255, 255, 0, 128], [255, 255, 0, 128], NONE];
        assert_eq!(made(flipped), ((4, 2), [[NONE; 4], row].concat()));

        for (width, height) in [(0, 1), (1, 0), (65536, 1)] {
            let options = ImageBitmapOptions {
                resize_width: Some(width),
                resize_height: Some(height),
                ..options
            };
            assert!(build_image_bitmap(svg(), options).is_none());
        }
        let nothing = ImageBitmapOptions {
            crop: Some([0, 0, 0, 2]),
            ..options
        };
        assert!(build_image_bitmap(svg(), nothing).is_none());
    }

    /// Those of a video are as many as it is shown with before a part is taken of them.
    #[test]
    fn pixels_that_arent_square_are_made_so() {
        let (whole, ..) = bitmap((2, 3), ImageBitmapOptions::default());
        assert_eq!(whole, [0, 255, 0, 255, 0, 255]);
        let part = ImageBitmapOptions {
            crop: Some([1, 1, 1, 2]),
            ..Default::default()
        };
        assert_eq!(bitmap((2, 3), part).0, [255, 255]);
    }
}
