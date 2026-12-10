//! WOFF File Format 1.0 decoder (`https://www.w3.org/TR/WOFF/`).

use flate2::read::ZlibDecoder;

use super::{
    Cursor, FontFaceSpec, MAX_WEB_FONT_OUTPUT_BYTES, MAX_WEB_FONT_TABLES, WebFontError,
    assemble_sfnt_or_ttc, check_zero_padding, is_single_sfnt_flavor, pad4, read_bounded,
    validate_optional_blocks,
};

const WOFF1_HEADER_SIZE: usize = 44;
const WOFF1_ENTRY_SIZE: usize = 20;

struct DirEntry {
    tag: [u8; 4],
    offset: usize,
    comp_length: usize,
    orig_length: usize,
}

pub(super) fn decode(input: &[u8]) -> Result<Vec<u8>, WebFontError> {
    let mut cursor = Cursor::new(input);
    let _sig = cursor.read_array::<4>(WebFontError::InvalidHeader)?;
    let flavor = cursor.read_array::<4>(WebFontError::InvalidHeader)?;
    if !is_single_sfnt_flavor(flavor) {
        return Err(WebFontError::InvalidHeader);
    }
    let declared_length = usize::try_from(cursor.read_be_u32(WebFontError::InvalidHeader)?)
        .map_err(|_| WebFontError::TooLarge)?;
    if declared_length != input.len() {
        return Err(WebFontError::InvalidHeader);
    }
    let num_tables = usize::from(cursor.read_be_u16(WebFontError::InvalidHeader)?);
    if num_tables == 0 {
        return Err(WebFontError::InvalidDirectory);
    }
    if num_tables > MAX_WEB_FONT_TABLES {
        return Err(WebFontError::TooLarge);
    }
    let reserved = cursor.read_be_u16(WebFontError::InvalidHeader)?;
    if reserved != 0 {
        return Err(WebFontError::InvalidHeader);
    }
    let declared_sfnt_size = usize::try_from(cursor.read_be_u32(WebFontError::InvalidHeader)?)
        .map_err(|_| WebFontError::TooLarge)?;
    let _major_version = cursor.read_be_u16(WebFontError::InvalidHeader)?;
    let _minor_version = cursor.read_be_u16(WebFontError::InvalidHeader)?;
    let meta_offset = cursor.read_be_u32(WebFontError::InvalidHeader)?;
    let meta_length = cursor.read_be_u32(WebFontError::InvalidHeader)?;
    let meta_orig_length = cursor.read_be_u32(WebFontError::InvalidHeader)?;
    let priv_offset = cursor.read_be_u32(WebFontError::InvalidHeader)?;
    let priv_length = cursor.read_be_u32(WebFontError::InvalidHeader)?;

    let dir_bytes = num_tables
        .checked_mul(WOFF1_ENTRY_SIZE)
        .ok_or(WebFontError::InvalidDirectory)?;
    let dir_end = WOFF1_HEADER_SIZE
        .checked_add(dir_bytes)
        .ok_or(WebFontError::InvalidDirectory)?;
    if dir_end > input.len() {
        return Err(WebFontError::InvalidDirectory);
    }

    let sfnt_dir_bytes = num_tables.checked_mul(16).ok_or(WebFontError::TooLarge)?;
    let mut expected_sfnt_size = 12usize
        .checked_add(sfnt_dir_bytes)
        .ok_or(WebFontError::TooLarge)?;

    let mut entries = Vec::with_capacity(num_tables);
    let mut prev_tag: Option<[u8; 4]> = None;
    for _ in 0..num_tables {
        let tag = cursor.read_array::<4>(WebFontError::InvalidDirectory)?;
        if let Some(prev) = prev_tag
            && tag <= prev
        {
            return Err(WebFontError::InvalidDirectory);
        }
        prev_tag = Some(tag);
        let offset = usize::try_from(cursor.read_be_u32(WebFontError::InvalidDirectory)?)
            .map_err(|_| WebFontError::InvalidDirectory)?;
        let comp_length = usize::try_from(cursor.read_be_u32(WebFontError::InvalidDirectory)?)
            .map_err(|_| WebFontError::InvalidDirectory)?;
        let orig_length = usize::try_from(cursor.read_be_u32(WebFontError::InvalidDirectory)?)
            .map_err(|_| WebFontError::TooLarge)?;
        // Table checksums are recomputed on SFNT reassembly rather than
        // rejecting historic packaging drift.
        let _orig_checksum = cursor.read_be_u32(WebFontError::InvalidDirectory)?;
        if offset & 3 != 0 || comp_length > orig_length {
            return Err(WebFontError::InvalidDirectory);
        }
        let padded_orig = pad4(orig_length).ok_or(WebFontError::TooLarge)?;
        expected_sfnt_size = expected_sfnt_size
            .checked_add(padded_orig)
            .ok_or(WebFontError::TooLarge)?;
        if expected_sfnt_size > MAX_WEB_FONT_OUTPUT_BYTES {
            return Err(WebFontError::TooLarge);
        }
        entries.push(DirEntry {
            tag,
            offset,
            comp_length,
            orig_length,
        });
    }

    if declared_sfnt_size != expected_sfnt_size {
        return Err(WebFontError::InvalidHeader);
    }

    // Physical table blocks may be stored out of tag order, but must pack
    // contiguously on 4-byte boundaries with zero padding starting right after
    // the directory.
    let mut order: Vec<usize> = (0..entries.len()).collect();
    order.sort_by_key(|&idx| entries[idx].offset);
    let mut expected_offset = dir_end;
    let mut last_unpadded_end = dir_end;
    for (pos, &idx) in order.iter().enumerate() {
        let entry = &entries[idx];
        if entry.offset != expected_offset {
            return Err(WebFontError::InvalidDirectory);
        }
        let end = entry
            .offset
            .checked_add(entry.comp_length)
            .ok_or(WebFontError::InvalidDirectory)?;
        if end > input.len() {
            return Err(WebFontError::InvalidDirectory);
        }
        let aligned_end = pad4(end).ok_or(WebFontError::InvalidPadding)?;
        if pos.checked_add(1) != Some(order.len()) {
            check_zero_padding(input, end, aligned_end)?;
        }
        last_unpadded_end = end;
        expected_offset = aligned_end;
    }

    validate_optional_blocks(
        input,
        last_unpadded_end,
        meta_offset,
        meta_length,
        meta_orig_length,
        priv_offset,
        priv_length,
        true,
    )?;

    let mut tables = Vec::with_capacity(entries.len());
    for entry in &entries {
        let end = entry
            .offset
            .checked_add(entry.comp_length)
            .ok_or(WebFontError::InvalidDirectory)?;
        let raw = input
            .get(entry.offset..end)
            .ok_or(WebFontError::InvalidDirectory)?;
        let data = if entry.comp_length == entry.orig_length {
            raw.to_vec()
        } else {
            let mut decoder = ZlibDecoder::new(raw);
            let decoded = read_bounded(&mut decoder, entry.orig_length, entry.orig_length)?;
            if decoded.len() != entry.orig_length {
                return Err(WebFontError::DecompressionFailed);
            }
            decoded
        };
        tables.push((entry.tag, data));
    }

    let face = FontFaceSpec {
        flavor,
        table_indices: (0..tables.len()).collect(),
    };
    assemble_sfnt_or_ttc(None, &[face], &mut tables)
}
