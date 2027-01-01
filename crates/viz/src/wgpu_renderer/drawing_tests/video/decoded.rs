//! Drawing the pictures a decoder leaves on the GPU: what is where the
//! picture is in the decoder's textures, and nothing of what is around it;
//! and when the decoder has the textures again.

#![expect(
    clippy::disallowed_methods,
    reason = "textures of the tests' own, which nothing counts"
)]

use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;

#[cfg(target_os = "linux")]
use viz_platform::linux::test_decoder::{HeldQueue, SlowWork};
#[cfg(target_os = "macos")]
use viz_platform::macos::test_decoder::HeldQueue;
#[cfg(windows)]
use viz_platform::windows::test_decoder::HeldQueue;

use super::*;
use crate::picture_reader::PictureToRead;
use crate::{DecodedPlanes, DecodingDevice, TellClient};

#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
mod by_the_gpu;
#[cfg(target_os = "macos")]
mod by_the_systems_software;

/// What tests have in place of the GPU's decoders of H.264, the system's on the CPU, against
/// what is known of each track, one that is cropped at the left and the top among them.
#[cfg(any(windows, target_os = "linux"))]
#[test]
fn a_stand_in_decodes_what_the_tracks_have() {
    use protocol::video_decoder::DecodedBy;

    use crate::test_decoder::{PictureTextures, SoftwareDecoders, full_range, h264_grays, moving};

    let _gpu = gpu();
    let (grays, moving, full_range) = (h264_grays(), moving(), full_range());
    let mut tracks = vec![(&grays, 0), (&moving, 0), (&full_range, 0)];
    tracks.push((&moving, by_the_gpu::KEY_MIDWAY));
    // OpenH264, which is all that some Linuxes have, makes those that are made from later
    // ones a little off.
    #[cfg(target_os = "linux")]
    if !media_ffmpeg::SystemH264Decoder::takes_fields() {
        tracks.truncate(1);
    }
    for textures in PictureTextures::ALL {
        let decoders = SoftwareDecoders::new(*textures);
        by_the_gpu::decode_the_same((DecodedBy::Hardware, &decoders), &tracks);
    }
}

/// The textures a decoder left a picture in.
#[derive(Debug)]
pub(crate) enum Textures {
    Apart {
        y: wgpu::Texture,
        uv: wgpu::Texture,
    },
    #[cfg(windows)]
    Together(wgpu::Texture),
    /// As `Apart`, but of the memory that the system decodes to, which the image
    /// has.
    #[cfg(target_os = "macos")]
    OfImage {
        planes: [wgpu::Texture; 2],
        _image: viz_platform::macos::DecodedImage,
    },
}

impl Textures {
    /// Of each kind the GPU's decoders leave, all of `coded` in them.
    pub(crate) fn each(device: &DecodingDevice, coded: &Picture) -> Vec<Self> {
        let [y, u, v] = &coded.planes;
        let uv = u.samples.iter().zip(&v.samples);
        let uv: Vec<u8> = uv.flat_map(|(&u, &v)| [u, v]).collect();
        let apart = Self::Apart {
            y: plane(device, y.size, wgpu::TextureFormat::R8Unorm, &y.samples),
            uv: plane(device, u.size, wgpu::TextureFormat::Rg8Unorm, &uv),
        };
        #[cfg(windows)]
        if y.size == Size::new(u.size.width * 2, u.size.height * 2) {
            use viz_platform::windows::{nv12_texture, test_decoder::TestDecoder};
            let device = device.device();
            let mut decoder = TestDecoder::new(device).unwrap();
            let resource = decoder.texture(y.size).unwrap();
            decoder.write(&resource, &y.samples, &uv).unwrap();
            let together = Self::Together(nv12_texture(device, &resource).unwrap());
            return vec![apart, together];
        }
        #[cfg(target_os = "macos")]
        if y.size == Size::new(u.size.width * 2, u.size.height * 2) {
            use viz_platform::macos::test_decoder::decoded_image;
            let image = decoded_image(y.size, &y.samples, &uv).unwrap();
            let of_image = Self::OfImage {
                planes: image.textures(device.device()).unwrap(),
                _image: image,
            };
            return vec![apart, of_image];
        }
        vec![apart]
    }

    pub(crate) fn planes(&self) -> DecodedPlanes<'_> {
        match self {
            Self::Apart { y, uv } => DecodedPlanes::Apart { y, uv },
            #[cfg(windows)]
            Self::Together(texture) => DecodedPlanes::Together(texture),
            #[cfg(target_os = "macos")]
            Self::OfImage {
                planes: [y, uv], ..
            } => DecodedPlanes::Apart { y, uv },
        }
    }
}

