//! Animated image metadata scanning and stateful sequential frame decoding
//! (Blink's `GIFImageDecoder`, `WEBPImageDecoder`, `PNGImageDecoder` APNG path,
//! and `AVIFImageDecoder` sequence path).
//!
//! Header metadata scanning (`image_animation_info`) walks only container and
//! frame-header bytes so the renderer main thread never decodes pixels. Actual
//! frame compositing runs on raster worker threads through [`AnimState`], whose
//! concrete `Send` decoders advance one frame at a time in O(1) during normal
//! forward playback.

use std::io::{BufReader, Read, Seek, SeekFrom};
use std::sync::{Arc, Weak};

use base::numerics::clamp_round;
use gfx::Size;
use image::DynamicImage;
use image::metadata::Orientation;

use crate::image_decode::{
    Decoded, MAX_ALLOC, MAX_PIXELS, avif_options, checked_avif_size, is_av1_backed, is_avif_ftyp,
    premultiply,
};

/// Upper bound on animation frames scanned from untrusted container headers so
/// a crafted file cannot force unbounded metadata vectors.
const MAX_ANIMATION_FRAMES: usize = 65_536;

/// Total number of times an animated image plays through its frames before
/// stopping on the last frame (Blink's `ImageDecoder::RepetitionCount`,
/// normalized to total play count across GIF, WebP, APNG, and AVIF).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepetitionCount {
    /// Loops indefinitely.
    Infinite,
    /// Plays through the frame sequence this many total times (always >= 1).
    Finite(u32),
}

/// Header-only animation metadata for a multi-frame image (Blink's
/// `BitmapImage` frame table).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnimationInfo {
    /// Display duration of each frame in milliseconds, clamped per Blink's
    /// minimum frame duration rules. Always contains at least 2 frames.
    pub frame_durations_ms: Vec<u32>,
    /// Total play count before stopping on the last frame.
    pub repetition_count: RepetitionCount,
}

impl AnimationInfo {
    /// Number of animation frames (always >= 2).
    #[expect(
        clippy::cast_possible_truncation,
        reason = "frame_durations_ms is capped at MAX_ANIMATION_FRAMES (65_536), which fits u32"
    )]
    pub fn frame_count(&self) -> u32 {
        self.frame_durations_ms.len() as u32
    }
}

/// Blink's `ImageFrame::kMinimumFrameDuration` rule for GIF, WebP, and APNG:
/// delays strictly below 11 ms (0..=10 ms) are normalized to 100 ms so legacy
/// 0 ms animations match Chromium/Firefox/Safari instead of spinning the CPU.
fn clamp_legacy_delay_ms(ms: u32) -> u32 {
    if ms < 11 { 100 } else { ms }
}

/// Animated AVIF (`.avis`) frame delay normalization: preserves exact track
/// timescale durations in milliseconds and only floors 0 ms / invalid values
/// to 16 ms (Blink's `AVIFImageDecoder` does not apply GIF's 100 ms quirk).
fn clamp_avif_delay_ms(duration_secs: f64) -> u32 {
    if !duration_secs.is_finite() || duration_secs <= 0.0 {
        return 16;
    }
    let ms = clamp_round::<u32>(duration_secs * 1000.0);
    if ms == 0 { 16 } else { ms }
}

/// Reads animation metadata (frame durations and loop count) from `bytes`
/// without decoding pixel data. Returns `None` for still images (< 2 frames),
/// unsupported or corrupt files, or headers exceeding `MAX_PIXELS`.
pub fn image_animation_info(bytes: &[u8]) -> Option<AnimationInfo> {
    std::panic::catch_unwind(|| {
        if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
            gif_animation_info(bytes)
        } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
            webp_animation_info(bytes)
        } else if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            apng_animation_info(bytes)
        } else if is_avif_ftyp(bytes) {
            avif_animation_info(bytes)
        } else {
            None
        }
    })
    .ok()
    .flatten()
}

/// Decodes frame `frame_index` of `bytes` to tightly packed **unpremultiplied**
/// RGBA8 pixels. For still images, frame `0` delegates to
/// [`crate::decode_rgba8`] and any `frame_index > 0` returns `None`.
pub fn decode_frame_rgba8(
    bytes: &[u8],
    frame_index: u32,
    apply_exif: bool,
) -> Option<(Size, Vec<u8>)> {
    std::panic::catch_unwind(|| {
        if image_animation_info(bytes).is_none() {
            if frame_index == 0 {
                return crate::image_decode::decode_rgba8(bytes, apply_exif);
            }
            return None;
        }
        let shared: Arc<dyn AsRef<[u8]> + Send + Sync> = Arc::new(bytes.to_vec());
        let mut decoder = AnimatedDecoder::open(&shared, apply_exif)?;
        for _ in 0..frame_index {
            if !decoder.skip_frame() {
                return None;
            }
        }
        decoder.next_frame_rgba8()
    })
    .ok()
    .flatten()
}

/// Zero-copy `Read + Seek` view holding only a `Weak` reference to shared
/// encoded bytes so parked animation decoders inside `VelloCache` can never
/// keep `ImageData` alive after the DOM drops it.
struct WeakCursor {
    bytes: Weak<dyn AsRef<[u8]> + Send + Sync>,
    pos: usize,
}

impl WeakCursor {
    fn new(bytes: &Arc<dyn AsRef<[u8]> + Send + Sync>) -> Self {
        Self {
            bytes: Arc::downgrade(bytes),
            pos: 0,
        }
    }
}

impl Read for WeakCursor {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let Some(arc) = self.bytes.upgrade() else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "image bytes dropped",
            ));
        };
        let remaining = (*arc).as_ref().get(self.pos..).unwrap_or(&[]);
        let n = remaining.len().min(buf.len());
        if let (Some(dst), Some(src)) = (buf.get_mut(..n), remaining.get(..n)) {
            dst.copy_from_slice(src);
        }
        self.pos = self.pos.saturating_add(n);
        Ok(n)
    }
}

impl Seek for WeakCursor {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        let Some(arc) = self.bytes.upgrade() else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "image bytes dropped",
            ));
        };
        let len = (*arc).as_ref().len();
        let next: i128 = match pos {
            SeekFrom::Start(offset) => i128::from(offset),
            SeekFrom::End(offset) => (len as i128).saturating_add(i128::from(offset)),
            SeekFrom::Current(offset) => (self.pos as i128).saturating_add(i128::from(offset)),
        };
        if next < 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "seek before start",
            ));
        }
        self.pos = usize::try_from(next).unwrap_or(usize::MAX);
        Ok(self.pos as u64)
    }
}

/// Checks non-zero dimensions against `MAX_PIXELS`.
fn checked_dims(width: u32, height: u32) -> Option<Size> {
    if width == 0 || height == 0 {
        return None;
    }
    let pixels = u64::from(width).checked_mul(u64::from(height))?;
    (pixels <= MAX_PIXELS).then_some(Size::new(width, height))
}

// ---------------------------------------------------------------------------
// Header-only animation metadata scanners (zero pixel decoding)
// ---------------------------------------------------------------------------

fn skip_gif_sub_blocks(bytes: &[u8], pos: &mut usize) -> Option<()> {
    loop {
        let len = usize::from(*bytes.get(*pos)?);
        *pos = pos.checked_add(1)?;
        if len == 0 {
            return Some(());
        }
        if bytes.len().checked_sub(*pos)? < len {
            return None;
        }
        *pos = pos.checked_add(len)?;
    }
}

fn gif_color_table_bytes(packed: u8) -> usize {
    if packed & 0x80 == 0 {
        return 0;
    }
    let exp = u32::from(packed & 0x07).saturating_add(1);
    // exp is in 1..=8, so (1 << exp) * 3 <= 768.
    (1usize << exp).saturating_mul(3)
}

