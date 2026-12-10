//! Web font container decoding and structural validation
//! (`//third_party/blink/renderer/platform/fonts/web_font_decoder.cc`).
//!
//! Accepts raw SFNT (TTF/OTF), raw TrueType/OpenType Collections (TTC),
//! WOFF 1.0 (`wOFF`), and WOFF 2.0 (`wOF2`, including collections). All
//! decoding runs in pure safe Rust with bounded decompression streams so
//! untrusted font payloads stay isolated inside the sandboxed renderer without
//! trusting declared output sizes up front.

mod woff1;
mod woff2;

#[cfg(test)]
mod tests;

use std::fmt;
use std::io::Read;

use read_fonts::{FileRef, FontRef, TableProvider};

/// Maximum accepted raw web font payload size (32 MiB).
pub const MAX_WEB_FONT_INPUT_BYTES: usize = 32 * 1024 * 1024;

/// Maximum emitted SFNT/TTC byte size after decompression and reconstruction
/// (64 MiB).
pub const MAX_WEB_FONT_OUTPUT_BYTES: usize = 64 * 1024 * 1024;

/// Maximum number of tables permitted in a single font or container directory.
pub const MAX_WEB_FONT_TABLES: usize = 256;

/// Maximum number of faces permitted in a font collection (`ttcf`).
pub const MAX_WEB_FONT_COLLECTION_FACES: usize = 256;

pub(crate) const SFNT_TRUETYPE: [u8; 4] = [0x00, 0x01, 0x00, 0x00];
pub(crate) const SFNT_CFF: [u8; 4] = *b"OTTO";
pub(crate) const SFNT_APPLE_TRUETYPE: [u8; 4] = *b"true";
pub(crate) const TTC_SIGNATURE: [u8; 4] = *b"ttcf";
const WOFF1_SIGNATURE: [u8; 4] = *b"wOFF";
const WOFF2_SIGNATURE: [u8; 4] = *b"wOF2";

const TTC_VERSION_1: u32 = 0x0001_0000;
const TTC_VERSION_2: u32 = 0x0002_0000;
const SFNT_CHECKSUM_ADJUSTMENT_MAGIC: u32 = 0xB1B0_AFBA;

/// Initial capacity cap when streaming from a decompressor so a crafted header
/// hint cannot trigger a huge upfront allocation.
const INITIAL_DECOMPRESS_CAP: usize = 64 * 1024;

/// Container format detected for a decoded web font.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WebFontFormat {
    Sfnt,
    Collection,
    Woff1,
    Woff2,
}

/// Failure returned when decoding or validating an untrusted web font payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WebFontError {
    Empty,
    TooLarge,
    UnrecognizedSignature,
    InvalidHeader,
    InvalidDirectory,
    InvalidCollection,
    InvalidPadding,
    TrailingData,
    DecompressionFailed,
    InvalidTransform,
    InvalidSfnt,
}

impl fmt::Display for WebFontError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let message = match self {
            Self::Empty => "web font payload is empty",
            Self::TooLarge => "web font exceeds size, table, or face limit",
            Self::UnrecognizedSignature => "unrecognized web font signature",
            Self::InvalidHeader => "invalid web font container header",
            Self::InvalidDirectory => "invalid web font table directory",
            Self::InvalidCollection => "invalid font collection header or mapping",
            Self::InvalidPadding => "invalid or non-zero 4-byte container padding",
            Self::TrailingData => "unexpected trailing data in web font container",
            Self::DecompressionFailed => "web font decompression failed",
            Self::InvalidTransform => "invalid WOFF 2.0 table transform stream",
            Self::InvalidSfnt => "decoded font failed OpenType structural validation",
        };
        f.write_str(message)
    }
}

impl std::error::Error for WebFontError {}

/// Validated SFNT or TTC byte buffer ready to wrap in a font blob.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedWebFont {
    pub bytes: Vec<u8>,
    pub format: WebFontFormat,
    pub face_count: u32,
}