/// A texture to sample, of `format`, with `samples` in it, row after row:
/// there already, as a decoder's are.
fn plane(
    device: &DecodingDevice,
    size: Size,
    format: wgpu::TextureFormat,
    samples: &[u8],
) -> wgpu::Texture {
    let extent = wgpu::Extent3d {
        width: size.width,
        height: size.height,
        depth_or_array_layers: 1,
    };
    let texture = device.device().create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: extent,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let layout = wgpu::TexelCopyBufferLayout {
        offset: 0,
        bytes_per_row: Some(samples.len() as u32 / size.height),
        rows_per_image: None,
    };
    let queue = device.queue();
    queue.write_texture(texture.as_image_copy(), samples, layout, extent);
    queue.submit([]);
    let done = wgpu::PollType::wait_indefinitely();
    device.device().poll(done).unwrap();
    texture
}

fn device(display: &Display<WgpuRenderer>) -> DecodingDevice {
    display.renderer().shared_images.decoding_device().unwrap()
}

const fn picture_id(number: u64) -> DecodedPictureId {
    DecodedPictureId {
        decoder: VideoDecoderId(3),
        number,
    }
}

/// The picture at `visible` of `textures` as `mailbox`, `held` till its
/// decoder has them again.
pub(super) fn create_decoded(
    display: &mut Display<WgpuRenderer>,
    mailbox: Mailbox,
    (textures, visible): (&Textures, Rect),
    color_space: YuvColorSpace,
    held: impl Send + Sync + 'static,
) {
    let picture = device(display).picture(textures.planes(), visible, held);
    let id = picture_id(mailbox.0);
    let images = &display.renderer().shared_images;
    images.add_decoded_picture(ChildProcessId::BROWSER, id, picture.unwrap());
    let before = display.shared_image_count(SINK);
    let told = display.create_decoded_image(SINK, mailbox, id, color_space);
    assert_eq!(told, TellClient::Nothing);
    assert_eq!(display.shared_image_count(SINK), before + 1);
}

/// `picture` as decoders leave it, in planes that are larger than it and of another color
/// around it, and where it is in them.
pub(crate) fn surrounded(picture: &Picture) -> (Picture, Rect) {
    let Size { width, height } = picture.size();
    let visible = Rect::new(2, 4, width, height);
    let coded = Size::new(
        (width + 6).next_multiple_of(4),
        (height + 6).next_multiple_of(4),
    );
    let coded = Picture::new(coded, picture.color_space, |plane, x, y| {
        let (left, top) = if plane == 0 { (2, 4) } else { (1, 2) };
        let plane = &picture.planes[plane];
        let (x, y) = (x.checked_sub(left), y.checked_sub(top));
        match x.zip(y) {
            Some((x, y)) if x < plane.size.width && y < plane.size.height => {
                plane.at(i64::from(x), i64::from(y)) as u8
            }
            _ => 0,
        }
    });
    (coded, visible)
}

/// `picture` in textures of each kind a decoder leaves it in, larger than it
/// and of another color around it, as images numbered from `first`.
pub(super) fn create_each(
    display: &mut Display<WgpuRenderer>,
    first: u64,
    picture: &Picture,
) -> Vec<Mailbox> {
    let (coded, visible) = surrounded(picture);
    let each = Textures::each(&device(display), &coded);
    let mailboxes = (first..).map(Mailbox).zip(&each);
    mailboxes
        .map(|(mailbox, textures)| {
            create_decoded(
                display,
                mailbox,
                (textures, visible),
                picture.color_space,
                (),
            );
            mailbox
        })
        .collect()
}

/// The part `visible` of what a decoder left on the GPU in `textures`, for who reads it
/// after its process is done with it: the decoder has it back once `held` is dropped.
pub(crate) fn on_gpu_till(
    images: &GpuSharedImages,
    textures: &Textures,
    visible: Rect,
    held: impl Send + Sync + 'static,
) -> PictureToRead {
    let device = images.decoding_device().unwrap();
    let picture = device.picture(textures.planes(), visible, held).unwrap();
    let (process, id) = (ChildProcessId(7), picture_id(1));
    images.add_decoded_picture(process, id, picture);
    let picture = images.decoded_picture_to_read(process, id).unwrap();
    images.release_decoded_picture(process, id);
    picture
}