fn gif_animation_info(bytes: &[u8]) -> Option<AnimationInfo> {
    if bytes.len() < 13 {
        return None;
    }
    let width = u32::from(u16::from_le_bytes([bytes[6], bytes[7]]));
    let height = u32::from(u16::from_le_bytes([bytes[8], bytes[9]]));
    checked_dims(width, height)?;

    let mut pos = 13usize.checked_add(gif_color_table_bytes(bytes[10]))?;
    if pos > bytes.len() {
        return None;
    }

    let mut frames = Vec::new();
    let mut pending_delay_ms: Option<u32> = None;
    // GIF89a without NETSCAPE2.0 / ANIMEXTS1.0 plays once (Blink `cAnimationLoopOnce`).
    let mut repetition = RepetitionCount::Finite(1);

    while let Some(&tag) = bytes.get(pos) {
        pos = pos.checked_add(1)?;
        match tag {
            // Trailer.
            0x3B => break,
            // Extension block.
            0x21 => {
                let Some(&label) = bytes.get(pos) else {
                    break;
                };
                pos = pos.checked_add(1)?;
                match label {
                    // Graphic Control Extension.
                    0xF9 => {
                        let Some(&block_size) = bytes.get(pos) else {
                            break;
                        };
                        if block_size == 4 {
                            let data_start = pos.checked_add(1)?;
                            let data_end = data_start.checked_add(4)?;
                            if let Some(gce) = bytes.get(data_start..data_end) {
                                let delay_cs = u16::from_le_bytes([gce[1], gce[2]]);
                                pending_delay_ms = Some(u32::from(delay_cs).saturating_mul(10));
                            }
                        }
                        if skip_gif_sub_blocks(bytes, &mut pos).is_none() {
                            break;
                        }
                    }
                    // Application Extension (NETSCAPE2.0 / ANIMEXTS1.0 loop count).
                    0xFF => {
                        let Some(&app_len) = bytes.get(pos) else {
                            break;
                        };
                        let app_start = pos.checked_add(1)?;
                        let app_end = app_start.checked_add(usize::from(app_len))?;
                        let is_loop_ext = app_len == 11
                            && matches!(
                                bytes.get(app_start..app_end),
                                Some(b"NETSCAPE2.0" | b"ANIMEXTS1.0")
                            );
                        if is_loop_ext {
                            pos = app_end;
                            if let Some(&sub_len) = bytes.get(pos) {
                                let sub_start = pos.checked_add(1)?;
                                let sub_end = sub_start.checked_add(usize::from(sub_len))?;
                                if sub_len >= 3
                                    && let Some(sub) = bytes.get(sub_start..sub_end)
                                    && sub[0] == 1
                                {
                                    let loops = u16::from_le_bytes([sub[1], sub[2]]);
                                    repetition = if loops == 0 {
                                        RepetitionCount::Infinite
                                    } else {
                                        // NETSCAPE loop_count = repeats *after* first play.
                                        RepetitionCount::Finite(u32::from(loops).saturating_add(1))
                                    };
                                }
                            }
                        }
                        if skip_gif_sub_blocks(bytes, &mut pos).is_none() {
                            break;
                        }
                    }
                    _ => {
                        if skip_gif_sub_blocks(bytes, &mut pos).is_none() {
                            break;
                        }
                    }
                }
            }
            // Image Descriptor (9 bytes + optional LCT + LZW min code size + sub-blocks).
            0x2C => {
                let desc_end = pos.checked_add(9)?;
                let desc = bytes.get(pos..desc_end)?;
                let lct = gif_color_table_bytes(desc[8]);
                pos = desc_end.checked_add(lct)?;
                // Skip LZW minimum code size byte, then sub-blocks without LZW decode.
                pos = pos.checked_add(1)?;
                if pos > bytes.len() {
                    break;
                }
                if skip_gif_sub_blocks(bytes, &mut pos).is_none() {
                    break;
                }
                frames.push(clamp_legacy_delay_ms(pending_delay_ms.take().unwrap_or(0)));
                if frames.len() >= MAX_ANIMATION_FRAMES {
                    break;
                }
            }
            _ => break,
        }
    }

    if frames.len() < 2 {
        return None;
    }
    Some(AnimationInfo {
        frame_durations_ms: frames,
        repetition_count: repetition,
    })
}

fn read_u24_le(bytes: &[u8]) -> u32 {
    u32::from_le_bytes([bytes[0], bytes[1], bytes[2], 0])
}

fn webp_animation_info(bytes: &[u8]) -> Option<AnimationInfo> {
    if bytes.len() < 12 {
        return None;
    }
    let riff_size =
        usize::try_from(u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]])).ok()?;
    let riff_end = 8usize.saturating_add(riff_size).min(bytes.len());

    let mut pos = 12usize;
    let mut has_vp8x_anim = false;
    let mut has_anim = false;
    let mut repetition = RepetitionCount::Infinite;
    let mut frames = Vec::new();

    while let Some(header_end) = pos.checked_add(8) {
        if header_end > riff_end {
            break;
        }
        let fourcc = &bytes[pos..pos.checked_add(4)?];
        let chunk_size = usize::try_from(u32::from_le_bytes([
            bytes[pos.checked_add(4)?],
            bytes[pos.checked_add(5)?],
            bytes[pos.checked_add(6)?],
            bytes[pos.checked_add(7)?],
        ]))
        .ok()?;
        let data_end = header_end.checked_add(chunk_size)?;
        if data_end > riff_end {
            break;
        }
        let payload = &bytes[header_end..data_end];
        match fourcc {
            b"VP8X" => {
                if payload.len() < 10 {
                    return None;
                }
                // Bit 1 (0x02) of VP8X flags indicates animation.
                if payload[0] & 0x02 == 0 {
                    return None;
                }
                let width = read_u24_le(&payload[4..7]).checked_add(1)?;
                let height = read_u24_le(&payload[7..10]).checked_add(1)?;
                checked_dims(width, height)?;
                has_vp8x_anim = true;
            }
            b"ANIM" => {
                if payload.len() < 6 {
                    return None;
                }
                let loop_count = u16::from_le_bytes([payload[4], payload[5]]);
                repetition = if loop_count == 0 {
                    RepetitionCount::Infinite
                } else {
                    RepetitionCount::Finite(u32::from(loop_count))
                };
                has_anim = true;
            }
            b"ANMF" => {
                if payload.len() < 16 {
                    break;
                }
                let duration_ms = read_u24_le(&payload[12..15]);
                frames.push(clamp_legacy_delay_ms(duration_ms));
                if frames.len() >= MAX_ANIMATION_FRAMES {
                    break;
                }
            }
            _ => {}
        }
        // RIFF chunks are padded to even lengths.
        pos = data_end.checked_add(chunk_size & 1)?;
    }

    if !has_vp8x_anim || !has_anim || frames.len() < 2 {
        return None;
    }
    Some(AnimationInfo {
        frame_durations_ms: frames,
        repetition_count: repetition,
    })
}

fn apng_animation_info(bytes: &[u8]) -> Option<AnimationInfo> {
    let mut pos = 8usize;
    let mut seen_ihdr = false;
    let mut seen_idat = false;
    let mut actl: Option<(u32, RepetitionCount)> = None;
    let mut frames = Vec::new();

    while let Some(header_end) = pos.checked_add(8) {
        if header_end > bytes.len() {
            break;
        }
        let chunk_len = usize::try_from(u32::from_be_bytes([
            bytes[pos],
            bytes[pos.checked_add(1)?],
            bytes[pos.checked_add(2)?],
            bytes[pos.checked_add(3)?],
        ]))
        .ok()?;
        let chunk_type = &bytes[pos.checked_add(4)?..header_end];
        let data_end = header_end.checked_add(chunk_len)?;
        let next_pos = data_end.checked_add(4)?; // 4-byte CRC
        if next_pos > bytes.len() {
            break;
        }
        let payload = &bytes[header_end..data_end];
        match chunk_type {
            b"IHDR" => {
                if payload.len() < 13 {
                    return None;
                }
                let width = u32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]]);
                let height = u32::from_be_bytes([payload[4], payload[5], payload[6], payload[7]]);
                checked_dims(width, height)?;
                seen_ihdr = true;
            }
            b"acTL" => {
                // APNG requires `acTL` before `IDAT`.
                if seen_idat || payload.len() != 8 || actl.is_some() {
                    return None;
                }
                let num_frames =
                    u32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]]);
                let num_plays =
                    u32::from_be_bytes([payload[4], payload[5], payload[6], payload[7]]);
                if num_frames < 2 {
                    return None;
                }
                let rep = if num_plays == 0 {
                    RepetitionCount::Infinite
                } else {
                    RepetitionCount::Finite(num_plays)
                };
                actl = Some((num_frames, rep));
            }
            b"IDAT" => {
                // Static PNG fast exit: no `acTL` before first `IDAT`.
                actl?;
                seen_idat = true;
            }
            b"fcTL" => {
                if payload.len() != 26 {
                    return None;
                }
                let delay_num = u16::from_be_bytes([payload[20], payload[21]]);
                let delay_den = u16::from_be_bytes([payload[22], payload[23]]);
                let den = if delay_den == 0 {
                    100u64
                } else {
                    u64::from(delay_den)
                };
                // Rounded milliseconds: (delay_num * 1000 + den / 2) / den.
                // delay_num <= 65535 so delay_num * 1000 + den / 2 <= 65_567_767; den >= 1.
                let ms_u64 = u64::from(delay_num)
                    .saturating_mul(1_000)
                    .saturating_add(den >> 1)
                    .checked_div(den)?;
                let ms = u32::try_from(ms_u64).unwrap_or(u32::MAX);
                frames.push(clamp_legacy_delay_ms(ms));
                if frames.len() >= MAX_ANIMATION_FRAMES {
                    break;
                }
            }
            b"IEND" => break,
            _ => {}
        }
        pos = next_pos;
    }

    let (declared_frames, repetition) = actl?;
    if !seen_ihdr {
        return None;
    }
    let limit = usize::try_from(declared_frames)
        .unwrap_or(MAX_ANIMATION_FRAMES)
        .min(MAX_ANIMATION_FRAMES);
    frames.truncate(limit);
    if frames.len() < 2 {
        return None;
    }
    Some(AnimationInfo {
        frame_durations_ms: frames,
        repetition_count: repetition,
    })
}

