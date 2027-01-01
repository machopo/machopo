//! What stands in for a decoder on the GPU in tests, those of the crates above
//! too: a machine may have none, or one that gives other pictures than the next
//! one's. It decodes by the CPU, and leaves the pictures on the GPU as one there
//! does.

use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::Duration;

use gfx::{Rect, Size};
use media_ffmpeg::{VideoDecoder, VideoLimits};
#[cfg(target_os = "macos")]
use protocol::video_decoder::DecodedBy;
use protocol::video_decoder::{DecodedPictureInfo, VideoCodec, VideoDecoderConfig};
use protocol::viz::{MAX_TEXTURE_SIZE, MAX_VIDEO_PIXELS, chroma_size};

use crate::decoded_pictures::{DecodedPicture, DecodedPlanes, DecodingDevice};
use crate::video_decoders::{
    CantDecode, Decoded, PictureDecoder, PictureDecoderFactory, UnfinishedPicture, time_of,
    timestamp_of,
};

/// What a decoder leaves a picture in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PictureTextures {
    /// Y in one, U and V in another: on any system.
    Apart,
    /// All in one of NV12, as Direct3D's decoders do.
    #[cfg(windows)]
    Together,
}

impl PictureTextures {
    /// Those there are here, what this system's decoders have last.
    pub const ALL: &[Self] = &[
        Self::Apart,
        #[cfg(windows)]
        Self::Together,
    ];
}

/// The textures that a decoder has for pictures of one size: a few, each of
/// which it writes again once nothing reads what was there.
pub struct TexturePool {
    device: DecodingDevice,
    kind: PictureTextures,
    size: Size,
    textures: Vec<Textures>,
    /// Which of them nothing reads. Each picture has it too: they end on any
    /// thread, the pool there still or not.
    free: Arc<Mutex<Vec<usize>>>,
    /// Held weakly by each picture that something may read.
    out: Arc<()>,
}

/// Puts a picture's samples in its textures: those of Y, and those of U and V in
/// turn.
type Write = Box<dyn FnMut(&[u8], &[u8]) -> Result<(), CantDecode>>;

struct Textures {
    planes: Vec<wgpu::Texture>,
    write: Write,
    /// The gray that the picture there is of, if it is of one.
    gray: Option<u8>,
}

/// What a picture has its textures by.
struct Held {
    textures: usize,
    free: Arc<Mutex<Vec<usize>>>,
    _out: Weak<()>,
}

impl Drop for Held {
    fn drop(&mut self) {
        let mut free = self.free.lock().unwrap_or_else(PoisonError::into_inner);
        free.push(self.textures);
    }
}

impl TexturePool {
    pub fn new(device: DecodingDevice, kind: PictureTextures, size: Size) -> Self {
        Self {
            device,
            kind,
            size,
            textures: Vec::new(),
            free: Arc::default(),
            out: Arc::default(),
        }
    }

    /// A picture that is of `gray` all over. If all of them are of the same,
    /// each texture is written once.
    pub fn gray(&mut self, gray: u8) -> Result<DecodedPicture, CantDecode> {
        let samples = |y, uv| (vec![gray; y], vec![128; uv]);
        self.picture(Some(gray), self.all(), |coded_size| {
            let y = area(coded_size)?;
            Some(samples(y, y / 2))
        })
    }

    /// Where a picture is that is all to be seen.
    fn all(&self) -> Rect {
        Rect::new(0, 0, self.size.width, self.size.height)
    }

    /// The picture whose samples `samples` gives, unless it is of `gray` and
    /// they are there already: in rows of the texture's size, which it is given.
    /// What is `visible` of it is seen.
    fn picture(
        &mut self,
        gray: Option<u8>,
        visible: Rect,
        samples: impl FnOnce(Size) -> Option<(Vec<u8>, Vec<u8>)>,
    ) -> Result<DecodedPicture, CantDecode> {
        // A decoder's are of whole blocks, the picture at their top left.
        let coded_size = Size::new(
            self.size.width.next_multiple_of(16),
            self.size.height.next_multiple_of(16),
        );
        // The one that was read last: a reader that isn't done with it sees this
        // picture.
        let free = {
            let mut free = self.free.lock().unwrap_or_else(PoisonError::into_inner);
            free.pop()
        };
        let at = free.unwrap_or(self.textures.len());
        if at == self.textures.len() {
            let textures = match self.kind {
                PictureTextures::Apart => apart(&self.device, coded_size),
                #[cfg(windows)]
                PictureTextures::Together => together(&self.device, coded_size)?,
            };
            self.textures.push(textures);
        }
        let held = Held {
            textures: at,
            free: Arc::clone(&self.free),
            _out: Arc::downgrade(&self.out),
        };
        let textures = self.textures.get_mut(at).ok_or("no textures")?;
        if gray.is_none() || textures.gray != gray {
            let (y, uv) = samples(coded_size).ok_or("too large a picture")?;
            (textures.write)(&y, &uv)?;
            textures.gray = gray;
        }
        let planes = match &textures.planes[..] {
            [all] => DecodedPlanes::Together(all),
            [y, uv] => DecodedPlanes::Apart { y, uv },
            _ => return Err("no such planes".into()),
        };
        let picture = self.device.picture(planes, visible, held);
        picture.ok_or_else(|| "Viz draws no such picture".into())
    }
}