/// A decoder of `process` has left a small picture on the GPU as `id`, which it has back once
/// `held` is dropped.
pub(crate) fn leave(
    images: &GpuSharedImages,
    process: ChildProcessId,
    id: DecodedPictureId,
    held: impl Send + Sync + 'static,
) {
    let device = images.decoding_device().unwrap();
    let picture = Picture::solid(Size::new(8, 8), HD, [126, 128, 128]);
    let textures = &Textures::each(&device, &picture)[0];
    let whole = Rect::new(0, 0, 8, 8);
    let picture = device.picture(textures.planes(), whole, held).unwrap();
    images.add_decoded_picture(process, id, picture);
}

/// What a device is given next it does later. Too early, and nothing is seen here.
pub(crate) struct Later {
    is_now: Box<dyn Fn() -> bool>,
    goes_on: Option<JoinHandle<()>>,
}

impl Later {
    pub(crate) fn new(gpu: &GpuContext) -> Self {
        // A queue that is held holds as well who has another driver wait for it.
        #[cfg(target_os = "linux")]
        if let Some(slow) = SlowWork::new(&gpu.adapter).unwrap() {
            slow.holds(&gpu.device, &gpu.queue).unwrap();
            return Self {
                is_now: Box::new(move || slow.is_done()),
                goes_on: None,
            };
        }
        let held = HeldQueue::new(&gpu.queue).unwrap();
        let is_now = Arc::new(AtomicBool::new(false));
        let its = Arc::clone(&is_now);
        let goes_on = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            its.store(true, Ordering::Release);
            drop(held);
        });
        Self {
            is_now: Box::new(move || is_now.load(Ordering::Acquire)),
            goes_on: Some(goes_on),
        }
    }

    pub(crate) fn is_now(&self) -> bool {
        (self.is_now)()
    }
}

impl Drop for Later {
    fn drop(&mut self) {
        if let Some(goes_on) = self.goes_on.take() {
            goes_on.join().unwrap();
        }
    }
}

/// The numbers of the pictures whose textures their decoder has again, as it
/// got them.
#[derive(Clone, Default)]
struct GivenBack(Arc<Mutex<Vec<u32>>>);

impl GivenBack {
    /// What it holds the textures of `number` by.
    fn held(&self, number: u32) -> Held {
        Held(number, self.clone())
    }

    fn take(&self) -> Vec<u32> {
        std::mem::take(&mut self.0.lock().unwrap())
    }
}

const NONE: [u32; 0] = [];

struct Held(u32, GivenBack);

impl Drop for Held {
    fn drop(&mut self) {
        let Self(number, given_back) = self;
        given_back.0.lock().unwrap().push(*number);
    }
}

/// The picture at `visible` of `coded`'s planes, as it is with no more of
/// them than that.
struct Cropped {
    planes: [Plane; 3],
    /// How far into its first sample of U and of V it starts, in pixels.
    from: (f64, f64),
    color_space: YuvColorSpace,
}

impl Cropped {
    fn new(coded: &Picture, visible: Rect) -> Self {
        let (left, top) = (visible.x as u32, visible.y as u32);
        let (right, bottom) = (left + visible.width, top + visible.height);
        let mut pixels = 1;
        let planes = coded.planes.each_ref().map(|plane| {
            let (x0, y0) = (left / pixels, top / pixels);
            let (x1, y1) = (right.div_ceil(pixels), bottom.div_ceil(pixels));
            pixels = 2;
            Plane::new(Size::new(x1 - x0, y1 - y0), |x, y| {
                plane.at(i64::from(x0 + x), i64::from(y0 + y)) as u8
            })
        });
        Self {
            planes,
            from: (f64::from(left % 2), f64::from(top % 2)),
            color_space: coded.color_space,
        }
    }

    /// The color at (`x`, `y`) of it, a pixel being 1 wide.
    fn color_at(&self, x: f64, y: f64) -> [u8; 4] {
        let [luma, u, v] = &self.planes;
        let (across, down) = ((x + self.from.0) / 2.0, (y + self.from.1) / 2.0);
        let samples = [
            luma.bilinear(x, y),
            u.bilinear(across, down),
            v.bilinear(across, down),
        ];
        rgb(self.color_space, samples)
    }
}