/// Walks ISOBMFF `moov -> trak -> tkhd` boxes and normalizes ffmpeg's
/// `INT64_MAX` (`0x7fff_ffff_ffff_ffff`) version-1 track duration to ISO/IEC
/// 14496-12 indefinite (`u64::MAX`) so `heifer` treats infinite-loop `.avis`
/// files as `repeats_forever` instead of unrolling up to 262,144 frames.
/// Returns `None` without allocating when no `tkhd` needs normalization.
fn normalize_avis_indefinite_tkhd(bytes: &[u8]) -> Option<Vec<u8>> {
    const FFMPEG_INDEFINITE: [u8; 8] = (i64::MAX as u64).to_be_bytes();
    const ISO_INDEFINITE: [u8; 8] = u64::MAX.to_be_bytes();

    fn box_bounds(buf: &[u8], pos: usize, limit: usize) -> Option<(usize, usize, [u8; 4])> {
        let end_hdr = pos.checked_add(8)?;
        if end_hdr > limit {
            return None;
        }
        let size = u32::from_be_bytes([
            buf[pos],
            buf[pos.checked_add(1)?],
            buf[pos.checked_add(2)?],
            buf[pos.checked_add(3)?],
        ]);
        let kind = [
            buf[pos.checked_add(4)?],
            buf[pos.checked_add(5)?],
            buf[pos.checked_add(6)?],
            buf[pos.checked_add(7)?],
        ];
        let (payload_start, box_end) = match size {
            0 => (end_hdr, limit),
            1 => {
                let large_end = pos.checked_add(16)?;
                if large_end > limit {
                    return None;
                }
                let large = u64::from_be_bytes([
                    buf[end_hdr],
                    buf[end_hdr.checked_add(1)?],
                    buf[end_hdr.checked_add(2)?],
                    buf[end_hdr.checked_add(3)?],
                    buf[end_hdr.checked_add(4)?],
                    buf[end_hdr.checked_add(5)?],
                    buf[end_hdr.checked_add(6)?],
                    buf[end_hdr.checked_add(7)?],
                ]);
                let end = pos.checked_add(usize::try_from(large).ok()?)?;
                if end < large_end || end > limit {
                    return None;
                }
                (large_end, end)
            }
            n => {
                let end = pos.checked_add(usize::try_from(n).ok()?)?;
                if end < end_hdr || end > limit {
                    return None;
                }
                (end_hdr, end)
            }
        };
        Some((payload_start, box_end, kind))
    }

    let mut patch_offsets = Vec::new();
    let mut pos = 0usize;
    while let Some((moov_start, moov_end, kind)) = box_bounds(bytes, pos, bytes.len()) {
        if &kind == b"moov" {
            let mut tpos = moov_start;
            while let Some((trak_start, trak_end, tkind)) = box_bounds(bytes, tpos, moov_end) {
                if &tkind == b"trak" {
                    let mut cpos = trak_start;
                    while let Some((c_start, c_end, ckind)) = box_bounds(bytes, cpos, trak_end) {
                        if &ckind == b"tkhd"
                            && let Some(dur_start) = c_start.checked_add(28)
                            && let Some(dur_end) = dur_start.checked_add(8)
                            && dur_end <= c_end
                            && bytes.get(c_start) == Some(&1)
                            && bytes.get(dur_start..dur_end) == Some(&FFMPEG_INDEFINITE[..])
                        {
                            patch_offsets.push(dur_start);
                        }
                        if c_end <= cpos {
                            break;
                        }
                        cpos = c_end;
                    }
                }
                if trak_end <= tpos {
                    break;
                }
                tpos = trak_end;
            }
        }
        if moov_end <= pos {
            break;
        }
        pos = moov_end;
    }

    if patch_offsets.is_empty() {
        return None;
    }
    let mut patched = bytes.to_vec();
    for off in patch_offsets {
        if let Some(dst) = patched.get_mut(off..off.saturating_add(8)) {
            dst.copy_from_slice(&ISO_INDEFINITE);
        }
    }
    Some(patched)
}

fn avif_animation_info(bytes: &[u8]) -> Option<AnimationInfo> {
    let normalized = normalize_avis_indefinite_tkhd(bytes);
    let data = normalized.as_deref().unwrap_or(bytes);
    // Reject non-AV1 primary/sequence items disguised under an `avif` brand.
    if let Ok(file) = heifer::HeifFile::parse(data) {
        if !is_av1_backed(&file, file.primary_id, 0) {
            return None;
        }
    } else {
        let info = heifer::read_info(data).ok()?;
        if !info.has_sequence || info.item_type.0 != *b"av01" {
            return None;
        }
    }
    let seq = heifer::read_sequence(data).ok()??;
    checked_avif_size(seq.width, seq.height)?;
    if seq.frames.len() < 2 || seq.frames.len() > MAX_ANIMATION_FRAMES {
        return None;
    }
    let frame_durations_ms = seq
        .frames
        .iter()
        .map(|f| clamp_avif_delay_ms(f.duration))
        .collect();
    let repetition_count = if seq.repeats_forever {
        RepetitionCount::Infinite
    } else {
        // `heifer::SequenceInfo` already unrolls finite edit-list repeats into `frames`.
        RepetitionCount::Finite(1)
    };
    Some(AnimationInfo {
        frame_durations_ms,
        repetition_count,
    })
}

// ---------------------------------------------------------------------------
// Stateful `Send` sequential animated decoders (one per animated image)
// ---------------------------------------------------------------------------

/// Per-image sequential animation decoder state owned inside `VelloCache`'s
/// per-image mutex so distinct animated images decode concurrently without
/// holding the global cache lock. Holds no strong reference to the caller's
/// `ImageData.bytes` between calls so dropping `ImageData` immediately frees
/// cache entries.
#[derive(Default)]
pub(crate) struct AnimState {
    decoder: Option<AnimatedDecoder>,
    next_index: u32,
}

impl AnimState {
    /// Decodes `frame_index` to premultiplied RGBA8, advancing sequentially in
    /// O(1) when `frame_index == self.next_index` and reopening on wrap-around
    /// or backward seeks. The caller keeps `bytes` alive for the duration of
    /// this call.
    pub(crate) fn decode_frame_premultiplied(
        &mut self,
        bytes: &Arc<dyn AsRef<[u8]> + Send + Sync>,
        frame_index: u32,
    ) -> Option<Decoded> {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            if self.decoder.is_none() || self.next_index > frame_index {
                self.decoder = AnimatedDecoder::open(bytes, true);
                self.next_index = 0;
            }
            let decoder = self.decoder.as_mut()?;
            while self.next_index < frame_index {
                if !decoder.skip_frame() {
                    self.decoder = None;
                    self.next_index = 0;
                    return None;
                }
                self.next_index = self.next_index.saturating_add(1);
            }
            let Some((size, mut pixels)) = decoder.next_frame_rgba8() else {
                self.decoder = None;
                self.next_index = 0;
                return None;
            };
            self.next_index = self.next_index.saturating_add(1);
            premultiply(&mut pixels);
            Some(Decoded { size, pixels })
        }))
        .ok()
        .flatten()
    }
}

enum AnimatedDecoder {
    Gif(Box<GifAnimDecoder>),
    Webp(Box<WebpAnimDecoder>),
    Apng(Box<ApngAnimDecoder>),
    Avif(Box<AvifAnimDecoder>),
}

impl AnimatedDecoder {
    fn open(bytes: &Arc<dyn AsRef<[u8]> + Send + Sync>, apply_exif: bool) -> Option<Self> {
        let slice = (**bytes).as_ref();
        if slice.starts_with(b"GIF87a") || slice.starts_with(b"GIF89a") {
            GifAnimDecoder::open(bytes).map(|d| Self::Gif(Box::new(d)))
        } else if slice.len() >= 12 && &slice[0..4] == b"RIFF" && &slice[8..12] == b"WEBP" {
            WebpAnimDecoder::open(bytes, apply_exif).map(|d| Self::Webp(Box::new(d)))
        } else if slice.starts_with(b"\x89PNG\r\n\x1a\n") {
            ApngAnimDecoder::open(bytes).map(|d| Self::Apng(Box::new(d)))
        } else if is_avif_ftyp(slice) {
            AvifAnimDecoder::open(bytes).map(|d| Self::Avif(Box::new(d)))
        } else {
            None
        }
    }

    fn skip_frame(&mut self) -> bool {
        match self {
            Self::Gif(d) => d.skip_frame(),
            Self::Webp(d) => d.skip_frame(),
            Self::Apng(d) => d.skip_frame(),
            Self::Avif(d) => d.skip_frame(),
        }
    }

    fn next_frame_rgba8(&mut self) -> Option<(Size, Vec<u8>)> {
        match self {
            Self::Gif(d) => d.next_frame_rgba8(),
            Self::Webp(d) => d.next_frame_rgba8(),
            Self::Apng(d) => d.next_frame_rgba8(),
            Self::Avif(d) => d.next_frame_rgba8(),
        }
    }
}

/// Clears `[x..x+rw, y..y+rh]` in a tightly packed `canvas_w x canvas_h` RGBA8
/// buffer to transparent black `[0, 0, 0, 0]`.
fn clear_rect_rgba8(canvas: &mut [u8], canvas_w: usize, x: usize, y: usize, rw: usize, rh: usize) {
    let Some(row_bytes) = rw.checked_mul(4) else {
        return;
    };
    for row in 0..rh {
        let Some(cy) = y.checked_add(row) else {
            break;
        };
        let Some(start) = cy
            .checked_mul(canvas_w)
            .and_then(|o| o.checked_add(x))
            .and_then(|o| o.checked_mul(4))
        else {
            break;
        };
        let Some(end) = start.checked_add(row_bytes) else {
            break;
        };
        if let Some(dst) = canvas.get_mut(start..end) {
            dst.fill(0);
        }
    }
}

/// Exact integer straight-alpha Porter-Duff Source-Over (`src` over `dst`).
#[expect(
    clippy::arithmetic_side_effects,
    reason = "sa, da, sc, dc <= 255: out_a <= 65025, numerator <= 16_613_887, result <= 255"
)]
fn blend_over_straight(dst: &mut [u8; 4], src: [u8; 4]) {
    let sa = u32::from(src[3]);
    if sa == 0 {
        return;
    }
    if sa == 255 || dst[3] == 0 {
        *dst = src;
        return;
    }
    let da = u32::from(dst[3]);
    let inv_sa = 255 - sa;
    let da_scaled = da * inv_sa;
    let sa_scaled = sa * 255;
    let out_a = sa_scaled + da_scaled;
    let half = out_a / 2;
    for i in 0..3 {
        let c = (u32::from(src[i]) * sa_scaled + u32::from(dst[i]) * da_scaled + half) / out_a;
        dst[i] = c.min(255) as u8;
    }
    dst[3] = ((out_a + 127) / 255).min(255) as u8;
}