/// How many pixels are of `size`.
fn area(size: Size) -> Option<usize> {
    usize::try_from(size.width)
        .ok()?
        .checked_mul(usize::try_from(size.height).ok()?)
}

#[expect(
    clippy::disallowed_methods,
    reason = "a test's decoder's, which nothing counts"
)]
fn apart(device: &DecodingDevice, size: Size) -> Textures {
    let (device, queue) = (device.device().clone(), device.queue().clone());
    let texture = |size: Size, format| {
        device.create_texture(&wgpu::TextureDescriptor {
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
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        })
    };
    let planes = vec![
        texture(size, wgpu::TextureFormat::R8Unorm),
        texture(chroma_size(size), wgpu::TextureFormat::Rg8Unorm),
    ];
    let into = planes.clone();
    let write = move |y: &[u8], uv: &[u8]| {
        for (texture, samples) in into.iter().zip([y, uv]) {
            // A row of either is as many bytes, as the width is even.
            let layout = wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(size.width),
                rows_per_image: None,
            };
            queue.write_texture(texture.as_image_copy(), samples, layout, texture.size());
        }
        queue.submit([]);
        // They are there before anyone hears of the picture, as a decoder's are.
        device.poll(wgpu::PollType::wait_indefinitely())?;
        Ok(())
    };
    Textures {
        planes,
        write: Box::new(write),
        gray: None,
    }
}

#[cfg(windows)]
fn together(device: &DecodingDevice, size: Size) -> Result<Textures, CantDecode> {
    use viz_platform::windows::{nv12_texture, test_decoder::TestDecoder};
    let mut decoder = TestDecoder::new(device.device())?;
    let resource = decoder.texture(size)?;
    let texture = nv12_texture(device.device(), &resource)?;
    Ok(Textures {
        planes: vec![texture],
        write: Box::new(move |y, uv| Ok(decoder.write(&resource, y, uv)?)),
        gray: None,
    })
}

const LIMITS: VideoLimits = VideoLimits {
    max_side: MAX_TEXTURE_SIZE,
    max_pixels: MAX_VIDEO_PIXELS,
};

/// Makes decoders that work on the CPU: this program's own of VP9, and the system's of
/// H.264.
#[derive(Clone)]
pub struct SoftwareDecoders {
    textures: PictureTextures,
    out: Arc<()>,
}

impl SoftwareDecoders {
    /// Their pictures are left in `textures`.
    pub fn new(textures: PictureTextures) -> Self {
        Self {
            textures,
            out: Arc::default(),
        }
    }

    /// How many of their pictures something may read: the renderer has it, or
    /// Viz draws it. (On macOS those of H.264 aren't counted.)
    pub fn pictures_out(&self) -> usize {
        Arc::weak_count(&self.out)
    }

    fn pool(&self, device: DecodingDevice, size: Size) -> TexturePool {
        TexturePool {
            out: Arc::clone(&self.out),
            ..TexturePool::new(device, self.textures, size)
        }
    }

    #[cfg(any(windows, target_os = "linux"))]
    fn h264(
        &self,
        device: DecodingDevice,
        config: &VideoDecoderConfig,
    ) -> Result<Box<dyn PictureDecoder>, CantDecode> {
        let (made_by, of_pool) = (self.clone(), device.clone());
        let make = move |size| systems_h264::Decoder::new(made_by.pool(of_pool.clone(), size));
        crate::h264_pictures::decoder(&config.extra_data, device, make)
    }