/// A decoder's picture is what is at its place in the decoder's textures,
/// wherever that starts and whatever its sides, with nothing of what is
/// around it there mixed in at its edges: as large as it is, twice as large,
/// and a part of it alone.
#[test]
fn a_decoders_picture_is_drawn_from_its_place_in_the_textures() {
    let _gpu = gpu();
    let cases = [
        (Size::new(16, 12), Rect::new(0, 0, 16, 12)),
        // Coded in blocks its sides are no whole number of.
        (Size::new(48, 32), Rect::new(0, 0, 42, 27)),
        (Size::new(16, 12), Rect::new(4, 2, 8, 6)),
        // From an odd pixel, halfway a sample of U and V.
        (Size::new(16, 12), Rect::new(5, 3, 7, 6)),
        (Size::new(16, 12), Rect::new(3, 7, 1, 1)),
        // Decoders' textures have even sides, those apart need not.
        (Size::new(9, 7), Rect::new(1, 2, 8, 5)),
    ];
    for (at, (coded, visible)) in cases.into_iter().enumerate() {
        let color_space = ALL_COLOR_SPACES[at % ALL_COLOR_SPACES.len()];
        // Around it, samples unlike any of its own.
        let coded = Picture::new(coded, color_space, |plane, x, y| {
            let pixels = if plane == 0 { 1 } else { 2 };
            let its = |from: i32, length: u32| {
                from as u32 / pixels..(from as u32 + length).div_ceil(pixels)
            };
            let is_its = its(visible.x, visible.width).contains(&x)
                && its(visible.y, visible.height).contains(&y);
            match plane {
                _ if is_its => (60 + (x * 37 + y * 59 + plane as u32 * 83) % 130) as u8,
                0 => 0,
                _ => 255,
            }
        });
        let Rect { width, height, .. } = visible;
        let whole = Rect::new(0, 0, width, height);
        let (right, lower) = (width / 2, height / 3);
        let part = Rect::new(right as i32, lower as i32, width - right, height - lower);
        for (part, scale) in [(whole, 1), (whole, 2), (part, 1), (part, 2)] {
            let sides = (width as f32, height as f32);
            let uv_rect = RectF::new(
                part.x as f32 / sides.0,
                part.y as f32 / sides.1,
                part.width as f32 / sides.0,
                part.height as f32 / sides.1,
            );
            let place = Rect::new(
                visible.x + part.x,
                visible.y + part.y,
                part.width,
                part.height,
            );
            let expected = Cropped::new(&coded, place);
            let shown = Size::new(part.width * scale, part.height * scale);
            let mut display = display(shown);
            let quads = vec![video(area(shown), uv_rect)];
            submit(
                &mut display,
                frame(shown, SharedQuadState::default(), quads),
            );
            let each = Textures::each(&device(&display), &coded);
            for (mailbox, textures) in (1..).map(Mailbox).zip(&each) {
                create_decoded(&mut display, mailbox, (textures, visible), color_space, ());
                show(&mut display, STREAM, Some(mailbox));
                let copy = draw(&mut display);
                // Between samples, each of Y, U and V may be a byte's one
                // off, which is as much as 3.3 of a color's 255.
                let most = if scale == 1 { 2 } else { 4 };
                let pixel = |at: u32| (f64::from(at) + 0.5) / f64::from(scale);
                for (x, y) in (0..shown.height).flat_map(|y| (0..shown.width).map(move |x| (x, y)))
                {
                    let expected = expected.color_at(pixel(x), pixel(y));
                    let what = (visible, part, textures, x, y);
                    assert_within(most, px(&copy, x, y), expected, what);
                }
            }
        }
    }
}

/// Pictures copied to the GPU and those decoders left there are drawn in one
/// frame, each as what it is.
#[test]
fn copied_and_decoded_pictures_are_drawn_in_one_frame() {
    let _gpu = gpu();
    let colors = [
        [63, 102, 240],
        [173, 42, 26],
        [32, 240, 118],
        [180, 60, 90],
        [90, 160, 60],
    ];
    let column = |at: usize| RectF::new(8.0 * at as f32, 0.0, 8.0, 8.0);
    let size = Size::new(8 * colors.len() as u32, 8);
    let mut display = display(size);
    let mut quads = Vec::new();
    for (at, yuv) in colors.into_iter().enumerate() {
        let picture = Picture::solid(Size::new(6, 5), HD, yuv);
        let first = 10 * (at as u64 + 1);
        let image = if at % 2 == 0 {
            create(&mut display, Mailbox(first), &picture);
            Mailbox(first)
        } else {
            let each = create_each(&mut display, first, &picture);
            each[at / 2 % each.len()]
        };
        let stream = VideoStreamId(first);
        show(&mut display, stream, Some(image));
        quads.push(video_of(stream, column(at), WHOLE));
    }
    submit(&mut display, frame(size, SharedQuadState::default(), quads));
    let copy = draw(&mut display);
    for (at, yuv) in colors.into_iter().enumerate() {
        let expected = rgb(HD, yuv.map(f64::from));
        for x in [0, 4, 7] {
            assert_within(2, px(&copy, 8 * at as u32 + x, 4), expected, (at, x));
        }
    }
}