/// Locates the byte range of the next GIF frame's optional GCE and its `0x2C`
/// image block starting at `*pos`, advancing `*pos` past that image block.
fn next_gif_frame_slice(
    bytes: &[u8],
    pos: &mut usize,
) -> Option<(Option<std::ops::Range<usize>>, std::ops::Range<usize>)> {
    let mut gce: Option<std::ops::Range<usize>> = None;
    while let Some(&introducer) = bytes.get(*pos) {
        let block_start = *pos;
        *pos = pos.checked_add(1)?;
        match introducer {
            0x3B => return None,
            0x21 => {
                let &label = bytes.get(*pos)?;
                *pos = pos.checked_add(1)?;
                skip_gif_sub_blocks(bytes, pos)?;
                if label == 0xF9 {
                    gce = Some(block_start..*pos);
                }
            }
            0x2C => {
                let desc_end = pos.checked_add(9)?;
                let desc = bytes.get(*pos..desc_end)?;
                let lct = gif_color_table_bytes(desc[8]);
                *pos = desc_end.checked_add(lct)?.checked_add(1)?;
                if *pos > bytes.len() {
                    return None;
                }
                skip_gif_sub_blocks(bytes, pos)?;
                return Some((gce, block_start..*pos));
            }
            _ => return None,
        }
    }
    None
}

/// Decodes one isolated GIF frame (`header_gct + optional GCE + image_block + trailer`)
/// with a fresh `gif::Decoder`. Used as a fallback when `gif` crate's streaming
/// decoder fails with `LzwError` while draining trailing bits past a previous
/// frame's final pixel (a common legacy GIF encoder quirk when EOI sits on a
/// code-width boundary).
fn decode_single_gif_frame(
    bytes: &[u8],
    header_end: usize,
    gce: Option<std::ops::Range<usize>>,
    image_block: std::ops::Range<usize>,
) -> Option<gif::Frame<'static>> {
    let header = bytes.get(..header_end)?;
    let gce_slice = match gce {
        Some(range) => bytes.get(range)?,
        None => &[],
    };
    let img_slice = bytes.get(image_block)?;
    let total = header
        .len()
        .checked_add(gce_slice.len())?
        .checked_add(img_slice.len())?
        .checked_add(1)?;
    let mut single = Vec::new();
    single.try_reserve_exact(total).ok()?;
    single.extend_from_slice(header);
    single.extend_from_slice(gce_slice);
    single.extend_from_slice(img_slice);
    single.push(0x3B);

    let mut opts = gif::DecodeOptions::new();
    opts.set_color_output(gif::ColorOutput::RGBA);
    if let Some(limit) = std::num::NonZeroU64::new(MAX_ALLOC) {
        opts.set_memory_limit(gif::MemoryLimit::Bytes(limit));
    }
    let mut dec = opts.read_info(std::io::Cursor::new(single)).ok()?;
    let frame = dec.read_next_frame().ok()??;
    Some(frame.clone())
}

// --- GIF sequential decoder ---

struct GifAnimDecoder {
    decoder: Option<gif::Decoder<WeakCursor>>,
    bytes: Weak<dyn AsRef<[u8]> + Send + Sync>,
    header_end: usize,
    next_pos: usize,
    size: Size,
    canvas: Vec<u8>,
    previous: Option<Vec<u8>>,
    pending_dispose: Option<(gif::DisposalMethod, usize, usize, usize, usize)>,
}

impl GifAnimDecoder {
    fn open(bytes: &Arc<dyn AsRef<[u8]> + Send + Sync>) -> Option<Self> {
        let slice = (**bytes).as_ref();
        if slice.len() < 13 {
            return None;
        }
        let header_end = 13usize.checked_add(gif_color_table_bytes(slice[10]))?;
        if header_end > slice.len() {
            return None;
        }
        let mut opts = gif::DecodeOptions::new();
        opts.set_color_output(gif::ColorOutput::RGBA);
        if let Some(limit) = std::num::NonZeroU64::new(MAX_ALLOC) {
            opts.set_memory_limit(gif::MemoryLimit::Bytes(limit));
        }
        let decoder = opts.read_info(WeakCursor::new(bytes)).ok()?;
        let size = checked_dims(u32::from(decoder.width()), u32::from(decoder.height()))?;
        let byte_size = size.checked_byte_size()?;
        Some(Self {
            decoder: Some(decoder),
            bytes: Arc::downgrade(bytes),
            header_end,
            next_pos: header_end,
            size,
            canvas: vec![0u8; byte_size],
            previous: None,
            pending_dispose: None,
        })
    }

    fn read_frame_with_fallback(&mut self) -> Option<gif::Frame<'static>> {
        let shared = self.bytes.upgrade()?;
        let slice = (*shared).as_ref();
        let frame_slice = next_gif_frame_slice(slice, &mut self.next_pos);
        if let Some(decoder) = self.decoder.as_mut() {
            match decoder.read_next_frame() {
                Ok(Some(frame)) => return Some(frame.clone()),
                Ok(None) => return None,
                Err(gif::DecodingError::LzwError(_)) => {
                    // Disable the streaming decoder whose LZW reader tripped on
                    // trailing bits after the prior frame's final pixel, and
                    // decode this and subsequent frames individually.
                    self.decoder = None;
                }
                Err(_) => return None,
            }
        }
        let (gce, image_block) = frame_slice?;
        decode_single_gif_frame(slice, self.header_end, gce, image_block)
    }

    fn advance_canvas(&mut self) -> Option<()> {
        let canvas_w = usize::try_from(self.size.width).ok()?;
        let canvas_h = usize::try_from(self.size.height).ok()?;

        if let Some((dispose, x, y, rw, rh)) = self.pending_dispose.take() {
            match dispose {
                gif::DisposalMethod::Background => {
                    clear_rect_rgba8(&mut self.canvas, canvas_w, x, y, rw, rh);
                }
                gif::DisposalMethod::Previous => {
                    if let Some(prev) = self.previous.take() {
                        self.canvas = prev;
                    }
                }
                gif::DisposalMethod::Any | gif::DisposalMethod::Keep => {
                    self.previous = None;
                }
            }
        }

        let frame = self.read_frame_with_fallback()?;
        let left = usize::from(frame.left);
        let top = usize::from(frame.top);
        let fw = usize::from(frame.width);
        let fh = usize::from(frame.height);
        let rw = fw.min(canvas_w.saturating_sub(left));
        let rh = fh.min(canvas_h.saturating_sub(top));

        if frame.dispose == gif::DisposalMethod::Previous {
            self.previous = Some(self.canvas.clone());
        } else {
            self.previous = None;
        }

        let src_bytes: &[u8] = frame.buffer.as_ref();
        for row in 0..rh {
            let Some(src_row_start) = row.checked_mul(fw).and_then(|o| o.checked_mul(4)) else {
                break;
            };
            let Some(dst_row_start) = top
                .checked_add(row)
                .and_then(|cy| cy.checked_mul(canvas_w))
                .and_then(|o| o.checked_add(left))
                .and_then(|o| o.checked_mul(4))
            else {
                break;
            };
            let Some(row_len) = rw.checked_mul(4) else {
                break;
            };
            let (Some(src_row), Some(dst_row)) = (
                src_bytes.get(src_row_start..src_row_start.saturating_add(row_len)),
                self.canvas
                    .get_mut(dst_row_start..dst_row_start.saturating_add(row_len)),
            ) else {
                break;
            };
            for (src_px, dst_px) in src_row
                .as_chunks::<4>()
                .0
                .iter()
                .zip(dst_row.as_chunks_mut::<4>().0.iter_mut())
            {
                if src_px[3] != 0 {
                    *dst_px = *src_px;
                }
            }
        }

        self.pending_dispose = Some((frame.dispose, left, top, rw, rh));
        Some(())
    }

    fn skip_frame(&mut self) -> bool {
        self.advance_canvas().is_some()
    }

    fn next_frame_rgba8(&mut self) -> Option<(Size, Vec<u8>)> {
        self.advance_canvas()?;
        Some((self.size, self.canvas.clone()))
    }
}

// --- WebP sequential decoder ---

struct WebpAnimDecoder {
    decoder: image_webp::WebPDecoder<BufReader<WeakCursor>>,
    size: Size,
    has_alpha: bool,
    remaining: u32,
    orientation: Orientation,
}

impl WebpAnimDecoder {
    fn open(bytes: &Arc<dyn AsRef<[u8]> + Send + Sync>, apply_exif: bool) -> Option<Self> {
        let mut decoder =
            image_webp::WebPDecoder::new(BufReader::new(WeakCursor::new(bytes))).ok()?;
        decoder.set_memory_limit(usize::try_from(MAX_ALLOC).unwrap_or(usize::MAX));
        if !decoder.is_animated() {
            return None;
        }
        let (w, h) = decoder.dimensions();
        let size = checked_dims(w, h)?;
        let orientation = if apply_exif {
            decoder
                .exif_metadata()
                .ok()
                .flatten()
                .and_then(|exif| Orientation::from_exif_chunk(&exif))
                .unwrap_or(Orientation::NoTransforms)
        } else {
            Orientation::NoTransforms
        };
        let has_alpha = decoder.has_alpha();
        let remaining = decoder.num_frames();
        Some(Self {
            decoder,
            size,
            has_alpha,
            remaining,
            orientation,
        })
    }