    /// It has them in memory that it shares with the GPU.
    #[cfg(target_os = "macos")]
    fn h264(
        &self,
        device: DecodingDevice,
        config: &VideoDecoderConfig,
    ) -> Result<Box<dyn PictureDecoder>, CantDecode> {
        let config = VideoDecoderConfig {
            by: DecodedBy::Software,
            ..config.clone()
        };
        crate::VideoToolboxDecoders.create(device, &config)
    }
}

impl PictureDecoderFactory for SoftwareDecoders {
    fn create(
        &self,
        device: DecodingDevice,
        config: &VideoDecoderConfig,
    ) -> Result<Box<dyn PictureDecoder>, CantDecode> {
        #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
        if config.codec == VideoCodec::H264 {
            return self.h264(device, config);
        }
        let decoder = VideoDecoder::new(LIMITS, 1)?;
        Ok(Box::new(SoftwareDecoder {
            decoder,
            device,
            made_by: self.clone(),
            pool: None,
        }))
    }
}

/// A driver that decodes nothing, and does this as it is opened.
#[derive(Debug, Clone, Copy)]
pub struct Opens(pub fn());

impl PictureDecoderFactory for Opens {
    fn has_driver_to_open(&self) -> bool {
        true
    }

    fn open(&self, _: &DecodingDevice) {
        (self.0)();
    }

    fn create(
        &self,
        _: DecodingDevice,
        _: &VideoDecoderConfig,
    ) -> Result<Box<dyn PictureDecoder>, CantDecode> {
        Err("it decodes nothing".into())
    }
}

struct SoftwareDecoder {
    decoder: VideoDecoder,
    device: DecodingDevice,
    made_by: SoftwareDecoders,
    /// For pictures as large as the last. None before the first.
    pool: Option<TexturePool>,
}

impl PictureDecoder for SoftwareDecoder {
    fn send(&mut self, packet: &[u8], time: Option<Duration>) -> Result<(), CantDecode> {
        Ok(self.decoder.send(packet, timestamp_of(time))?)
    }

    fn finish(&mut self) -> Result<(), CantDecode> {
        self.decoder.finish();
        Ok(())
    }

    fn receive(&mut self) -> Result<Option<Box<dyn UnfinishedPicture>>, CantDecode> {
        let Some(frame) = self.decoder.receive()? else {
            return Ok(None);
        };
        let size = Size::new(frame.width(), frame.height());
        let pool = match &mut self.pool {
            Some(pool) if pool.size == size => pool,
            pool => pool.insert(self.made_by.pool(self.device.clone(), size)),
        };
        let planes = [frame.y(), frame.u(), frame.v()].map(|plane| plane.rows());
        let picture = pool.picture(None, pool.all(), |coded| samples_of(planes, coded))?;
        let colors = frame.color_space();
        Ok(Some(Box::new(Decoded {
            picture,
            time: time_of(frame.timestamp()),
            info: DecodedPictureInfo {
                size,
                // VP9 says nothing of that.
                pixel_aspect: None,
                matrix: colors.matrix,
                is_full_range: colors.full_range,
            },
        })))
    }
}

/// The samples of Y of a picture whose planes have these rows, and those of U and V in
/// turn, at the top left of `coded_size`.
fn samples_of<'a>(
    [its_y, its_u, its_v]: [impl Iterator<Item = &'a [u8]>; 3],
    coded_size: Size,
) -> Option<(Vec<u8>, Vec<u8>)> {
    let row = usize::try_from(coded_size.width).ok()?;
    let mut y = vec![0; area(coded_size)?];
    for (to, from) in y.chunks_exact_mut(row).zip(its_y) {
        to.get_mut(..from.len())?.copy_from_slice(from);
    }
    let mut uv = vec![0; y.len() / 2];
    let colors = its_u.zip(its_v);
    for (to, (u, v)) in uv.chunks_exact_mut(row).zip(colors) {
        let (pairs, _) = to.as_chunks_mut();
        for (to, (u, v)) in pairs.iter_mut().zip(u.iter().zip(v)) {
            *to = [*u, *v];
        }
    }
    Some((y, uv))
}

/// The system's decoder of H.264 on the CPU, with its pictures copied to the GPU, in the
/// place of those that decode there.
#[cfg(any(windows, target_os = "linux"))]
mod systems_h264 {
    use std::cell::RefCell;
    use std::rc::Rc;