/// Decodes and validates a raw SFNT/TTC, WOFF 1.0, or WOFF 2.0 byte slice.
pub fn decode_web_font(input: &[u8]) -> Result<DecodedWebFont, WebFontError> {
    if input.is_empty() {
        return Err(WebFontError::Empty);
    }
    if input.len() > MAX_WEB_FONT_INPUT_BYTES {
        return Err(WebFontError::TooLarge);
    }
    let sig: [u8; 4] = input
        .get(..4)
        .and_then(|s| s.try_into().ok())
        .ok_or(WebFontError::UnrecognizedSignature)?;

    let (format, bytes, expect_collection) = match sig {
        SFNT_TRUETYPE | SFNT_CFF | SFNT_APPLE_TRUETYPE => {
            check_raw_sfnt_limits(input, 0)?;
            (WebFontFormat::Sfnt, input.to_vec(), false)
        }
        TTC_SIGNATURE => {
            check_raw_ttc_limits(input)?;
            (WebFontFormat::Collection, input.to_vec(), true)
        }
        WOFF1_SIGNATURE => (WebFontFormat::Woff1, woff1::decode(input)?, false),
        WOFF2_SIGNATURE => {
            let (bytes, is_collection) = woff2::decode(input)?;
            (WebFontFormat::Woff2, bytes, is_collection)
        }
        _ => return Err(WebFontError::UnrecognizedSignature),
    };

    let face_count = validate_sfnt(&bytes, expect_collection)?;
    Ok(DecodedWebFont {
        bytes,
        format,
        face_count,
    })
}

pub(crate) fn is_single_sfnt_flavor(flavor: [u8; 4]) -> bool {
    matches!(flavor, SFNT_TRUETYPE | SFNT_CFF | SFNT_APPLE_TRUETYPE)
}

pub(crate) fn is_valid_ttc_version(version: u32) -> Option<CollectionVersion> {
    match version {
        TTC_VERSION_1 => Some(CollectionVersion::V1),
        TTC_VERSION_2 => Some(CollectionVersion::V2),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CollectionVersion {
    V1,
    V2,
}

pub(crate) struct FontFaceSpec {
    pub(crate) flavor: [u8; 4],
    pub(crate) table_indices: Vec<usize>,
}

/// Bounds-checked big-endian reader over an untrusted byte slice.
pub(crate) struct Cursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    pub(crate) fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    pub(crate) fn pos(&self) -> usize {
        self.pos
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.pos == self.data.len()
    }

    pub(crate) fn read_bytes(
        &mut self,
        len: usize,
        err: WebFontError,
    ) -> Result<&'a [u8], WebFontError> {
        let end = self.pos.checked_add(len).ok_or(err)?;
        let slice = self.data.get(self.pos..end).ok_or(err)?;
        self.pos = end;
        Ok(slice)
    }

    pub(crate) fn read_array<const N: usize>(
        &mut self,
        err: WebFontError,
    ) -> Result<[u8; N], WebFontError> {
        let slice = self.read_bytes(N, err)?;
        slice.try_into().map_err(|_| err)
    }

    pub(crate) fn read_u8(&mut self, err: WebFontError) -> Result<u8, WebFontError> {
        Ok(self.read_array::<1>(err)?[0])
    }

    pub(crate) fn read_be_u16(&mut self, err: WebFontError) -> Result<u16, WebFontError> {
        Ok(u16::from_be_bytes(self.read_array::<2>(err)?))
    }

    pub(crate) fn read_be_i16(&mut self, err: WebFontError) -> Result<i16, WebFontError> {
        Ok(i16::from_be_bytes(self.read_array::<2>(err)?))
    }

    pub(crate) fn read_be_u32(&mut self, err: WebFontError) -> Result<u32, WebFontError> {
        Ok(u32::from_be_bytes(self.read_array::<4>(err)?))
    }
}