    fn skip_frame(&mut self) -> bool {
        let Some(rem) = self.remaining.checked_sub(1) else {
            return false;
        };
        self.remaining = rem;
        let Some(buf_len) = self.decoder.output_buffer_size() else {
            return false;
        };
        let mut raw = vec![0u8; buf_len];
        self.decoder.read_frame(&mut raw).is_ok()
    }

    fn next_frame_rgba8(&mut self) -> Option<(Size, Vec<u8>)> {
        self.remaining = self.remaining.checked_sub(1)?;
        let buf_len = self.decoder.output_buffer_size()?;
        let mut raw = vec![0u8; buf_len];
        self.decoder.read_frame(&mut raw).ok()?;
        let rgba = if self.has_alpha {
            raw
        } else {
            let byte_size = self.size.checked_byte_size()?;
            let mut expanded = Vec::with_capacity(byte_size);
            for rgb in raw.as_chunks::<3>().0 {
                expanded.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
            }
            expanded
        };
        if self.orientation == Orientation::NoTransforms {
            return Some((self.size, rgba));
        }
        let buf = image::RgbaImage::from_raw(self.size.width, self.size.height, rgba)?;
        let mut dyn_img = DynamicImage::ImageRgba8(buf);
        dyn_img.apply_orientation(self.orientation);
        let oriented = dyn_img.into_rgba8();
        let size = checked_dims(oriented.width(), oriented.height())?;
        Some((size, oriented.into_raw()))
    }
}

// --- APNG sequential decoder ---

struct ApngAnimDecoder {
    reader: png::Reader<BufReader<WeakCursor>>,
    size: Size,
    canvas: Vec<u8>,
    previous: Option<Vec<u8>>,
    pending_dispose: Option<(png::DisposeOp, usize, usize, usize, usize)>,
    remaining: u32,
}

impl ApngAnimDecoder {
    fn open(bytes: &Arc<dyn AsRef<[u8]> + Send + Sync>) -> Option<Self> {
        let limits = png::Limits {
            bytes: usize::try_from(MAX_ALLOC).unwrap_or(usize::MAX),
        };
        let mut decoder =
            png::Decoder::new_with_limits(BufReader::new(WeakCursor::new(bytes)), limits);
        decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
        let mut reader = decoder.read_info().ok()?;
        let actl = reader.info().animation_control()?;
        if actl.num_frames < 2 {
            return None;
        }
        let (w, h) = reader.info().size();
        let size = checked_dims(w, h)?;
        let byte_size = size.checked_byte_size()?;
        let remaining = actl.num_frames;

        // If `IDAT` appeared before any `fcTL`, it is a static fallback image
        // rather than animation frame 0: skip it so frame 0 is the first `fcTL`.
        if reader.info().frame_control().is_none() {
            let skip_len = reader.output_buffer_size()?;
            let mut skip_buf = vec![0u8; skip_len];
            reader.next_frame(&mut skip_buf).ok()?;
        }

        Some(Self {
            reader,
            size,
            canvas: vec![0u8; byte_size],
            previous: None,
            pending_dispose: None,
            remaining,
        })
    }

    fn advance_canvas(&mut self) -> Option<()> {
        self.remaining = self.remaining.checked_sub(1)?;
        let canvas_w = usize::try_from(self.size.width).ok()?;
        let canvas_h = usize::try_from(self.size.height).ok()?;

        if let Some((dispose, x, y, rw, rh)) = self.pending_dispose.take() {
            match dispose {
                png::DisposeOp::None => {
                    self.previous = None;
                }
                png::DisposeOp::Background => {
                    clear_rect_rgba8(&mut self.canvas, canvas_w, x, y, rw, rh);
                    self.previous = None;
                }
                png::DisposeOp::Previous => {
                    if let Some(prev) = self.previous.take() {
                        self.canvas = prev;
                    }
                }
            }
        }

        let buf_len = self.reader.output_buffer_size()?;
        let mut raw = vec![0u8; buf_len];
        let out = self.reader.next_frame(&mut raw).ok()?;
        let fc = self.reader.info().frame_control().copied();
        let (x_off, y_off, fw, fh, dispose, blend) = match fc {
            Some(fc) => (
                usize::try_from(fc.x_offset).ok()?,
                usize::try_from(fc.y_offset).ok()?,
                usize::try_from(fc.width).ok()?,
                usize::try_from(fc.height).ok()?,
                fc.dispose_op,
                fc.blend_op,
            ),
            None => (
                0,
                0,
                canvas_w,
                canvas_h,
                png::DisposeOp::None,
                png::BlendOp::Source,
            ),
        };
        let rw = fw.min(canvas_w.saturating_sub(x_off));
        let rh = fh.min(canvas_h.saturating_sub(y_off));

        if dispose == png::DisposeOp::Previous {
            self.previous = Some(self.canvas.clone());
        } else {
            self.previous = None;
        }

        let raw_slice = raw.get(..out.buffer_size())?;
        let bpp: usize = match out.color_type {
            png::ColorType::Grayscale => 1,
            png::ColorType::GrayscaleAlpha => 2,
            png::ColorType::Rgb => 3,
            png::ColorType::Rgba => 4,
            png::ColorType::Indexed => return None,
        };
        let src_stride = usize::try_from(out.width).ok()?.checked_mul(bpp)?;

        for row in 0..rh {
            let Some(src_row_start) = row.checked_mul(src_stride) else {
                break;
            };
            let Some(dst_row_start) = y_off
                .checked_add(row)
                .and_then(|cy| cy.checked_mul(canvas_w))
                .and_then(|o| o.checked_add(x_off))
                .and_then(|o| o.checked_mul(4))
            else {
                break;
            };
            let Some(dst_row_len) = rw.checked_mul(4) else {
                break;
            };
            let Some(dst_row) = self
                .canvas
                .get_mut(dst_row_start..dst_row_start.saturating_add(dst_row_len))
            else {
                break;
            };
            for (col, dst_px) in dst_row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let Some(s) = col
                    .checked_mul(bpp)
                    .and_then(|o| src_row_start.checked_add(o))
                else {
                    break;
                };
                let src_px = match out.color_type {
                    png::ColorType::Grayscale => {
                        let g = *raw_slice.get(s)?;
                        [g, g, g, 255]
                    }
                    png::ColorType::GrayscaleAlpha => {
                        let g = *raw_slice.get(s)?;
                        let a = *raw_slice.get(s.checked_add(1)?)?;
                        [g, g, g, a]
                    }
                    png::ColorType::Rgb => [
                        *raw_slice.get(s)?,
                        *raw_slice.get(s.checked_add(1)?)?,
                        *raw_slice.get(s.checked_add(2)?)?,
                        255,
                    ],
                    png::ColorType::Rgba => [
                        *raw_slice.get(s)?,
                        *raw_slice.get(s.checked_add(1)?)?,
                        *raw_slice.get(s.checked_add(2)?)?,
                        *raw_slice.get(s.checked_add(3)?)?,
                    ],
                    png::ColorType::Indexed => return None,
                };
                match blend {
                    png::BlendOp::Source => *dst_px = src_px,
                    png::BlendOp::Over => blend_over_straight(dst_px, src_px),
                }
            }
        }

        self.pending_dispose = Some((dispose, x_off, y_off, rw, rh));
        Some(())
    }

    fn skip_frame(&mut self) -> bool {
        self.advance_canvas().is_some()
    }

    fn next_frame_rgba8(&mut self) -> Option<(Size, Vec<u8>)> {
        self.advance_canvas()?;
        Some((self.size, self.canvas.clone()))
    }
}

// --- Animated AVIF (`.avis`) sequential decoder ---

enum AvifCursor {
    Weak(WeakCursor),
    Owned(std::io::Cursor<Vec<u8>>),
}

impl Read for AvifCursor {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Self::Weak(c) => c.read(buf),
            Self::Owned(c) => c.read(buf),
        }
    }
}

impl Seek for AvifCursor {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        match self {
            Self::Weak(c) => c.seek(pos),
            Self::Owned(c) => c.seek(pos),
        }
    }
}

struct AvifAnimDecoder {
    reader: heifer::SequenceReader<AvifCursor>,
}

impl AvifAnimDecoder {
    fn open(bytes: &Arc<dyn AsRef<[u8]> + Send + Sync>) -> Option<Self> {
        let cursor = match normalize_avis_indefinite_tkhd((**bytes).as_ref()) {
            Some(patched) => AvifCursor::Owned(std::io::Cursor::new(patched)),
            None => AvifCursor::Weak(WeakCursor::new(bytes)),
        };
        let reader = heifer::decode_sequence_reader_with_options(cursor, &avif_options()).ok()?;
        Some(Self { reader })
    }

    fn skip_frame(&mut self) -> bool {
        matches!(self.reader.next(), Some(Ok(_)))
    }

