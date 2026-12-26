//! What stands in for a decoder on the GPU in tests, those of the crates above
//! too: a machine may have none, or one that gives other pictures than the next
//! one's. It decodes by the CPU, and leaves the pictures on the GPU as one there
//! does.

use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::Duration;

use gfx::{Rect, Size};
use media_ffmpeg::{VideoDecoder, VideoFrame, VideoLimits};
use protocol::video_decoder::{DecodedPictureInfo, VideoCodec, VideoDecoderConfig};
use protocol::viz::{MAX_TEXTURE_SIZE, MAX_VIDEO_PIXELS, chroma_size};

use crate::decoded_pictures::{DecodedPicture, DecodedPlanes, DecodingDevice};
use crate::video_decoders::{
    CantDecode, Decoded, PictureDecoder, PictureDecoderFactory, UnfinishedPicture, ffmpeg_codec,
    time_of, timestamp_of,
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
        self.picture(Some(gray), |coded_size| {
            let y = area(coded_size)?;
            Some(samples(y, y / 2))
        })
    }

    /// The picture whose samples `samples` gives, unless it is of `gray` and
    /// they are there already: in rows of the texture's size, which it is given.
    fn picture(
        &mut self,
        gray: Option<u8>,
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
        let visible_rect = Rect::new(0, 0, self.size.width, self.size.height);
        let picture = self.device.picture(planes, visible_rect, held);
        picture.ok_or_else(|| "Viz draws no such picture".into())
    }
}

/// How many pixels are of `size`.
fn area(size: Size) -> Option<usize> {
    usize::try_from(size.width)
        .ok()?
        .checked_mul(usize::try_from(size.height).ok()?)
}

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

/// Makes decoders that work on the CPU.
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
    /// Viz draws it.
    pub fn pictures_out(&self) -> usize {
        Arc::weak_count(&self.out)
    }
}

impl PictureDecoderFactory for SoftwareDecoders {
    fn create(
        &self,
        device: DecodingDevice,
        config: &VideoDecoderConfig,
    ) -> Result<Box<dyn PictureDecoder>, CantDecode> {
        let limits = VideoLimits {
            max_side: MAX_TEXTURE_SIZE,
            max_pixels: MAX_VIDEO_PIXELS,
        };
        let codec = ffmpeg_codec(config.codec);
        let decoder = VideoDecoder::new(codec, &config.extra_data, limits, 1)?;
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

    fn open(&self, _: &wgpu::AdapterInfo) {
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
            pool => {
                let kind = self.made_by.textures;
                pool.insert(TexturePool {
                    out: Arc::clone(&self.made_by.out),
                    ..TexturePool::new(self.device.clone(), kind, size)
                })
            }
        };
        let picture = pool.picture(None, |coded_size| samples_of(&frame, coded_size))?;
        let colors = frame.color_space();
        Ok(Some(Box::new(Decoded {
            picture,
            time: time_of(frame.timestamp()),
            info: DecodedPictureInfo {
                size,
                pixel_aspect: frame.pixel_aspect(),
                matrix: colors.matrix,
                is_full_range: colors.full_range,
            },
        })))
    }
}

/// `frame`'s samples of Y, and those of U and V in turn, at the top left of
/// `coded_size`.
fn samples_of(frame: &VideoFrame, coded_size: Size) -> Option<(Vec<u8>, Vec<u8>)> {
    let row = usize::try_from(coded_size.width).ok()?;
    let mut y = vec![0; area(coded_size)?];
    for (to, from) in y.chunks_exact_mut(row).zip(frame.y().rows()) {
        to.get_mut(..from.len())?.copy_from_slice(from);
    }
    let mut uv = vec![0; y.len() / 2];
    let colors = frame.u().rows().zip(frame.v().rows());
    for (to, (u, v)) in uv.chunks_exact_mut(row).zip(colors) {
        let (pairs, _) = to.as_chunks_mut();
        for (to, (u, v)) in pairs.iter_mut().zip(u.iter().zip(v)) {
            *to = [*u, *v];
        }
    }
    Some((y, uv))
}