    #[cfg(target_os = "linux")]
    use media_ffmpeg::{SystemH264Decoder, SystemVideoFrame};
    #[cfg(windows)]
    use media_platform::{H264Decoder as SystemH264Decoder, VideoFrame as SystemVideoFrame};

    use super::*;
    use crate::h264_pictures::{Numbered, NumbersPictures};

    /// Not each system's error is one that is told.
    fn of_system(error: impl std::fmt::Debug) -> CantDecode {
        format!("{error:?}").into()
    }

    pub struct Decoder {
        decoder: SystemH264Decoder,
        pool: Rc<RefCell<TexturePool>>,
    }

    pub struct Picture {
        frame: SystemVideoFrame,
        pool: Rc<RefCell<TexturePool>>,
    }

    impl Decoder {
        /// One of pictures of which so much is coded as `pool`'s are large.
        pub fn new(pool: TexturePool) -> Result<Self, CantDecode> {
            #[cfg(target_os = "linux")]
            let decoder = SystemH264Decoder::new(LIMITS, 1);
            #[cfg(windows)]
            let decoder = {
                let Size { width, height } = pool.size;
                SystemH264Decoder::new((width, height), MAX_VIDEO_PIXELS, 1)
            };
            Ok(Self {
                decoder: decoder.map_err(of_system)?,
                pool: Rc::new(RefCell::new(pool)),
            })
        }
    }

    impl NumbersPictures for Decoder {
        type Picture = Picture;

        fn send(&mut self, packet: &[u8], number: i64) -> Result<(), CantDecode> {
            self.decoder.send(packet, number).map_err(of_system)
        }

        fn receive(&mut self) -> Result<Option<Picture>, CantDecode> {
            let frame = self.decoder.receive().map_err(of_system)?;
            Ok(frame.map(|frame| Picture {
                frame,
                pool: Rc::clone(&self.pool),
            }))
        }

        fn finish(&mut self) -> Result<(), CantDecode> {
            #[cfg(target_os = "linux")]
            self.decoder.finish();
            #[cfg(windows)]
            self.decoder.finish().map_err(of_system)?;
            Ok(())
        }
    }

    impl Numbered for Picture {
        fn number(&self) -> i64 {
            #[cfg(target_os = "linux")]
            let number = self.frame.number();
            #[cfg(windows)]
            let number = self.frame.time();
            number
        }

        fn size(&self) -> Size {
            Size::new(self.frame.width(), self.frame.height())
        }

        fn wait(self, _: &DecodingDevice, visible: Rect) -> Result<DecodedPicture, CantDecode> {
            // All that is coded is there, and its sides are even.
            #[cfg(target_os = "linux")]
            let planes = self.frame.planes().map(|plane| plane.rows());
            #[cfg(windows)]
            let planes = {
                let width = usize::try_from(self.frame.width())?;
                let [y, u, v] = self.frame.planes();
                [(y, width), (u, width / 2), (v, width / 2)]
                    .map(|(plane, row)| plane.chunks_exact(row.max(1)))
            };
            let mut pool = self.pool.try_borrow_mut()?;
            pool.picture(None, visible, |coded| samples_of(planes, coded))
        }
    }
}

/// A track, out of its file.
pub struct Track {
    pub codec: VideoCodec,
    pub size: Size,
    /// What the file has for the decoder.
    pub extra_data: &'static [u8],
    pub packets: Vec<&'static [u8]>,
    /// Of H.264, what its packets decode to, as VP9 that loses nothing of it. The extra data
    /// of that is the place of each packet's picture there.
    #[cfg(test)]
    pub(crate) decoded: Option<Box<Track>>,
}

/// One whose pictures are each of one gray, as [`nth_gray`] says, and are shown
/// in the order that they come in. The first is a key, the only one: after the
/// last, it may come again.
pub fn grays() -> Track {
    let file = include_bytes!("../../media_ffmpeg/tests/samples/h264_grays.pictures");
    #[expect(
        clippy::expect_used,
        reason = "no other file is ever read, only by tests"
    )]
    let track = Track::read(Size::new(640, 360), file).expect("a whole file");
    Track {
        // What is there isn't for a decoder.
        extra_data: &[],
        ..track
    }
}

/// The clip `$name` of H.264, whose pictures are of `$width` by `$height` pixels.
#[cfg(test)]
macro_rules! h264 {
    ($name:literal, $width:literal, $height:literal) => {
        Track::known(
            Size::new($width, $height),
            include_bytes!(concat!(
                "../../media_ffmpeg/tests/samples/",
                $name,
                ".packets"
            )),
            include_bytes!(concat!(
                "../../media_ffmpeg/tests/samples/",
                $name,
                ".pictures"
            )),
        )
    };
}