pub(crate) fn pad4(len: usize) -> Option<usize> {
    let rem = len & 3;
    if rem == 0 {
        Some(len)
    } else {
        len.checked_add(4usize.checked_sub(rem)?)
    }
}

pub(crate) fn check_zero_padding(
    data: &[u8],
    start: usize,
    end: usize,
) -> Result<(), WebFontError> {
    let pad = data.get(start..end).ok_or(WebFontError::InvalidPadding)?;
    if pad.iter().all(|&b| b == 0) {
        Ok(())
    } else {
        Err(WebFontError::InvalidPadding)
    }
}

/// Validates optional trailing metadata and private blocks shared by WOFF 1.0
/// and WOFF 2.0 containers.
///
/// `payload_end` is the unpadded end offset of the table data (WOFF 1.0) or
/// compressed stream (WOFF 2.0). When neither optional block is present, the
/// payload itself must be zero-padded to the end of `input` on a 4-byte
/// boundary.
#[expect(
    clippy::too_many_arguments,
    reason = "flat header fields from WOFF 1.0/2.0"
)]
pub(crate) fn validate_optional_blocks(
    input: &[u8],
    payload_end: usize,
    meta_offset: u32,
    meta_length: u32,
    meta_orig_length: u32,
    priv_offset: u32,
    priv_length: u32,
    allow_eof_meta_pad4: bool,
) -> Result<(), WebFontError> {
    let has_meta = if meta_offset == 0 {
        if meta_length != 0 || meta_orig_length != 0 {
            return Err(WebFontError::InvalidHeader);
        }
        false
    } else {
        if meta_length == 0 || meta_orig_length == 0 {
            return Err(WebFontError::InvalidHeader);
        }
        true
    };
    let has_priv = if priv_offset == 0 {
        if priv_length != 0 {
            return Err(WebFontError::InvalidHeader);
        }
        false
    } else {
        if priv_length == 0 {
            return Err(WebFontError::InvalidHeader);
        }
        true
    };

    let mut prev_end = payload_end;
    if has_meta {
        let aligned = pad4(prev_end).ok_or(WebFontError::InvalidHeader)?;
        let offset = usize::try_from(meta_offset).map_err(|_| WebFontError::InvalidHeader)?;
        let length = usize::try_from(meta_length).map_err(|_| WebFontError::InvalidHeader)?;
        if offset != aligned {
            return Err(WebFontError::InvalidHeader);
        }
        check_zero_padding(input, prev_end, aligned)?;
        prev_end = offset
            .checked_add(length)
            .ok_or(WebFontError::InvalidHeader)?;
        if prev_end > input.len() {
            return Err(WebFontError::InvalidHeader);
        }
    }
    if has_priv {
        let aligned = pad4(prev_end).ok_or(WebFontError::InvalidHeader)?;
        let offset = usize::try_from(priv_offset).map_err(|_| WebFontError::InvalidHeader)?;
        let length = usize::try_from(priv_length).map_err(|_| WebFontError::InvalidHeader)?;
        if offset != aligned {
            return Err(WebFontError::InvalidHeader);
        }
        check_zero_padding(input, prev_end, aligned)?;
        prev_end = offset
            .checked_add(length)
            .ok_or(WebFontError::InvalidHeader)?;
        if prev_end != input.len() {
            return Err(WebFontError::TrailingData);
        }
        return Ok(());
    }
    if has_meta {
        if prev_end == input.len() {
            return Ok(());
        }
        // WOFF 1.0 section 6 states a trailing metadata block SHOULD omit final
        // padding (not MUST), so real-world encoders sometimes emit 1-3 null bytes.
        if allow_eof_meta_pad4 && pad4(prev_end) == Some(input.len()) {
            return check_zero_padding(input, prev_end, input.len());
        }
        return Err(WebFontError::TrailingData);
    }
    let aligned = pad4(prev_end).ok_or(WebFontError::InvalidPadding)?;
    if aligned != input.len() {
        return Err(WebFontError::TrailingData);
    }
    check_zero_padding(input, prev_end, aligned)
}