/// A decoder has a picture's textures again once its image is gone and the
/// GPU has read them for the last time, with nothing else to be done for it;
/// not while a video shows the picture, nor while what draws it is still to
/// be done.
#[test]
fn a_decoder_has_its_textures_again_once_the_gpu_has_read_them() {
    let _gpu = gpu();
    let size = Size::new(8, 8);
    let mut display = display(size);
    let page = frame(
        size,
        SharedQuadState::default(),
        vec![video(area(size), WHOLE)],
    );
    submit(&mut display, page);
    let white = [255; 4];
    let picture = Picture::solid(size, HD, [63, 102, 240]);
    let red = rgb(HD, [63.0, 102.0, 240.0]);
    let whole = Rect::new(0, 0, 8, 8);
    let given_back = GivenBack::default();
    let mut number = 0;
    for textures in Textures::each(&device(&display), &picture) {
        let mut create = |display: &mut Display<WgpuRenderer>| {
            number += 1;
            let mailbox = Mailbox(u64::from(number));
            let held = given_back.held(number);
            create_decoded(display, mailbox, (&textures, whole), HD, held);
            (number, mailbox)
        };
        // One never drawn.
        display.renderer().context.finish();
        let (number, mailbox) = create(&mut display);
        assert_eq!(given_back.take(), NONE);
        display.destroy_shared_image(SINK, mailbox);
        assert_eq!(given_back.take(), [number], "never drawn");

        // One drawn, and the GPU has.
        let (number, mailbox) = create(&mut display);
        show(&mut display, STREAM, Some(mailbox));
        assert_within(2, px(&draw(&mut display), 4, 4), red, "drawn");
        display.renderer().context.finish();
        assert_eq!(given_back.take(), NONE, "its client has it");
        display.destroy_shared_image(SINK, mailbox);
        assert_eq!(given_back.take(), [number], "drawn");
        display.tick_videos();
        assert_within(0, px(&draw(&mut display), 4, 4), white, "gone");

        // One the GPU has yet to draw.
        #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
        {
            #[cfg(target_os = "linux")]
            use viz_platform::linux::test_decoder::HeldQueue;
            #[cfg(target_os = "macos")]
            use viz_platform::macos::test_decoder::HeldQueue;
            #[cfg(windows)]
            use viz_platform::windows::test_decoder::HeldQueue;
            let (number, mailbox) = create(&mut display);
            show(&mut display, STREAM, Some(mailbox));
            display.renderer().context.finish();
            let gpu = HeldQueue::new(&display.renderer().context.queue).unwrap();
            assert!(display.draw_and_swap());
            display.destroy_shared_image(SINK, mailbox);
            assert!(display.renderer().still_reads());
            assert_eq!(given_back.take(), NONE, "it is to be read yet");
            drop(gpu);
            let started = std::time::Instant::now();
            while display.renderer().still_reads() {
                assert!(started.elapsed().as_secs() < 30);
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            assert_eq!(given_back.take(), [number], "read");
        }
    }
}

/// However many textures a picture is in, and however little of them is to be
/// seen, it is counted once, as all its samples.
#[test]
fn a_decoders_picture_is_counted_as_its_samples() {
    let _gpu = gpu();
    let size = Size::new(8, 6);
    let display = display(size);
    let device = device(&display);
    let picture = Picture::solid(size, HD, [63, 102, 240]);
    for textures in Textures::each(&device, &picture) {
        let visible = Rect::new(2, 2, 4, 4);
        let picture = device.picture(textures.planes(), visible, ()).unwrap();
        assert_eq!(picture.counted(), Some((Kind::Video, 8 * 6 + 2 * 4 * 3)));
    }
}

/// The pictures on a device since lost are drawn no more, and their decoder
/// has them back: as each image goes, and at the latest as the device does.
#[test]
fn the_pictures_of_a_lost_device_are_given_back() {
    let _gpu = gpu();
    let size = Size::new(8, 8);
    let mut display = display(size);
    let page = frame(
        size,
        SharedQuadState::default(),
        vec![video(area(size), WHOLE)],
    );
    submit(&mut display, page);
    let picture = Picture::solid(size, HD, [63, 102, 240]);
    let whole = Rect::new(0, 0, 8, 8);
    let given_back = GivenBack::default();
    for (at, kept) in [false, true].into_iter().enumerate() {
        let textures = Textures::each(&device(&display), &picture);
        let mut mailboxes = Vec::new();
        for (textures, number) in textures.iter().zip(1..) {
            let mailbox = Mailbox(100 * at as u64 + u64::from(number));
            let held = given_back.held(number);
            create_decoded(&mut display, mailbox, (textures, whole), HD, held);
            show(&mut display, STREAM, Some(mailbox));
            assert_ne!(px(&draw(&mut display), 4, 4), [255; 4]);
            mailboxes.push(mailbox);
        }
        // One its client hears of too late.
        let late = device(&display).picture(textures[0].planes(), whole, given_back.held(0));
        // As a decoder keeps it while it hears nothing of the loss.
        let decoders = kept.then(|| device(&display));
        display.lose_context();
        assert_eq!(px(&draw(&mut display), 4, 4), [255; 4], "of the last one");
        let images = &display.renderer().shared_images;
        images.add_decoded_picture(ChildProcessId::BROWSER, picture_id(0), late.unwrap());
        let mailbox = Mailbox(100 * at as u64 + 99);
        display.create_decoded_image(SINK, mailbox, picture_id(0), HD);
        show(&mut display, STREAM, Some(mailbox));
        assert_eq!(px(&draw(&mut display), 4, 4), [255; 4], "of the last one");
        mailboxes.push(mailbox);

        for mailbox in mailboxes {
            display.destroy_shared_image(SINK, mailbox);
        }
        drop(decoders);
        let mut numbers = given_back.take();
        numbers.sort_unstable();
        let made = 0..=textures.len() as u32;
        assert_eq!(numbers, made.collect::<Vec<_>>(), "{kept}");
    }
}

/// Textures that aren't the planes of one picture, and a place past them or
/// larger than a video's, are no picture's: the decoder has them again at
/// once.
#[test]
fn what_is_no_picture_is_given_back_at_once() {
    use wgpu::TextureFormat::{R8Unorm, Rg8Unorm};
    let _gpu = gpu();
    let display = display(Size::new(1, 1));
    let device = device(&display);
    let one = |size: Size, format, usage| wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d {
            width: size.width,
            height: size.height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage,
        view_formats: &[],
    };
    let made = |size, format, usage| device.device().create_texture(&one(size, format, usage));
    let sampled = wgpu::TextureUsages::TEXTURE_BINDING;
    let (size, half) = (Size::new(16, 12), Size::new(8, 6));
    let y = &made(size, R8Unorm, sampled);
    let uv = &made(half, Rg8Unorm, sampled);
    let smaller = &made(Size::new(8, 5), Rg8Unorm, sampled);
    let written = &made(half, Rg8Unorm, wgpu::TextureUsages::COPY_DST);
    let but = |other: fn(&mut wgpu::TextureDescriptor<'_>)| {
        let mut descriptor = one(half, Rg8Unorm, sampled);
        other(&mut descriptor);
        device.device().create_texture(&descriptor)
    };
    let two = &but(|uv| uv.size.depth_or_array_layers = 2);
    let and_smaller = &but(|uv| uv.mip_level_count = 2);
    let solid = &but(|uv| uv.dimension = wgpu::TextureDimension::D3);
    let four_a_pixel = &but(|uv| {
        uv.sample_count = 4;
        uv.usage |= wgpu::TextureUsages::RENDER_ATTACHMENT;
    });
    let given_back = GivenBack::default();
    let is_one = |planes, visible: Rect| {
        let picture = device.picture(planes, visible, given_back.held(1));
        let is_one = picture.is_some();
        assert_eq!(given_back.take().is_empty(), is_one);
        drop(picture);
        assert_eq!(given_back.take().is_empty(), !is_one);
        is_one
    };
    let whole = Rect::new(0, 0, 16, 12);
    let apart = DecodedPlanes::Apart { y, uv };
    assert!(is_one(apart, whole));
    assert!(is_one(apart, Rect::new(15, 11, 1, 1)));
    for (what, planes) in [
        ("U and V as Y", DecodedPlanes::Apart { y: uv, uv }),
        ("Y as U and V", DecodedPlanes::Apart { y, uv: y }),
        ("Y alone", DecodedPlanes::Together(y)),
        (
            "U and V of another size",
            DecodedPlanes::Apart { y, uv: smaller },
        ),
        (
            "U and V not to sample",
            DecodedPlanes::Apart { y, uv: written },
        ),
        ("two of U and V", DecodedPlanes::Apart { y, uv: two }),
        (
            "U and V, and smaller ones",
            DecodedPlanes::Apart { y, uv: and_smaller },
        ),
        ("a solid's", DecodedPlanes::Apart { y, uv: solid }),
        (
            "four samples a pixel",
            DecodedPlanes::Apart {
                y,
                uv: four_a_pixel,
            },
        ),
    ] {
        assert!(!is_one(planes, Rect::new(0, 0, 2, 2)), "{what}");
    }
    for visible in [
        Rect::new(0, 0, 17, 12),
        Rect::new(1, 0, 16, 12),
        Rect::new(0, -1, 4, 4),
        Rect::new(0, 0, 0, 12),
    ] {
        assert!(!is_one(apart, visible), "{visible:?}");
    }
    // As large as a video's picture is, in textures of whole blocks; and a
    // row more.
    let (y, uv) = (Size::new(4096, 2320), Size::new(2048, 1160));
    let large = DecodedPlanes::Apart {
        y: &made(y, R8Unorm, sampled),
        uv: &made(uv, Rg8Unorm, sampled),
    };
    assert!(is_one(large, Rect::new(0, 0, 4096, 2304)));
    assert!(!is_one(large, Rect::new(0, 0, 4096, 2305)));
}

/// A decoder's picture is one image, of its own process's: a second is made
/// of nothing, as one of another process's picture, or of one there isn't.
#[test]
fn a_decoders_picture_is_one_image_of_its_own_process() {
    let _gpu = gpu();
    let size = Size::new(8, 8);
    let mut display = display(size);
    let whole = Rect::new(0, 0, 8, 8);
    let textures = &Textures::each(&device(&display), &Picture::solid(size, HD, [90; 3]))[0];
    let given_back = GivenBack::default();
    let add = |display: &Display<WgpuRenderer>, process, id, number| {
        let held = given_back.held(number);
        let picture = device(display).picture(textures.planes(), whole, held);
        let images = &display.renderer().shared_images;
        images.add_decoded_picture(process, id, picture.unwrap());
    };
    let mut images = 0;
    let mut makes = |display: &mut Display<WgpuRenderer>, id| {
        images += 1;
        let before = display.shared_image_count(SINK);
        let told = display.create_decoded_image(SINK, Mailbox(images), id, HD);
        assert_eq!(told, TellClient::Nothing);
        display.shared_image_count(SINK) > before
    };
    let ours = ChildProcessId::BROWSER;
    let of_another_decoder = DecodedPictureId {
        decoder: VideoDecoderId(4),
        number: 1,
    };
    assert!(!makes(&mut display, picture_id(1)), "none yet");
    add(&display, ChildProcessId(2), picture_id(1), 1);
    assert!(!makes(&mut display, picture_id(1)), "another process's");
    add(&display, ours, of_another_decoder, 2);
    assert!(!makes(&mut display, picture_id(1)), "another decoder's");
    add(&display, ours, picture_id(1), 3);
    assert!(!makes(&mut display, picture_id(2)), "another picture");
    assert!(makes(&mut display, picture_id(1)));
    assert!(!makes(&mut display, picture_id(1)), "an image already");
    assert!(makes(&mut display, of_another_decoder));
    assert_eq!(given_back.take(), NONE);
    // One left where one is: as if that had never been.
    add(&display, ChildProcessId(2), picture_id(1), 4);
    assert_eq!(given_back.take(), [1]);
    // Its decoder may look at the others as it has it again, whyever that is.
    let images = display.renderer().shared_images.clone();
    let looks = || {
        let looks = Looks(images.clone());
        let picture = device(&display).picture(textures.planes(), whole, looks);
        images.add_decoded_picture(ours, picture_id(5), picture.unwrap());
    };
    looks();
    add(&display, ours, picture_id(5), 5);
    looks();
    images.release_decoded_picture(ours, picture_id(5));
    looks();
    images.release_decoded_pictures_of(ours);
}

/// What is read back of a picture is what is at its place in its decoder's textures,
/// sample for sample, whichever kind those are, and as long as its process isn't done
/// with it: whether an image was made of it by then or not. No other process reads
/// it, and its decoder doesn't have it back as it is read.
#[test]
fn a_decoders_picture_is_read_back_sample_for_sample() {
    let _gpu = gpu();
    let mut display = display(Size::new(8, 8));
    let ours = ChildProcessId::BROWSER;
    // Rows that are longer than what the GPU copies them at a multiple of.
    let coded = Picture::varied(Size::new(600, 24), HD, 0);
    let given_back = GivenBack::default();
    let mut number = 0;
    for visible in [
        Rect::new(0, 0, 600, 24),
        Rect::new(4, 2, 256, 20),
        Rect::new(34, 6, 511, 17),
        Rect::new(598, 22, 1, 1),
    ] {
        let Cropped { planes, .. } = Cropped::new(&coded, visible);
        let expected = planes.map(|plane| plane.samples).concat();
        for textures in &Textures::each(&device(&display), &coded) {
            for makes_image in [false, true] {
                number += 1;
                let id = picture_id(u64::from(number));
                let held = given_back.held(number);
                let mailbox = Mailbox(id.number);
                let images = display.renderer().shared_images.clone();
                if makes_image {
                    create_decoded(&mut display, mailbox, (textures, visible), HD, held);
                    let again = images.take_decoded_picture(ours, id, HD);
                    assert!(again.is_none(), "there is one");
                } else {
                    let picture = device(&display).picture(textures.planes(), visible, held);
                    images.add_decoded_picture(ours, id, picture.unwrap());
                }
                let to_read = || images.decoded_picture_to_read(ours, id);
                for _ in 0..2 {
                    let samples = to_read().unwrap().read();
                    assert!(samples.as_ref() == Some(&expected), "{visible:?}");
                }
                let others = ChildProcessId(2);
                assert!(images.decoded_picture_to_read(others, id).is_none());
                let last = to_read().unwrap();
                images.release_decoded_picture(ours, id);
                assert!(to_read().is_none(), "its process is done with it");
                if makes_image {
                    display.destroy_shared_image(SINK, mailbox);
                    assert!(!display.renderer().still_reads());
                }
                assert_eq!(given_back.take(), NONE, "it is to be read yet");
                assert!(last.read() == Some(expected.clone()), "{visible:?}");
                let started = std::time::Instant::now();
                while display.renderer().still_reads() {
                    assert!(started.elapsed().as_secs() < 30);
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
                assert_eq!(given_back.take(), [number]);
            }
        }
    }
}

/// Nothing is read of a picture on a device that is lost, by whoever began to before
/// that.
#[test]
fn a_picture_of_a_lost_device_is_not_read() {
    let _gpu = gpu();
    let size = Size::new(8, 8);
    let mut display = display(size);
    let whole = Rect::new(0, 0, 8, 8);
    let page = || frame(size, SharedQuadState::default(), Vec::new());
    for keeps_the_device in [false, true] {
        let images = display.renderer().shared_images.clone();
        let textures = &Textures::each(&device(&display), &Picture::solid(size, HD, [90; 3]))[0];
        create_decoded(&mut display, Mailbox(1), (textures, whole), HD, ());
        let picture = device(&display).picture(textures.planes(), whole, ());
        let ours = ChildProcessId::BROWSER;
        images.add_decoded_picture(ours, picture_id(2), picture.unwrap());
        let to_read = [1, 2].map(|number| {
            let picture = images.decoded_picture_to_read(ours, picture_id(number));
            picture.unwrap()
        });
        let kept = keeps_the_device.then(|| device(&display));
        display.lose_context();
        for picture in to_read {
            assert!(picture.read().is_none(), "{keeps_the_device}");
        }
        drop(kept);
        display.destroy_shared_image(SINK, Mailbox(1));
        submit(&mut display, page());
        draw(&mut display);
    }
}

/// A client that never says that it is done with its pictures has none kept for that
/// once their images are gone, nor anything known of them for long.
#[test]
fn a_picture_whose_image_is_gone_is_forgotten() {
    let _gpu = gpu();
    let size = Size::new(8, 8);
    let mut display = display(size);
    let whole = Rect::new(0, 0, 8, 8);
    let textures = &Textures::each(&device(&display), &Picture::solid(size, HD, [90; 3]))[0];
    let images = display.renderer().shared_images.clone();
    for number in 1..=5 {
        create_decoded(&mut display, Mailbox(number), (textures, whole), HD, ());
        // The one of before, and this.
        assert_eq!(images.decoded_picture_count(), number.min(2) as usize);
        if number > 1 {
            let before = picture_id(number - 1);
            display.destroy_shared_image(SINK, Mailbox(number - 1));
            let ours = ChildProcessId::BROWSER;
            assert!(images.decoded_picture_to_read(ours, before).is_none());
        }
    }
}

/// Looks for a picture of its decoder's as that has its textures again.
struct Looks(Arc<GpuSharedImages>);

impl Drop for Looks {
    fn drop(&mut self) {
        let ours = ChildProcessId::BROWSER;
        let there = self.0.take_decoded_picture(ours, picture_id(6), HD);
        assert!(there.is_none());
    }
}