/// The same as [`grays`], of H.264.
#[cfg(test)]
pub(crate) fn h264_grays() -> Track {
    h264!("h264_grays", 640, 360)
}

/// One whose pictures are made from others, of before and after them, in four
/// slices each: 636 by 362 of the 640 by 368 that are decoded, from two pixels
/// in and four down.
#[cfg(test)]
pub(crate) fn moving() -> Track {
    h264!("h264_large", 636, 362)
}

/// One whose black is 0 and white 255, each pixel of which is wider than it is high,
/// and whose pictures are made from others of before and after them: 502 by 374 of
/// the 512 by 384 that are decoded, from four pixels in and two down.
#[cfg(test)]
pub(crate) fn full_range() -> Track {
    h264!("h264_full_range", 502, 374)
}

/// One of VP9, most of whose packets have pictures that aren't shown, or show one that
/// an earlier one had. The packet in the middle has a key, too.
#[cfg(test)]
pub(crate) fn hidden() -> Track {
    let file = include_bytes!("../../media_ffmpeg/tests/samples/vp9_hidden.packets");
    Track::read(Size::new(640, 360), file).expect("a whole file")
}

/// The third packet of [`hidden`], as if its picture were 8 lower than those that it
/// is made from, which are reduced for it.
#[cfg(all(test, any(windows, target_os = "linux", target_os = "macos")))]
pub(crate) fn lower(packet: &mut Vec<u8>) {
    // How long its header is, which ends in 7 bits that say nothing; and where it says
    // that it is as large as the first that it is made from (`found_ref`).
    const HEADER: usize = 11;
    const IS_AS_LARGE: usize = 30;
    let bits: Vec<_> = packet[..HEADER]
        .iter()
        .flat_map(|byte| (0..8).rev().map(move |at| byte >> at & 1))
        .collect();
    assert_eq!(bits[IS_AS_LARGE], 1);
    // Not as any of the three, but so.
    let is_as_none = [0; 3];
    let number = |number: u32| (0..16).rev().map(move |at| (number >> at & 1) as u8);
    let mut lower = bits[..IS_AS_LARGE].to_vec();
    lower.extend(is_as_none);
    lower.extend(number(640 - 1).chain(number(352 - 1)));
    lower.extend(&bits[IS_AS_LARGE + 1..]);
    let (bytes, _) = lower.as_chunks::<8>();
    let bytes = bytes
        .iter()
        .map(|bits| bits.iter().fold(0, |byte, bit| byte << 1 | bit));
    packet.splice(..HEADER, bytes);
}

/// One of VP9 whose sides are odd, and whose black is 0 and white 255.
#[cfg(test)]
pub(crate) fn odd() -> Track {
    let file = include_bytes!("../../media_ffmpeg/tests/samples/vp9_full_range.packets");
    Track::read(Size::new(501, 363), file).expect("a whole file")
}

/// What Y is all over the `n`th picture of [`grays`], if the first comes again
/// after the last: from 16, which is black, to 235, white.
pub fn nth_gray(n: usize) -> u8 {
    #[expect(
        clippy::cast_possible_truncation,
        clippy::arithmetic_side_effects,
        reason = "30 + 8 * 23 is 214"
    )]
    {
        30 + 8 * (n % 24) as u8
    }
}

impl Track {
    /// As `media_ffmpeg`'s samples are laid out: numbers of 4 bytes for the
    /// codec, two that are a sound's, the length of the extra data and how many
    /// packets there are; the extra data; and each packet after its length.
    pub(crate) fn read(size: Size, mut file: &'static [u8]) -> Option<Self> {
        let mut take = |len: usize| file.split_off(..len);
        let mut number = || {
            let bytes = take(4)?.first_chunk()?;
            usize::try_from(u32::from_le_bytes(*bytes)).ok()
        };
        let codec = match number()? {
            0 => VideoCodec::H264,
            1 => VideoCodec::Vp9,
            _ => return None,
        };
        let [_rate, _channels] = [number()?, number()?];
        let [extra_data, packets] = [number()?, number()?];
        let extra_data = take(extra_data)?;
        let packet = |_| {
            let len = take(4)?.first_chunk()?;
            take(usize::try_from(u32::from_le_bytes(*len)).ok()?)
        };
        let packets = (0..packets).map(packet).collect::<Option<_>>()?;
        Some(Self {
            codec,
            size,
            extra_data,
            packets,
            #[cfg(test)]
            decoded: None,
        })
    }
}