/// A track, out of its file.
pub struct Track {
    pub codec: VideoCodec,
    pub size: Size,
    /// What the file has for the decoder.
    pub extra_data: &'static [u8],
    pub packets: Vec<&'static [u8]>,
}

/// One whose pictures are each of one gray, as [`nth_gray`] says, and are shown
/// in the order that they come in. The first is a key, the only one: after the
/// last, it may come again.
pub fn grays() -> Track {
    let file = include_bytes!("../../media_ffmpeg/tests/samples/h264_grays.packets");
    #[expect(
        clippy::expect_used,
        reason = "no other file is ever read, only by tests"
    )]
    Track::read(Size::new(640, 360), file).expect("a whole file")
}

/// One whose pictures are made from others, of before and after them, in four
/// slices each: 636 by 362 of the 640 by 368 that are decoded, from two pixels
/// in and four down.
pub fn moving() -> Track {
    let file = include_bytes!("../../media_ffmpeg/tests/samples/h264_large.packets");
    #[expect(
        clippy::expect_used,
        reason = "no other file is ever read, only by tests"
    )]
    Track::read(Size::new(636, 362), file).expect("a whole file")
}

/// One whose black is 0 and white 255, each pixel of which is wider than it is high,
/// and whose pictures are made from others of before and after them: 502 by 374 of
/// the 512 by 384 that are decoded, from four pixels in and two down.
#[cfg(test)]
pub(crate) fn full_range() -> Track {
    let file = include_bytes!("../../media_ffmpeg/tests/samples/h264_full_range.packets");
    Track::read(Size::new(502, 374), file).expect("a whole file")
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
        })
    }
}

#[cfg(test)]
impl Track {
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
        }
    }

    /// When the picture of each packet is shown, as a file says: a millisecond after
    /// the one before. The CPU's decoder finds the order in the packets.
    #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
    pub(crate) fn times(&self) -> Vec<Option<Duration>> {
        let limits = VideoLimits {
            max_side: MAX_TEXTURE_SIZE,
            max_pixels: MAX_VIDEO_PIXELS,
        };
        let codec = ffmpeg_codec(self.codec);
        let mut decoder = VideoDecoder::new(codec, self.extra_data, limits, 1).unwrap();
        let mut times = vec![None; self.packets.len()];
        let mut shown = (0..).map(Duration::from_millis);
        let mut take = |decoder: &mut VideoDecoder| {
            while let Some(frame) = decoder.receive().unwrap() {
                times[frame.timestamp() as usize] = shown.next();
            }
        };
        for (at, packet) in self.packets.iter().enumerate() {
            decoder.send(packet, at as i64).unwrap();
            take(&mut decoder);
        }
        decoder.finish();
        take(&mut decoder);
        times
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wgpu_renderer::drawing_tests::gpu;
    use crate::{GpuSharedImages, WgpuRenderer};

    /// Each track is decoded as what its file says that it is.
    #[test]
    fn tracks_of_either_codec_are_decoded() {
        let _gpu = gpu();
        let images = GpuSharedImages::new();
        let _renderer = WgpuRenderer::offscreen(Size::new(4, 4), Arc::clone(&images)).unwrap();
        let vp9 = include_bytes!("../../media_ffmpeg/tests/samples/vp9.packets");
        let vp9 = Track::read(Size::new(177, 145), vp9).unwrap();
        assert_eq!(
            [vp9.codec, grays().codec],
            [VideoCodec::Vp9, VideoCodec::H264]
        );
        for track in [vp9, grays()] {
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
            let mut pictures = 0;
            for packet in &track.packets {
                decoder.send(packet, Some(Duration::ZERO)).unwrap();
                while let Some(picture) = decoder.receive().unwrap() {
                    assert_eq!(picture.wait().unwrap().info.size, track.size);
                    pictures += 1;
                }
            }
            assert_eq!(pictures, 24);
        }
    }
}