/// Reads from `reader` up to `limit` bytes, failing with
/// [`WebFontError::TooLarge`] immediately if a byte beyond `limit` is yielded.
pub(crate) fn read_bounded<R: Read>(
    reader: R,
    limit: usize,
    size_hint: usize,
) -> Result<Vec<u8>, WebFontError> {
    let cap = u64::try_from(limit)
        .ok()
        .and_then(|v| v.checked_add(1))
        .ok_or(WebFontError::TooLarge)?;
    let mut out = Vec::with_capacity(size_hint.min(limit).min(INITIAL_DECOMPRESS_CAP));
    reader
        .take(cap)
        .read_to_end(&mut out)
        .map_err(|_| WebFontError::DecompressionFailed)?;
    if out.len() > limit {
        return Err(WebFontError::TooLarge);
    }
    Ok(out)
}

fn sfnt_checksum(data: &[u8]) -> u32 {
    let mut sum = 0u32;
    let (chunks, rem) = data.as_chunks::<4>();
    for &chunk in chunks {
        sum = sum.wrapping_add(u32::from_be_bytes(chunk));
    }
    if !rem.is_empty() {
        let mut tail = [0u8; 4];
        for (dst, &src) in tail.iter_mut().zip(rem) {
            *dst = src;
        }
        sum = sum.wrapping_add(u32::from_be_bytes(tail));
    }
    sum
}

fn search_range_params(num_tables: u16) -> (u16, u16, u16) {
    let Some(bits) = u16::BITS
        .checked_sub(num_tables.leading_zeros())
        .and_then(|b| b.checked_sub(1))
    else {
        return (0, 0, 0);
    };
    let entry_selector = u16::try_from(bits).unwrap_or(0);
    let max_pow2 = 1u16.wrapping_shl(bits);
    let search_range = max_pow2.wrapping_mul(16);
    let range_shift = num_tables.wrapping_mul(16).wrapping_sub(search_range);
    (search_range, entry_selector, range_shift)
}