#[cfg(test)]
impl Track {
    /// One of H.264, and what is known to be made of it.
    pub(crate) fn known(size: Size, file: &'static [u8], decoded: &'static [u8]) -> Self {
        let [track, decoded] = [file, decoded].map(|file| Self::read(size, file).unwrap());
        assert_eq!(
            [track.codec, decoded.codec],
            [VideoCodec::H264, VideoCodec::Vp9]
        );
        assert_eq!(track.packets.len(), decoded.extra_data.len());
        Self {
            decoded: Some(Box::new(decoded)),
            ..track
        }
    }

    /// All of `tracks`, which are of one codec, as one, as large as the largest: it
    /// starts as the first of them and goes on as the others, as the first packet of each
    /// says.
    pub(crate) fn joined(tracks: &[Self]) -> Self {
        use media_base::h264::ParameterSets;
        let mut size = Size::default();
        let mut packets = Vec::new();
        for track in tracks {
            size.width = size.width.max(track.size.width);
            size.height = size.height.max(track.size.height);
            // A key of VP9 says all by itself.
            if track.codec == VideoCodec::Vp9 {
                packets.extend(&track.packets);
                continue;
            }
            let sets = ParameterSets::of_record(track.extra_data).unwrap();
            let mut first = Vec::new();
            for unit in sets.sps.iter().chain(&sets.pps) {
                first.extend((unit.len() as u32).to_be_bytes());
                first.extend(*unit);
            }
            first.extend(track.packets[0]);
            // There as long as the files that the others are in.
            packets.push(&*first.leak());
            packets.extend(&track.packets[1..]);
        }
        Self {
            codec: tracks[0].codec,
            size,
            extra_data: tracks[0].extra_data,
            packets,
            decoded: None,
        }
    }

    /// When the picture of each packet is shown, as a file says: a millisecond after
    /// the one before.
    #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
    pub(crate) fn times(&self) -> Vec<Option<Duration>> {
        let at = |place: usize| Some(Duration::from_millis(place as u64));
        if let Some(decoded) = &self.decoded {
            let places = decoded.extra_data.iter();
            return places.map(|place| at(usize::from(*place))).collect();
        }
        // Each packet of VP9 has one picture that is shown, as it comes.
        assert_eq!(self.codec, VideoCodec::Vp9);
        (0..self.packets.len()).map(at).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wgpu_renderer::drawing_tests::gpu;
    use crate::{GpuSharedImages, WgpuRenderer};

    /// Each track is decoded as what its file says that it is, and nothing is left of it but
    /// what is kept.
    #[test]
    fn tracks_of_either_codec_are_decoded() {
        let _gpu = gpu();
        let images = GpuSharedImages::new();
        let _renderer = WgpuRenderer::offscreen(Size::new(4, 4), Arc::clone(&images)).unwrap();
        for track in [odd(), grays(), h264_grays(), moving()] {
            let config = VideoDecoderConfig {
                by: protocol::video_decoder::DecodedBy::Hardware,
                codec: track.codec,
                extra_data: protocol::BoundedBigBuffer::try_copy_from_slice(track.extra_data)
                    .unwrap(),
                size: track.size,
            };
            let decoders = SoftwareDecoders::new(PictureTextures::Apart);
            let device = images.decoding_device().unwrap();
            let mut decoder = decoders.create(device, &config).unwrap();
            let mut times = Vec::new();
            let mut take = |decoder: &mut Box<dyn PictureDecoder>| {
                while let Some(picture) = decoder.receive().unwrap() {
                    let decoded = picture.wait().unwrap();
                    assert_eq!(decoded.info.size, track.size);
                    if !(cfg!(target_os = "macos") && track.codec == VideoCodec::H264) {
                        assert_eq!(decoders.pictures_out(), 1);
                    }
                    times.push(decoded.time);
                }
            };
            for (packet, time) in track.packets.iter().zip(track.times()) {
                decoder.send(packet, time).unwrap();
                take(&mut decoder);
            }
            decoder.finish().unwrap();
            take(&mut decoder);
            let mut expected = track.times();
            expected.sort_unstable();
            assert_eq!(times, expected);
            assert_eq!(decoders.pictures_out(), 0);
        }
    }
}