    fn next_frame_rgba8(&mut self) -> Option<(Size, Vec<u8>)> {
        let img = self.reader.next()?.ok()?;
        let size = checked_avif_size(img.width, img.height)?;
        let pixels = img.to_rgba8();
        if pixels.len() != size.checked_byte_size()? {
            return None;
        }
        Some((size, pixels))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// 140-byte lossless 2-frame 4x2 animated WebP: frame 0 opaque red, frame 1
    /// opaque blue, 100 ms per frame, `loop_count = 2`.
    #[rustfmt::skip]
    pub(crate) const ANIM_WEBP_RED_BLUE: &[u8] = &[
        0x52, 0x49, 0x46, 0x46, 0x84, 0x00, 0x00, 0x00, 0x57, 0x45, 0x42, 0x50, 0x56, 0x50, 0x38, 0x58,
        0x0a, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x03, 0x00, 0x00, 0x01, 0x00, 0x00, 0x41, 0x4e,
        0x49, 0x4d, 0x06, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0x02, 0x00, 0x41, 0x4e, 0x4d, 0x46,
        0x28, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x03, 0x00, 0x00, 0x01, 0x00, 0x00,
        0x64, 0x00, 0x00, 0x02, 0x56, 0x50, 0x38, 0x4c, 0x0f, 0x00, 0x00, 0x00, 0x2f, 0x03, 0x40, 0x00,
        0x00, 0x07, 0x10, 0xfd, 0x8f, 0xfe, 0x07, 0x22, 0xa2, 0xff, 0x01, 0x00, 0x41, 0x4e, 0x4d, 0x46,
        0x28, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x03, 0x00, 0x00, 0x01, 0x00, 0x00,
        0x64, 0x00, 0x00, 0x00, 0x56, 0x50, 0x38, 0x4c, 0x0f, 0x00, 0x00, 0x00, 0x2f, 0x03, 0x40, 0x00,
        0x00, 0x07, 0x10, 0xd1, 0xff, 0xfe, 0x07, 0x22, 0xa2, 0xff, 0x01, 0x00,
    ];

    /// 1,043-byte lossless 2-frame 4x2 animated AVIF (`.avis`): frame 0 red,
    /// frame 1 blue, 100 ms per frame.
    pub(crate) const ANIM_AVIF_RED_BLUE: &[u8] =
        include_bytes!("../../../tests/reftests/images/resources/anim-red-blue-4x2.avif");

    pub(crate) type GifFrameSpec<'a> = (u16, gif::DisposalMethod, u16, u16, u16, u16, &'a [u8]);

    /// Builds a multi-frame GIF of `width x height` with specified repeat and
    /// per-frame `(delay_cs, disposal, left, top, fw, fh, rgba_pixels)`.
    pub(crate) fn build_gif(
        width: u16,
        height: u16,
        repeat: Option<gif::Repeat>,
        frames: &[GifFrameSpec<'_>],
    ) -> Vec<u8> {
        let mut out = Vec::new();
        {
            let mut enc = gif::Encoder::new(&mut out, width, height, &[]).unwrap();
            if let Some(rep) = repeat {
                enc.set_repeat(rep).unwrap();
            }
            for &(delay, dispose, left, top, fw, fh, rgba) in frames {
                let mut pixels = rgba.to_vec();
                let mut f = gif::Frame::from_rgba_speed(fw, fh, &mut pixels, 1);
                f.left = left;
                f.top = top;
                f.delay = delay;
                f.dispose = dispose;
                enc.write_frame(&f).unwrap();
            }
        }
        out
    }

    pub(crate) type ApngFrameSpec<'a> = (
        u16,
        u16,
        png::DisposeOp,
        png::BlendOp,
        u32,
        u32,
        u32,
        u32,
        &'a [u8],
    );