/// Reassembles a single SFNT font or a TTC font collection from deduplicated
/// physical table payloads, sorting each face's table directory ascending by
/// tag and recomputing every table checksum and `head.checkSumAdjustment`.
pub(crate) fn assemble_sfnt_or_ttc(
    collection: Option<CollectionVersion>,
    faces: &[FontFaceSpec],
    tables: &mut [([u8; 4], Vec<u8>)],
) -> Result<Vec<u8>, WebFontError> {
    if faces.is_empty() || faces.len() > MAX_WEB_FONT_COLLECTION_FACES {
        return Err(WebFontError::InvalidCollection);
    }

    let mut referenced = vec![false; tables.len()];
    let mut sorted_faces: Vec<([u8; 4], Vec<usize>)> = Vec::with_capacity(faces.len());
    for face in faces {
        if !is_single_sfnt_flavor(face.flavor) {
            return Err(WebFontError::InvalidHeader);
        }
        if face.table_indices.is_empty() || face.table_indices.len() > MAX_WEB_FONT_TABLES {
            return Err(WebFontError::InvalidDirectory);
        }
        let mut indices = face.table_indices.clone();
        for &idx in &indices {
            let slot = referenced
                .get_mut(idx)
                .ok_or(WebFontError::InvalidCollection)?;
            *slot = true;
        }
        indices.sort_by_key(|&idx| tables[idx].0);
        for pair in indices.windows(2) {
            if tables[pair[0]].0 == tables[pair[1]].0 {
                return Err(WebFontError::InvalidDirectory);
            }
        }
        sorted_faces.push((face.flavor, indices));
    }
    if !referenced.iter().all(|&used| used) {
        return Err(WebFontError::InvalidCollection);
    }

    let mut cursor: usize = match collection {
        None => 0,
        Some(ver) => {
            let offsets_bytes = faces.len().checked_mul(4).ok_or(WebFontError::TooLarge)?;
            let dsig_bytes = match ver {
                CollectionVersion::V1 => 0usize,
                CollectionVersion::V2 => 12usize,
            };
            12usize
                .checked_add(offsets_bytes)
                .and_then(|v| v.checked_add(dsig_bytes))
                .ok_or(WebFontError::TooLarge)?
        }
    };

    let mut face_offsets = Vec::with_capacity(sorted_faces.len());
    for (_, indices) in &sorted_faces {
        face_offsets.push(u32::try_from(cursor).map_err(|_| WebFontError::TooLarge)?);
        let dir_bytes = indices
            .len()
            .checked_mul(16)
            .ok_or(WebFontError::TooLarge)?;
        cursor = cursor
            .checked_add(12)
            .and_then(|v| v.checked_add(dir_bytes))
            .ok_or(WebFontError::TooLarge)?;
    }

    let mut table_offsets = vec![0u32; tables.len()];
    let mut table_checksums = vec![0u32; tables.len()];
    let mut head_offsets = Vec::new();
    for (idx, (tag, data)) in tables.iter_mut().enumerate() {
        if !referenced[idx] {
            continue;
        }
        if tag == b"head"
            && let Some(adj) = data.get_mut(8..12)
        {
            adj.fill(0);
            head_offsets.push(cursor);
        }
        table_offsets[idx] = u32::try_from(cursor).map_err(|_| WebFontError::TooLarge)?;
        table_checksums[idx] = sfnt_checksum(data);
        let padded = pad4(data.len()).ok_or(WebFontError::TooLarge)?;
        cursor = cursor.checked_add(padded).ok_or(WebFontError::TooLarge)?;
        if cursor > MAX_WEB_FONT_OUTPUT_BYTES {
            return Err(WebFontError::TooLarge);
        }
    }

    let mut out = Vec::with_capacity(cursor);
    if let Some(ver) = collection {
        out.extend_from_slice(&TTC_SIGNATURE);
        let version_bits = match ver {
            CollectionVersion::V1 => TTC_VERSION_1,
            CollectionVersion::V2 => TTC_VERSION_2,
        };
        out.extend_from_slice(&version_bits.to_be_bytes());
        let num_fonts = u32::try_from(faces.len()).map_err(|_| WebFontError::TooLarge)?;
        out.extend_from_slice(&num_fonts.to_be_bytes());
        for offset in face_offsets {
            out.extend_from_slice(&offset.to_be_bytes());
        }
        if ver == CollectionVersion::V2 {
            // WOFF 2.0 omits DSIG tables, so the v2 collection DSIG fields stay zero.
            out.extend_from_slice(&[0u8; 12]);
        }
    }

    for (flavor, indices) in &sorted_faces {
        let num_tables =
            u16::try_from(indices.len()).map_err(|_| WebFontError::InvalidDirectory)?;
        let (search_range, entry_selector, range_shift) = search_range_params(num_tables);
        out.extend_from_slice(flavor);
        out.extend_from_slice(&num_tables.to_be_bytes());
        out.extend_from_slice(&search_range.to_be_bytes());
        out.extend_from_slice(&entry_selector.to_be_bytes());
        out.extend_from_slice(&range_shift.to_be_bytes());
        for &idx in indices {
            let length = u32::try_from(tables[idx].1.len()).map_err(|_| WebFontError::TooLarge)?;
            out.extend_from_slice(&tables[idx].0);
            out.extend_from_slice(&table_checksums[idx].to_be_bytes());
            out.extend_from_slice(&table_offsets[idx].to_be_bytes());
            out.extend_from_slice(&length.to_be_bytes());
        }
    }

    for (idx, (_, data)) in tables.iter().enumerate() {
        if !referenced[idx] {
            continue;
        }
        out.extend_from_slice(data);
        let rem = data.len() & 3;
        if rem != 0 {
            let pad_len = 4usize.wrapping_sub(rem);
            out.extend_from_slice(&[0u8; 4][..pad_len]);
        }
    }

    let adjustment = SFNT_CHECKSUM_ADJUSTMENT_MAGIC.wrapping_sub(sfnt_checksum(&out));
    for head_offset in head_offsets {
        let adj_start = head_offset
            .checked_add(8)
            .ok_or(WebFontError::InvalidSfnt)?;
        let adj_end = adj_start.checked_add(4).ok_or(WebFontError::InvalidSfnt)?;
        let slot = out
            .get_mut(adj_start..adj_end)
            .ok_or(WebFontError::InvalidSfnt)?;
        slot.copy_from_slice(&adjustment.to_be_bytes());
    }

    Ok(out)
}

fn check_raw_sfnt_limits(bytes: &[u8], offset: usize) -> Result<(), WebFontError> {
    let slice = bytes.get(offset..).ok_or(WebFontError::InvalidSfnt)?;
    let mut cursor = Cursor::new(slice);
    let flavor = cursor.read_array::<4>(WebFontError::InvalidSfnt)?;
    if !is_single_sfnt_flavor(flavor) {
        return Err(WebFontError::InvalidSfnt);
    }
    let num_tables = usize::from(cursor.read_be_u16(WebFontError::InvalidSfnt)?);
    if num_tables == 0 {
        return Err(WebFontError::InvalidDirectory);
    }
    if num_tables > MAX_WEB_FONT_TABLES {
        return Err(WebFontError::TooLarge);
    }
    Ok(())
}

fn check_raw_ttc_limits(bytes: &[u8]) -> Result<(), WebFontError> {
    let mut cursor = Cursor::new(bytes);
    let _sig = cursor.read_array::<4>(WebFontError::InvalidCollection)?;
    let version = cursor.read_be_u32(WebFontError::InvalidCollection)?;
    if is_valid_ttc_version(version).is_none() {
        return Err(WebFontError::InvalidCollection);
    }
    let num_fonts = usize::try_from(cursor.read_be_u32(WebFontError::InvalidCollection)?)
        .map_err(|_| WebFontError::TooLarge)?;
    if num_fonts == 0 {
        return Err(WebFontError::InvalidCollection);
    }
    if num_fonts > MAX_WEB_FONT_COLLECTION_FACES {
        return Err(WebFontError::TooLarge);
    }
    for _ in 0..num_fonts {
        let offset = usize::try_from(cursor.read_be_u32(WebFontError::InvalidCollection)?)
            .map_err(|_| WebFontError::InvalidCollection)?;
        check_raw_sfnt_limits(bytes, offset)?;
    }
    Ok(())
}

fn validate_face(font: &FontRef<'_>) -> Result<(), WebFontError> {
    let head = font.head().map_err(|_| WebFontError::InvalidSfnt)?;
    if head.units_per_em() == 0 {
        return Err(WebFontError::InvalidSfnt);
    }
    let _ = font.maxp().map_err(|_| WebFontError::InvalidSfnt)?;
    let _ = font.cmap().map_err(|_| WebFontError::InvalidSfnt)?;
    Ok(())
}

fn validate_sfnt(bytes: &[u8], expect_collection: bool) -> Result<u32, WebFontError> {
    match FileRef::new(bytes).map_err(|_| WebFontError::InvalidSfnt)? {
        FileRef::Font(font) => {
            if expect_collection {
                return Err(WebFontError::InvalidCollection);
            }
            validate_face(&font)?;
            Ok(1)
        }
        FileRef::Collection(ttc) => {
            if !expect_collection {
                return Err(WebFontError::InvalidSfnt);
            }
            let count = ttc.len();
            let count_usize = usize::try_from(count).map_err(|_| WebFontError::TooLarge)?;
            if count_usize == 0 || count_usize > MAX_WEB_FONT_COLLECTION_FACES {
                return Err(WebFontError::InvalidCollection);
            }
            for index in 0..count {
                let font = ttc.get(index).map_err(|_| WebFontError::InvalidSfnt)?;
                validate_face(&font)?;
            }
            Ok(count)
        }
    }
}