    /// Builds a 2-frame or N-frame RGBA APNG of `width x height` with optional
    /// `num_plays` and per-frame `(delay_num, delay_den, dispose, blend, x, y, fw, fh, rgba)`.
    pub(crate) fn build_apng(
        width: u32,
        height: u32,
        num_plays: u32,
        frames: &[ApngFrameSpec<'_>],
    ) -> Vec<u8> {
        let mut out = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut out, width, height);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            enc.set_animated(frames.len() as u32, num_plays).unwrap();
            let mut writer = enc.write_header().unwrap();
            for &(d_num, d_den, dispose, blend, x, y, fw, fh, rgba) in frames {
                writer.set_frame_delay(d_num, d_den).unwrap();
                writer.set_dispose_op(dispose).unwrap();
                writer.set_blend_op(blend).unwrap();
                writer.set_frame_dimension(fw, fh).unwrap();
                writer.set_frame_position(x, y).unwrap();
                writer.write_image_data(rgba).unwrap();
            }
            writer.finish().unwrap();
        }
        out
    }

    /// `AnimState` must be `Send` so `VelloCache` can store it inside a
    /// per-image `Mutex` shared across rayon raster workers.
    #[test]
    fn anim_state_is_send() {
        fn assert_send<T: Send>() {}
        assert_send::<AnimState>();
    }

    #[test]
    fn still_images_return_none_for_animation_info_and_nonzero_frames() {
        use crate::image_decode::tests::{AVIF, GIF, JPEG, PNG};
        let webp = crate::encode_webp(
            &[0, 128, 0, 255].repeat(4 * 2),
            Size::new(4, 2),
            gfx::AlphaType::Opaque,
        )
        .unwrap();
        for (name, bytes) in [
            ("png", PNG),
            ("jpeg", JPEG),
            ("gif", GIF),
            ("webp", webp.as_slice()),
            ("avif", AVIF),
            ("empty", b"".as_slice()),
            ("garbage", b"not an image".as_slice()),
        ] {
            assert_eq!(image_animation_info(bytes), None, "{name}");
            assert!(decode_frame_rgba8(bytes, 1, true).is_none(), "{name}");
        }
        // Frame 0 of a still image delegates to normal decode_rgba8.
        let (size, _) = decode_frame_rgba8(PNG, 0, true).unwrap();
        assert_eq!(size, Size::new(40, 30));
    }

    #[test]
    fn gif_metadata_delay_clamping_repetition_and_disposal_modes() {
        let red = [255, 0, 0, 255];
        let green = [0, 255, 0, 255];
        let blue = [0, 0, 255, 255];

        // 2x1 canvas:
        // Frame 0 (delay 0 cs -> clamped to 100ms, Keep): [red, green]
        // Frame 1 (delay 1 cs = 10ms -> clamped to 100ms, Background): 1x1 blue at x=0 -> [blue, green]
        // Frame 2 (delay 5 cs = 50ms -> 50ms, Previous): Background cleared x=0, 1x1 blue at x=1 -> [clear, blue]
        // Frame 3 (delay 2 cs = 20ms -> 20ms, Keep): Previous restored [clear, green], 1x1 red at x=0 -> [red, green]
        let f0 = [red, green].concat();
        let f1 = blue.to_vec();
        let f2 = blue.to_vec();
        let f3 = red.to_vec();
        let gif_bytes = build_gif(
            2,
            1,
            Some(gif::Repeat::Finite(2)),
            &[
                (0, gif::DisposalMethod::Keep, 0, 0, 2, 1, &f0),
                (1, gif::DisposalMethod::Background, 0, 0, 1, 1, &f1),
                (5, gif::DisposalMethod::Previous, 1, 0, 1, 1, &f2),
                (2, gif::DisposalMethod::Keep, 0, 0, 1, 1, &f3),
            ],
        );

        let info = image_animation_info(&gif_bytes).unwrap();
        assert_eq!(info.frame_count(), 4);
        assert_eq!(info.frame_durations_ms, vec![100, 100, 50, 20]);
        // NETSCAPE loop_count=2 means 2 additional repeats = 3 total plays.
        assert_eq!(info.repetition_count, RepetitionCount::Finite(3));

        // Infinite and no-NETSCAPE repetition counts.
        let inf_gif = build_gif(
            1,
            1,
            Some(gif::Repeat::Infinite),
            &[
                (5, gif::DisposalMethod::Keep, 0, 0, 1, 1, &red),
                (5, gif::DisposalMethod::Keep, 0, 0, 1, 1, &blue),
            ],
        );
        assert_eq!(
            image_animation_info(&inf_gif).unwrap().repetition_count,
            RepetitionCount::Infinite
        );
        let once_gif = build_gif(
            1,
            1,
            None,
            &[
                (5, gif::DisposalMethod::Keep, 0, 0, 1, 1, &red),
                (5, gif::DisposalMethod::Keep, 0, 0, 1, 1, &blue),
            ],
        );
        assert_eq!(
            image_animation_info(&once_gif).unwrap().repetition_count,
            RepetitionCount::Finite(1)
        );

        // Verify sequential decoding and wrap-around via `AnimState`.
        let shared: Arc<dyn AsRef<[u8]> + Send + Sync> = Arc::new(gif_bytes);
        let mut state = AnimState::default();
        let d0 = state.decode_frame_premultiplied(&shared, 0).unwrap();
        assert_eq!(d0.size, Size::new(2, 1));
        assert_eq!(&d0.pixels[0..8], &[255, 0, 0, 255, 0, 255, 0, 255]);
        let d1 = state.decode_frame_premultiplied(&shared, 1).unwrap();
        assert_eq!(&d1.pixels[0..8], &[0, 0, 255, 255, 0, 255, 0, 255]);
        let d2 = state.decode_frame_premultiplied(&shared, 2).unwrap();
        assert_eq!(&d2.pixels[0..8], &[0, 0, 0, 0, 0, 0, 255, 255]);
        let d3 = state.decode_frame_premultiplied(&shared, 3).unwrap();
        assert_eq!(&d3.pixels[0..8], &[255, 0, 0, 255, 0, 255, 0, 255]);
        // Out-of-bounds frame returns None cleanly, and wrapping back to 0 works.
        assert!(state.decode_frame_premultiplied(&shared, 4).is_none());
        let d0_again = state.decode_frame_premultiplied(&shared, 0).unwrap();
        assert_eq!(d0_again.pixels, d0.pixels);
    }

    #[test]
    fn gif_reset_no_gce_resets_transparency_for_frame_without_gce() {
        // Exact 90-byte 3-frame non-looping GIF where frame 0 is red (transparent=0),
        // frame 1 is transparent green (transparent=2), and frame 2 has NO GCE so
        // green (index 2) must be opaque.
        let bytes: &[u8] = &[
            0x47, 0x49, 0x46, 0x38, 0x39, 0x61, 0x02, 0x00, 0x02, 0x00, 0xf1, 0x00, 0x00, 0x00,
            0x00, 0x00, 0xff, 0x00, 0x00, 0x00, 0xff, 0x00, 0x00, 0x00, 0xff, 0x21, 0xf9, 0x04,
            0x09, 0x14, 0x00, 0x00, 0x00, 0x2c, 0x00, 0x00, 0x00, 0x00, 0x02, 0x00, 0x02, 0x00,
            0x00, 0x02, 0x03, 0x8c, 0xa3, 0x00, 0x00, 0x21, 0xf9, 0x04, 0x09, 0x14, 0x00, 0x02,
            0x00, 0x2c, 0x00, 0x00, 0x00, 0x00, 0x02, 0x00, 0x02, 0x00, 0x00, 0x02, 0x03, 0x94,
            0xa5, 0x00, 0x00, 0x2c, 0x00, 0x00, 0x00, 0x00, 0x02, 0x00, 0x02, 0x00, 0x00, 0x02,
            0x03, 0x94, 0xa5, 0x00, 0x00, 0x3b,
        ];
        let info = image_animation_info(bytes).expect("animated gif");
        assert_eq!(info.frame_durations_ms, vec![200, 200, 100]);
        assert_eq!(info.repetition_count, RepetitionCount::Finite(1));
        let (_, p0) = decode_frame_rgba8(bytes, 0, true).expect("frame 0");
        let (_, p1) = decode_frame_rgba8(bytes, 1, true).expect("frame 1");
        let (_, p2) = decode_frame_rgba8(bytes, 2, true).expect("frame 2");
        assert_eq!(&p0[0..4], &[255, 0, 0, 255]);
        assert_eq!(&p1[0..4], &[0, 0, 0, 0]);
        assert_eq!(&p2[0..4], &[0, 255, 0, 255]);
        assert!(decode_frame_rgba8(bytes, 3, true).is_none());
    }

    #[test]
    fn animated_webp_metadata_clamping_and_frames_decode() {
        let info = image_animation_info(ANIM_WEBP_RED_BLUE).unwrap();
        assert_eq!(info.frame_count(), 2);
        assert_eq!(info.frame_durations_ms, vec![100, 100]);
        assert_eq!(info.repetition_count, RepetitionCount::Finite(2));

        // Patch ANMF durations to 0 ms and 10 ms -> both clamp to 100 ms; patch loop_count=0 -> Infinite.
        let mut clamped_webp = ANIM_WEBP_RED_BLUE.to_vec();
        let anim_at = clamped_webp.windows(4).position(|w| w == b"ANIM").unwrap();
        clamped_webp[anim_at + 12..anim_at + 14].copy_from_slice(&0u16.to_le_bytes());
        let first_anmf = clamped_webp.windows(4).position(|w| w == b"ANMF").unwrap();
        clamped_webp[first_anmf + 20..first_anmf + 23].copy_from_slice(&[0, 0, 0]);
        let second_anmf = first_anmf
            + 4
            + clamped_webp[first_anmf + 4..]
                .windows(4)
                .position(|w| w == b"ANMF")
                .unwrap();
        clamped_webp[second_anmf + 20..second_anmf + 23].copy_from_slice(&[10, 0, 0]);
        let clamped_info = image_animation_info(&clamped_webp).unwrap();
        assert_eq!(clamped_info.frame_durations_ms, vec![100, 100]);
        assert_eq!(clamped_info.repetition_count, RepetitionCount::Infinite);

        // Decode both frames via `decode_frame_rgba8` and `AnimState`.
        let (s0, p0) = decode_frame_rgba8(ANIM_WEBP_RED_BLUE, 0, true).unwrap();
        let (s1, p1) = decode_frame_rgba8(ANIM_WEBP_RED_BLUE, 1, true).unwrap();
        assert_eq!(s0, Size::new(4, 2));
        assert_eq!(s1, Size::new(4, 2));
        assert_eq!(&p0[0..4], &[255, 0, 0, 255]);
        assert!(
            p1[0] == 0 && p1[1] == 0 && p1[2] >= 254 && p1[3] == 255,
            "{:?}",
            &p1[0..4]
        );
        assert!(decode_frame_rgba8(ANIM_WEBP_RED_BLUE, 2, true).is_none());
    }

    #[test]
    fn apng_metadata_blending_disposal_and_delay_clamping() {
        // 2x1 APNG:
        // Frame 0 (0/100 -> 100ms, Background, Source): [opaque red, opaque green]
        // Frame 1 (1/200 = 5ms -> 100ms, None, Source): [opaque blue, opaque green]
        // Frame 2 (3/100 = 30ms -> 30ms, Previous, Over): 1x1 semi-transparent red over x=0 blue
        // Frame 3 (5/0 -> den defaults to 100 -> 50ms, None, Source): 1x1 white at x=1 (x=0 restored to blue!)
        let f0 = [255, 0, 0, 255, 0, 255, 0, 255];
        let f1 = [0, 0, 255, 255, 0, 255, 0, 255];
        let f2 = [255, 0, 0, 128];
        let f3 = [255, 255, 255, 255];
        let apng = build_apng(
            2,
            1,
            0,
            &[
                (
                    0,
                    100,
                    png::DisposeOp::Background,
                    png::BlendOp::Source,
                    0,
                    0,
                    2,
                    1,
                    &f0,
                ),
                (
                    1,
                    200,
                    png::DisposeOp::None,
                    png::BlendOp::Source,
                    0,
                    0,
                    2,
                    1,
                    &f1,
                ),
                (
                    3,
                    100,
                    png::DisposeOp::Previous,
                    png::BlendOp::Over,
                    0,
                    0,
                    1,
                    1,
                    &f2,
                ),
                (
                    5,
                    0,
                    png::DisposeOp::None,
                    png::BlendOp::Source,
                    1,
                    0,
                    1,
                    1,
                    &f3,
                ),
            ],
        );

        let info = image_animation_info(&apng).unwrap();
        assert_eq!(info.frame_count(), 4);
        assert_eq!(info.frame_durations_ms, vec![100, 100, 30, 50]);
        assert_eq!(info.repetition_count, RepetitionCount::Infinite);

        // Finite play count.
        let finite_apng = build_apng(
            2,
            1,
            3,
            &[
                (
                    5,
                    100,
                    png::DisposeOp::None,
                    png::BlendOp::Source,
                    0,
                    0,
                    2,
                    1,
                    &f0,
                ),
                (
                    5,
                    100,
                    png::DisposeOp::None,
                    png::BlendOp::Source,
                    0,
                    0,
                    2,
                    1,
                    &f1,
                ),
            ],
        );
        assert_eq!(
            image_animation_info(&finite_apng).unwrap().repetition_count,
            RepetitionCount::Finite(3)
        );

        let (_, p0) = decode_frame_rgba8(&apng, 0, true).unwrap();
        assert_eq!(&p0[0..8], &[255, 0, 0, 255, 0, 255, 0, 255]);
        let (_, p1) = decode_frame_rgba8(&apng, 1, true).unwrap();
        assert_eq!(&p1[0..8], &[0, 0, 255, 255, 0, 255, 0, 255]);
        // Frame 2 blends [255,0,0,128] OVER [0,0,255,255]: R~128, G=0, B~127, A=255.
        let (_, p2) = decode_frame_rgba8(&apng, 2, true).unwrap();
        assert!(
            (127..=129).contains(&p2[0])
                && p2[1] == 0
                && (126..=128).contains(&p2[2])
                && p2[3] == 255
        );
        // Frame 3: Previous restored [0,0,255,255] at x=0, drew [255,255,255,255] at x=1.
        let (_, p3) = decode_frame_rgba8(&apng, 3, true).unwrap();
        assert_eq!(&p3[0..8], &[0, 0, 255, 255, 255, 255, 255, 255]);
    }

    #[test]
    fn animated_avif_metadata_and_frames_decode() {
        let info = image_animation_info(ANIM_AVIF_RED_BLUE).unwrap();
        assert_eq!(info.frame_count(), 2);
        assert_eq!(info.frame_durations_ms, vec![100, 100]);
        assert_eq!(info.repetition_count, RepetitionCount::Infinite);

        let (s0, p0) = decode_frame_rgba8(ANIM_AVIF_RED_BLUE, 0, true).unwrap();
        let (s1, p1) = decode_frame_rgba8(ANIM_AVIF_RED_BLUE, 1, true).unwrap();
        assert_eq!(s0, Size::new(4, 2));
        assert_eq!(s1, Size::new(4, 2));
        assert_eq!(&p0[0..4], &[255, 0, 0, 255]);
        assert_eq!(&p1[0..4], &[0, 0, 255, 255]);
        assert!(decode_frame_rgba8(ANIM_AVIF_RED_BLUE, 2, true).is_none());

        // AVIF delay clamping: 0 / negative / NaN -> 16ms; 8ms stays 8ms (no 100ms GIF quirk).
        assert_eq!(clamp_avif_delay_ms(0.0), 16);
        assert_eq!(clamp_avif_delay_ms(-1.0), 16);
        assert_eq!(clamp_avif_delay_ms(f64::NAN), 16);
        assert_eq!(clamp_avif_delay_ms(0.008), 8);
        assert_eq!(clamp_avif_delay_ms(0.1), 100);
    }

    #[test]
    fn blend_over_straight_handles_semi_transparent_over_semi_transparent() {
        let mut dst = [0, 0, 255, 128];
        blend_over_straight(&mut dst, [255, 0, 0, 128]);
        // sa = 128/255, da = 128/255 -> out_a ~ 192, R ~ 170, B ~ 85.
        assert!(
            (169..=171).contains(&dst[0])
                && dst[1] == 0
                && (84..=86).contains(&dst[2])
                && (191..=193).contains(&dst[3])
        );
    }

    #[test]
    fn apng_skips_static_idat_thumbnail_before_first_fctl() {
        // Construct a 1x1 APNG whose default `IDAT` (green) is NOT part of the
        // animation (`fcTL` appears after `IDAT`): frame 0 is red, frame 1 is blue.
        let mut sep = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut sep, 1, 1);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            enc.set_animated(2, 0).unwrap();
            enc.set_sep_def_img(true).unwrap();
            let mut writer = enc.write_header().unwrap();
            // Default static image (green):
            writer.write_image_data(&[0, 255, 0, 255]).unwrap();
            // Frame 0 (red):
            writer.set_frame_delay(4, 100).unwrap();
            writer.write_image_data(&[255, 0, 0, 255]).unwrap();
            // Frame 1 (blue):
            writer.set_frame_delay(6, 100).unwrap();
            writer.write_image_data(&[0, 0, 255, 255]).unwrap();
            writer.finish().unwrap();
        }
        let info = image_animation_info(&sep).unwrap();
        assert_eq!(info.frame_count(), 2);
        assert_eq!(info.frame_durations_ms, vec![40, 60]);
        let (_, p0) = decode_frame_rgba8(&sep, 0, true).unwrap();
        let (_, p1) = decode_frame_rgba8(&sep, 1, true).unwrap();
        assert_eq!(p0, vec![255, 0, 0, 255]);
        assert_eq!(p1, vec![0, 0, 255, 255]);
    }

    #[test]
    fn malformed_and_oversized_animated_headers_fail_cleanly() {
        // Oversized WebP VP8X animation claiming 60,000 x 60,000 (> MAX_PIXELS).
        let mut huge_webp = ANIM_WEBP_RED_BLUE.to_vec();
        let vp8x = huge_webp.windows(4).position(|w| w == b"VP8X").unwrap();
        let side = 59_999u32.to_le_bytes();
        huge_webp[vp8x + 12..vp8x + 15].copy_from_slice(&side[..3]);
        huge_webp[vp8x + 15..vp8x + 18].copy_from_slice(&side[..3]);
        assert_eq!(image_animation_info(&huge_webp), None);

        // Truncated animated headers across all four formats never panic.
        let gif = build_gif(
            1,
            1,
            Some(gif::Repeat::Infinite),
            &[
                (5, gif::DisposalMethod::Keep, 0, 0, 1, 1, &[255, 0, 0, 255]),
                (5, gif::DisposalMethod::Keep, 0, 0, 1, 1, &[0, 0, 255, 255]),
            ],
        );
        let apng = build_apng(
            1,
            1,
            0,
            &[
                (
                    5,
                    100,
                    png::DisposeOp::None,
                    png::BlendOp::Source,
                    0,
                    0,
                    1,
                    1,
                    &[255, 0, 0, 255],
                ),
                (
                    5,
                    100,
                    png::DisposeOp::None,
                    png::BlendOp::Source,
                    0,
                    0,
                    1,
                    1,
                    &[0, 0, 255, 255],
                ),
            ],
        );
        for bytes in [
            gif.as_slice(),
            ANIM_WEBP_RED_BLUE,
            apng.as_slice(),
            ANIM_AVIF_RED_BLUE,
        ] {
            for cut in [0usize, 4, 8, 12, 20, bytes.len() / 2] {
                let prefix = &bytes[..cut.min(bytes.len())];
                let _ = image_animation_info(prefix);
                let _ = decode_frame_rgba8(prefix, 0, true);
                let _ = decode_frame_rgba8(prefix, 1, true);
            }
        }
    }

    #[test]
    fn anim_state_skip_frame_matches_sequential_decode_across_formats() {
        // GIF with Background and Previous disposal across 4 frames.
        let gif = build_gif(
            2,
            1,
            Some(gif::Repeat::Infinite),
            &[
                (
                    10,
                    gif::DisposalMethod::Keep,
                    0,
                    0,
                    2,
                    1,
                    &[255, 0, 0, 255, 0, 255, 0, 255],
                ),
                (
                    10,
                    gif::DisposalMethod::Background,
                    0,
                    0,
                    1,
                    1,
                    &[0, 0, 255, 255],
                ),
                (
                    10,
                    gif::DisposalMethod::Previous,
                    0,
                    0,
                    2,
                    1,
                    &[255, 255, 0, 255, 255, 0, 255, 255],
                ),
                (
                    10,
                    gif::DisposalMethod::Keep,
                    1,
                    0,
                    1,
                    1,
                    &[255, 255, 255, 255],
                ),
            ],
        );

        // APNG with Background, Over blend, and Previous disposal across 4 frames.
        let apng = build_apng(
            2,
            1,
            0,
            &[
                (
                    10,
                    100,
                    png::DisposeOp::None,
                    png::BlendOp::Source,
                    0,
                    0,
                    2,
                    1,
                    &[255, 0, 0, 255, 0, 255, 0, 255],
                ),
                (
                    10,
                    100,
                    png::DisposeOp::Background,
                    png::BlendOp::Source,
                    0,
                    0,
                    1,
                    1,
                    &[0, 0, 255, 255],
                ),
                (
                    10,
                    100,
                    png::DisposeOp::Previous,
                    png::BlendOp::Over,
                    0,
                    0,
                    2,
                    1,
                    &[255, 0, 0, 128, 255, 0, 0, 128],
                ),
                (
                    10,
                    100,
                    png::DisposeOp::None,
                    png::BlendOp::Source,
                    1,
                    0,
                    1,
                    1,
                    &[255, 255, 255, 255],
                ),
            ],
        );

        let four_frame_cases: [(&str, Vec<u8>); 2] = [("gif", gif), ("apng", apng)];
        for (label, data) in four_frame_cases {
            let shared: Arc<dyn AsRef<[u8]> + Send + Sync> = Arc::new(data);
            let mut seq = AnimState::default();
            let expected: Vec<Decoded> = (0..4)
                .map(|i| seq.decode_frame_premultiplied(&shared, i).unwrap())
                .collect();

            // Direct jump 0 -> 3 via skip_frame() preserves disposal state.
            let mut jump = AnimState::default();
            let f3 = jump.decode_frame_premultiplied(&shared, 3).unwrap();
            assert_eq!(f3.size, expected[3].size, "{label} direct jump size");
            assert_eq!(f3.pixels, expected[3].pixels, "{label} direct jump pixels");

            // Wrap around to 0, skip 1 -> decode 2, then sequential 3.
            let f0 = jump.decode_frame_premultiplied(&shared, 0).unwrap();
            assert_eq!(f0.pixels, expected[0].pixels, "{label} wrap to 0");
            let f2 = jump.decode_frame_premultiplied(&shared, 2).unwrap();
            assert_eq!(f2.pixels, expected[2].pixels, "{label} skip 1 -> 2");
            let f3_again = jump.decode_frame_premultiplied(&shared, 3).unwrap();
            assert_eq!(
                f3_again.pixels, expected[3].pixels,
                "{label} sequential 2 -> 3"
            );

            // Skipping past EOF returns None and leaves AnimState recoverable.
            assert!(
                jump.decode_frame_premultiplied(&shared, 5).is_none(),
                "{label} eof"
            );
            let recovered = jump.decode_frame_premultiplied(&shared, 1).unwrap();
            assert_eq!(
                recovered.pixels, expected[1].pixels,
                "{label} recover after eof"
            );
        }

        // WebP and AVIF 2-frame animations: direct jump to frame 1 via skip_frame().
        for (label, bytes) in [("webp", ANIM_WEBP_RED_BLUE), ("avif", ANIM_AVIF_RED_BLUE)] {
            let shared: Arc<dyn AsRef<[u8]> + Send + Sync> = Arc::new(bytes.to_vec());
            let mut seq = AnimState::default();
            let seq0 = seq.decode_frame_premultiplied(&shared, 0).unwrap();
            let seq1 = seq.decode_frame_premultiplied(&shared, 1).unwrap();

            let mut jump = AnimState::default();
            let skip1 = jump.decode_frame_premultiplied(&shared, 1).unwrap();
            assert_eq!(skip1.size, seq1.size, "{label} skip->1 size");
            assert_eq!(skip1.pixels, seq1.pixels, "{label} skip->1 pixels");
            assert!(
                jump.decode_frame_premultiplied(&shared, 3).is_none(),
                "{label} eof"
            );
            let wrap0 = jump.decode_frame_premultiplied(&shared, 0).unwrap();
            assert_eq!(wrap0.pixels, seq0.pixels, "{label} wrap->0");
        }
    }
}
