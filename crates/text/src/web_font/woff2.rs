//! WOFF File Format 2.0 decoder (`https://www.w3.org/TR/WOFF2/`), supporting
//! both single SFNT fonts and TTC v1/v2 font collections.

use brotli_decompressor::Decompressor;

use super::{
    CollectionVersion, Cursor, FontFaceSpec, MAX_WEB_FONT_COLLECTION_FACES,
    MAX_WEB_FONT_OUTPUT_BYTES, MAX_WEB_FONT_TABLES, TTC_SIGNATURE, WebFontError,
    assemble_sfnt_or_ttc, is_single_sfnt_flavor, is_valid_ttc_version, read_bounded,
    validate_optional_blocks,
};

const BROTLI_BUFFER_SIZE: usize = 4096;
const WORD_CODE: u8 = 253;
const ONE_MORE_BYTE_CODE2: u8 = 254;
const ONE_MORE_BYTE_CODE1: u8 = 255;
const LOWEST_UCODE: u16 = 253;

const GLYF_OPTION_OVERLAP_SIMPLE_BITMAP: u16 = 0x0001;

// OpenType simple glyph outline flags.
const ON_CURVE_POINT: u8 = 0x01;
const X_SHORT_VECTOR: u8 = 0x02;
const Y_SHORT_VECTOR: u8 = 0x04;
const X_IS_SAME_OR_POSITIVE_X_SHORT_VECTOR: u8 = 0x10;
const Y_IS_SAME_OR_POSITIVE_Y_SHORT_VECTOR: u8 = 0x20;
pub(super) const OVERLAP_SIMPLE: u8 = 0x40;

// OpenType composite glyph component flags.
pub(super) const ARG_1_AND_2_ARE_WORDS: u16 = 0x0001;
pub(super) const WE_HAVE_A_SCALE: u16 = 0x0008;
pub(super) const MORE_COMPONENTS: u16 = 0x0020;
const WE_HAVE_AN_X_AND_Y_SCALE: u16 = 0x0040;
pub(super) const WE_HAVE_A_TWO_BY_TWO: u16 = 0x0080;
pub(super) const WE_HAVE_INSTRUCTIONS: u16 = 0x0100;

/// Known table tags table (WOFF 2.0 section 5.1, indices 0..=62).
pub(super) const KNOWN_TAGS: [[u8; 4]; 63] = [
    *b"cmap", *b"head", *b"hhea", *b"hmtx", *b"maxp", *b"name", *b"OS/2", *b"post", *b"cvt ",
    *b"fpgm", *b"glyf", *b"loca", *b"prep", *b"CFF ", *b"VORG", *b"EBDT", *b"EBLC", *b"gasp",
    *b"hdmx", *b"kern", *b"LTSH", *b"PCLT", *b"VDMX", *b"vhea", *b"vmtx", *b"BASE", *b"GDEF",
    *b"GPOS", *b"GSUB", *b"EBSC", *b"JSTF", *b"MATH", *b"CBDT", *b"CBLC", *b"COLR", *b"CPAL",
    *b"SVG ", *b"sbix", *b"acnt", *b"avar", *b"bdat", *b"bloc", *b"bsln", *b"cvar", *b"fdsc",
    *b"feat", *b"fmtx", *b"fvar", *b"gvar", *b"hsty", *b"just", *b"lcar", *b"mort", *b"morx",
    *b"opbd", *b"prop", *b"trak", *b"Zapf", *b"Silf", *b"Glat", *b"Gloc", *b"Feat", *b"Sill",
];

struct TableEntry {
    tag: [u8; 4],
    orig_length: usize,
    stream_length: usize,
    transformed: bool,
}

struct ReconstructedGlyf {
    loca_index: usize,
    num_glyphs: u16,
    index_format: u16,
    x_mins: Vec<i16>,
}

pub(super) struct SimplePoint {
    pub(super) on_curve: bool,
    pub(super) dx: i16,
    pub(super) dy: i16,
}

pub(super) fn decode(input: &[u8]) -> Result<(Vec<u8>, bool), WebFontError> {
    let mut cursor = Cursor::new(input);
    let _sig = cursor.read_array::<4>(WebFontError::InvalidHeader)?;
    let flavor = cursor.read_array::<4>(WebFontError::InvalidHeader)?;
    let is_collection = flavor == TTC_SIGNATURE;
    if !is_collection && !is_single_sfnt_flavor(flavor) {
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
    // Informational hint only; never allocated directly without clamping.
    let total_sfnt_hint = usize::try_from(cursor.read_be_u32(WebFontError::InvalidHeader)?)
        .unwrap_or(MAX_WEB_FONT_OUTPUT_BYTES);
    let total_compressed_size = usize::try_from(cursor.read_be_u32(WebFontError::InvalidHeader)?)
        .map_err(|_| WebFontError::TooLarge)?;
    if total_compressed_size == 0 {
        return Err(WebFontError::InvalidHeader);
    }
    let _major_version = cursor.read_be_u16(WebFontError::InvalidHeader)?;
    let _minor_version = cursor.read_be_u16(WebFontError::InvalidHeader)?;
    let meta_offset = cursor.read_be_u32(WebFontError::InvalidHeader)?;
    let meta_length = cursor.read_be_u32(WebFontError::InvalidHeader)?;
    let meta_orig_length = cursor.read_be_u32(WebFontError::InvalidHeader)?;
    let priv_offset = cursor.read_be_u32(WebFontError::InvalidHeader)?;
    let priv_length = cursor.read_be_u32(WebFontError::InvalidHeader)?;

    let mut entries = Vec::with_capacity(num_tables);
    let mut expected_uncompressed = 0usize;
    for _ in 0..num_tables {
        let flags = cursor.read_u8(WebFontError::InvalidDirectory)?;
        let tag_index = usize::from(flags & 0x3F);
        let tag = if let Some(&known) = KNOWN_TAGS.get(tag_index) {
            known
        } else {
            cursor.read_array::<4>(WebFontError::InvalidDirectory)?
        };
        let xform_version = (flags >> 6) & 0x03;
        let transformed = match &tag {
            b"glyf" | b"loca" => match xform_version {
                0 => true,
                3 => false,
                _ => return Err(WebFontError::InvalidTransform),
            },
            b"hmtx" => match xform_version {
                0 => false,
                1 => true,
                _ => return Err(WebFontError::InvalidTransform),
            },
            _ => {
                if xform_version != 0 {
                    return Err(WebFontError::InvalidTransform);
                }
                false
            }
        };
        let orig_length =
            usize::try_from(read_uint_base128(&mut cursor)?).map_err(|_| WebFontError::TooLarge)?;
        if orig_length > MAX_WEB_FONT_OUTPUT_BYTES {
            return Err(WebFontError::TooLarge);
        }
        let stream_length = if transformed {
            let len = usize::try_from(read_uint_base128(&mut cursor)?)
                .map_err(|_| WebFontError::TooLarge)?;
            if &tag == b"loca" && len != 0 {
                return Err(WebFontError::InvalidTransform);
            }
            len
        } else {
            orig_length
        };
        expected_uncompressed = expected_uncompressed
            .checked_add(stream_length)
            .ok_or(WebFontError::TooLarge)?;
        if expected_uncompressed > MAX_WEB_FONT_OUTPUT_BYTES {
            return Err(WebFontError::TooLarge);
        }
        entries.push(TableEntry {
            tag,
            orig_length,
            stream_length,
            transformed,
        });
    }

    let (collection_version, faces) = if is_collection {
        read_collection_header(&mut cursor, &entries)?
    } else {
        (
            None,
            vec![FontFaceSpec {
                flavor,
                table_indices: (0..entries.len()).collect(),
            }],
        )
    };

    let comp_start = cursor.pos();
    let comp_end = comp_start
        .checked_add(total_compressed_size)
        .ok_or(WebFontError::InvalidHeader)?;
    if comp_end > input.len() {
        return Err(WebFontError::InvalidHeader);
    }
    validate_optional_blocks(
        input,
        comp_end,
        meta_offset,
        meta_length,
        meta_orig_length,
        priv_offset,
        priv_length,
        false,
    )?;

    let compressed = input
        .get(comp_start..comp_end)
        .ok_or(WebFontError::InvalidHeader)?;
    let mut decompressor = Decompressor::new(compressed, BROTLI_BUFFER_SIZE);
    let uncompressed = read_bounded(
        &mut decompressor,
        expected_uncompressed,
        expected_uncompressed.min(total_sfnt_hint),
    )?;
    if uncompressed.len() != expected_uncompressed {
        return Err(WebFontError::DecompressionFailed);
    }

    let mut raw_slices = Vec::with_capacity(entries.len());
    let mut stream = Cursor::new(&uncompressed);
    for entry in &entries {
        let slice = stream.read_bytes(entry.stream_length, WebFontError::DecompressionFailed)?;
        raw_slices.push(slice);
    }

    let mut output_tables: Vec<([u8; 4], Vec<u8>)> = entries
        .iter()
        .zip(&raw_slices)
        .map(|(entry, slice)| {
            if entry.transformed {
                (entry.tag, Vec::new())
            } else {
                (entry.tag, slice.to_vec())
            }
        })
        .collect();

    let mut glyf_results: Vec<Option<ReconstructedGlyf>> =
        (0..entries.len()).map(|_| None).collect();
    let mut loca_owners: Vec<Option<usize>> = vec![None; entries.len()];
    let mut hmtx_owners: Vec<Option<usize>> = vec![None; entries.len()];

    let mut output_budget = 0usize;
    for (entry, (_, data)) in entries.iter().zip(&output_tables) {
        if !entry.transformed {
            output_budget = output_budget
                .checked_add(data.len())
                .ok_or(WebFontError::TooLarge)?;
        }
    }

    for face in &faces {
        let glyf_idx = find_face_table(face, &entries, b"glyf")?;
        let loca_idx = find_face_table(face, &entries, b"loca")?;
        let hmtx_idx = find_face_table(face, &entries, b"hmtx")?;

        let face_glyf_xform = match (glyf_idx, loca_idx) {
            (Some(g), Some(l)) => {
                if entries[g].transformed != entries[l].transformed {
                    return Err(WebFontError::InvalidTransform);
                }
                if entries[g].transformed {
                    let maxp_idx = find_face_table(face, &entries, b"maxp")?
                        .ok_or(WebFontError::InvalidTransform)?;
                    let head_idx = find_face_table(face, &entries, b"head")?
                        .ok_or(WebFontError::InvalidTransform)?;
                    let num_glyphs = read_maxp_num_glyphs(&output_tables[maxp_idx].1)?;
                    let index_format = read_head_index_to_loc_format(&output_tables[head_idx].1)?;
                    if let Some(prev_glyf) = loca_owners[l]
                        && prev_glyf != g
                    {
                        return Err(WebFontError::InvalidCollection);
                    }
                    if let Some(existing) = &glyf_results[g] {
                        if existing.loca_index != l
                            || existing.num_glyphs != num_glyphs
                            || existing.index_format != index_format
                        {
                            return Err(WebFontError::InvalidCollection);
                        }
                    } else {
                        let remaining = MAX_WEB_FONT_OUTPUT_BYTES
                            .checked_sub(output_budget)
                            .ok_or(WebFontError::TooLarge)?;
                        let (glyf_bytes, loca_bytes, x_mins) = reconstruct_glyf_and_loca(
                            raw_slices[g],
                            num_glyphs,
                            index_format,
                            entries[l].orig_length,
                            remaining,
                        )?;
                        output_budget = output_budget
                            .checked_add(glyf_bytes.len())
                            .and_then(|v| v.checked_add(loca_bytes.len()))
                            .ok_or(WebFontError::TooLarge)?;
                        output_tables[g].1 = glyf_bytes;
                        output_tables[l].1 = loca_bytes;
                        loca_owners[l] = Some(g);
                        glyf_results[g] = Some(ReconstructedGlyf {
                            loca_index: l,
                            num_glyphs,
                            index_format,
                            x_mins,
                        });
                    }
                    Some(g)
                } else {
                    None
                }
            }
            (Some(_), None) | (None, Some(_)) => return Err(WebFontError::InvalidTransform),
            (None, None) => None,
        };

        if let Some(h) = hmtx_idx
            && entries[h].transformed
        {
            let g = face_glyf_xform.ok_or(WebFontError::InvalidTransform)?;
            let hhea_idx =
                find_face_table(face, &entries, b"hhea")?.ok_or(WebFontError::InvalidTransform)?;
            let num_h_metrics = read_hhea_num_metrics(&output_tables[hhea_idx].1)?;
            if let Some(prev_glyf) = hmtx_owners[h] {
                if prev_glyf != g {
                    return Err(WebFontError::InvalidCollection);
                }
                let expected_len = expected_hmtx_len(
                    glyf_results[g]
                        .as_ref()
                        .ok_or(WebFontError::InvalidTransform)?
                        .num_glyphs,
                    num_h_metrics,
                )?;
                if output_tables[h].1.len() != expected_len {
                    return Err(WebFontError::InvalidCollection);
                }
            } else {
                let x_mins = &glyf_results[g]
                    .as_ref()
                    .ok_or(WebFontError::InvalidTransform)?
                    .x_mins;
                let hmtx_bytes = reconstruct_hmtx(raw_slices[h], x_mins, num_h_metrics)?;
                output_budget = output_budget
                    .checked_add(hmtx_bytes.len())
                    .ok_or(WebFontError::TooLarge)?;
                if output_budget > MAX_WEB_FONT_OUTPUT_BYTES {
                    return Err(WebFontError::TooLarge);
                }
                output_tables[h].1 = hmtx_bytes;
                hmtx_owners[h] = Some(g);
            }
        }
    }

    let bytes = assemble_sfnt_or_ttc(collection_version, &faces, &mut output_tables)?;
    Ok((bytes, is_collection))
}

fn read_collection_header(
    cursor: &mut Cursor<'_>,
    entries: &[TableEntry],
) -> Result<(Option<CollectionVersion>, Vec<FontFaceSpec>), WebFontError> {
    let version = cursor.read_be_u32(WebFontError::InvalidCollection)?;
    let collection_version =
        is_valid_ttc_version(version).ok_or(WebFontError::InvalidCollection)?;
    let num_fonts = usize::from(read_255_uint16(cursor, WebFontError::InvalidCollection)?);
    if num_fonts == 0 {
        return Err(WebFontError::InvalidCollection);
    }
    if num_fonts > MAX_WEB_FONT_COLLECTION_FACES {
        return Err(WebFontError::TooLarge);
    }
    let mut faces = Vec::with_capacity(num_fonts);
    for _ in 0..num_fonts {
        let num_tables = usize::from(read_255_uint16(cursor, WebFontError::InvalidCollection)?);
        if num_tables == 0 {
            return Err(WebFontError::InvalidCollection);
        }
        if num_tables > MAX_WEB_FONT_TABLES {
            return Err(WebFontError::TooLarge);
        }
        let flavor = cursor.read_array::<4>(WebFontError::InvalidCollection)?;
        if !is_single_sfnt_flavor(flavor) {
            return Err(WebFontError::InvalidCollection);
        }
        let mut seen = vec![false; entries.len()];
        let mut table_indices = Vec::with_capacity(num_tables);
        for _ in 0..num_tables {
            let idx = usize::from(read_255_uint16(cursor, WebFontError::InvalidCollection)?);
            let slot = seen.get_mut(idx).ok_or(WebFontError::InvalidCollection)?;
            if *slot {
                return Err(WebFontError::InvalidCollection);
            }
            *slot = true;
            table_indices.push(idx);
        }
        faces.push(FontFaceSpec {
            flavor,
            table_indices,
        });
    }
    Ok((Some(collection_version), faces))
}

fn find_face_table(
    face: &FontFaceSpec,
    entries: &[TableEntry],
    tag: &[u8; 4],
) -> Result<Option<usize>, WebFontError> {
    let mut found = None;
    for &idx in &face.table_indices {
        if &entries[idx].tag == tag {
            if found.is_some() {
                return Err(WebFontError::InvalidDirectory);
            }
            found = Some(idx);
        }
    }
    Ok(found)
}

pub(super) fn read_255_uint16(
    cursor: &mut Cursor<'_>,
    err: WebFontError,
) -> Result<u16, WebFontError> {
    let code = cursor.read_u8(err)?;
    match code {
        WORD_CODE => cursor.read_be_u16(err),
        ONE_MORE_BYTE_CODE1 => {
            let value = u16::from(cursor.read_u8(err)?);
            value.checked_add(LOWEST_UCODE).ok_or(err)
        }
        ONE_MORE_BYTE_CODE2 => {
            let value = u16::from(cursor.read_u8(err)?);
            let base = LOWEST_UCODE.checked_mul(2).ok_or(err)?;
            value.checked_add(base).ok_or(err)
        }
        _ => Ok(u16::from(code)),
    }
}

pub(super) fn read_uint_base128(cursor: &mut Cursor<'_>) -> Result<u32, WebFontError> {
    let mut accum = 0u32;
    for i in 0..5 {
        let byte = cursor.read_u8(WebFontError::InvalidDirectory)?;
        // Leading zero continuation bytes are forbidden by WOFF 2.0 section 4.2.
        if i == 0 && byte == 0x80 {
            return Err(WebFontError::InvalidDirectory);
        }
        if accum & 0xFE00_0000 != 0 {
            return Err(WebFontError::InvalidDirectory);
        }
        accum = accum.wrapping_shl(7) | u32::from(byte & 0x7F);
        if byte & 0x80 == 0 {
            return Ok(accum);
        }
    }
    Err(WebFontError::InvalidDirectory)
}

fn read_maxp_num_glyphs(maxp: &[u8]) -> Result<u16, WebFontError> {
    let bytes: [u8; 2] = maxp
        .get(4..6)
        .and_then(|s| s.try_into().ok())
        .ok_or(WebFontError::InvalidTransform)?;
    Ok(u16::from_be_bytes(bytes))
}

fn read_head_index_to_loc_format(head: &[u8]) -> Result<u16, WebFontError> {
    let bytes: [u8; 2] = head
        .get(50..52)
        .and_then(|s| s.try_into().ok())
        .ok_or(WebFontError::InvalidTransform)?;
    let format = u16::from_be_bytes(bytes);
    if format > 1 {
        return Err(WebFontError::InvalidTransform);
    }
    Ok(format)
}

fn read_hhea_num_metrics(hhea: &[u8]) -> Result<u16, WebFontError> {
    let bytes: [u8; 2] = hhea
        .get(34..36)
        .and_then(|s| s.try_into().ok())
        .ok_or(WebFontError::InvalidTransform)?;
    Ok(u16::from_be_bytes(bytes))
}

type DecodedGlyf = (Vec<u8>, Vec<u8>, Vec<i16>);

fn reconstruct_glyf_and_loca(
    data: &[u8],
    expected_num_glyphs: u16,
    expected_index_format: u16,
    expected_loca_len: usize,
    output_limit: usize,
) -> Result<DecodedGlyf, WebFontError> {
    let err = WebFontError::InvalidTransform;
    let mut header = Cursor::new(data);
    let version = header.read_be_u16(err)?;
    let option_flags = header.read_be_u16(err)?;
    if version != 0 || option_flags & !GLYF_OPTION_OVERLAP_SIMPLE_BITMAP != 0 {
        return Err(err);
    }
    let has_overlap_bitmap = option_flags & GLYF_OPTION_OVERLAP_SIMPLE_BITMAP != 0;
    let num_glyphs = header.read_be_u16(err)?;
    let index_format = header.read_be_u16(err)?;
    if num_glyphs != expected_num_glyphs || index_format != expected_index_format {
        return Err(err);
    }
    let n_glyphs = usize::from(num_glyphs);
    let loca_entry_size = if index_format == 0 { 2usize } else { 4usize };
    let computed_loca_len = n_glyphs
        .checked_add(1)
        .and_then(|n| n.checked_mul(loca_entry_size))
        .ok_or(WebFontError::TooLarge)?;
    if computed_loca_len != expected_loca_len {
        return Err(err);
    }
    let glyf_limit = output_limit
        .checked_sub(computed_loca_len)
        .ok_or(WebFontError::TooLarge)?;

    let read_size = |c: &mut Cursor<'_>| -> Result<usize, WebFontError> {
        usize::try_from(c.read_be_u32(err)?).map_err(|_| WebFontError::TooLarge)
    };
    let n_contour_size = read_size(&mut header)?;
    let n_points_size = read_size(&mut header)?;
    let flag_size = read_size(&mut header)?;
    let glyph_size = read_size(&mut header)?;
    let composite_size = read_size(&mut header)?;
    let bbox_size = read_size(&mut header)?;
    let instruction_size = read_size(&mut header)?;

    let mut n_contour_stream = Cursor::new(header.read_bytes(n_contour_size, err)?);
    let mut n_points_stream = Cursor::new(header.read_bytes(n_points_size, err)?);
    let mut flag_stream = Cursor::new(header.read_bytes(flag_size, err)?);
    let mut glyph_stream = Cursor::new(header.read_bytes(glyph_size, err)?);
    let mut composite_stream = Cursor::new(header.read_bytes(composite_size, err)?);
    let mut bbox_stream = Cursor::new(header.read_bytes(bbox_size, err)?);
    let mut instruction_stream = Cursor::new(header.read_bytes(instruction_size, err)?);
    let overlap_bitmap = if has_overlap_bitmap {
        let len = n_glyphs.checked_add(7).ok_or(err)? >> 3;
        Some(header.read_bytes(len, err)?)
    } else {
        None
    };
    if !header.is_empty() {
        return Err(err);
    }

    let bbox_bitmap_len = (n_glyphs.checked_add(31).ok_or(err)? >> 5)
        .checked_shl(2)
        .ok_or(err)?;
    let bbox_bitmap = bbox_stream.read_bytes(bbox_bitmap_len, err)?;

    let mut glyf_out = Vec::new();
    let mut loca_out = Vec::with_capacity(computed_loca_len);
    let mut x_mins = Vec::with_capacity(n_glyphs);
    let mut end_pts = Vec::new();
    let mut points = Vec::new();

    for gid in 0..n_glyphs {
        push_loca_offset(&mut loca_out, glyf_out.len(), index_format)?;
        let n_contours = n_contour_stream.read_be_i16(err)?;
        let has_bbox = bitmap_bit(bbox_bitmap, gid)?;

        if n_contours == 0 {
            if has_bbox {
                return Err(err);
            }
            x_mins.push(0);
            continue;
        }

        if n_contours < 0 {
            if n_contours != -1 || !has_bbox {
                return Err(err);
            }
            let x_min = bbox_stream.read_be_i16(err)?;
            let y_min = bbox_stream.read_be_i16(err)?;
            let x_max = bbox_stream.read_be_i16(err)?;
            let y_max = bbox_stream.read_be_i16(err)?;
            let comp_start = composite_stream.pos();
            let have_instructions = scan_composite_components(&mut composite_stream)?;
            let comp_end = composite_stream.pos();
            let comp_bytes = composite_stream.data.get(comp_start..comp_end).ok_or(err)?;
            let instructions = if have_instructions {
                let len = usize::from(read_255_uint16(&mut glyph_stream, err)?);
                Some(instruction_stream.read_bytes(len, err)?)
            } else {
                None
            };
            glyf_out.extend_from_slice(&n_contours.to_be_bytes());
            glyf_out.extend_from_slice(&x_min.to_be_bytes());
            glyf_out.extend_from_slice(&y_min.to_be_bytes());
            glyf_out.extend_from_slice(&x_max.to_be_bytes());
            glyf_out.extend_from_slice(&y_max.to_be_bytes());
            glyf_out.extend_from_slice(comp_bytes);
            if let Some(inst) = instructions {
                let inst_len = u16::try_from(inst.len()).map_err(|_| err)?;
                glyf_out.extend_from_slice(&inst_len.to_be_bytes());
                glyf_out.extend_from_slice(inst);
            }
            pad_vec_to_4(&mut glyf_out);
            if glyf_out.len() > glyf_limit {
                return Err(WebFontError::TooLarge);
            }
            x_mins.push(x_min);
            continue;
        }

        let contour_count = usize::try_from(n_contours).map_err(|_| err)?;
        end_pts.clear();
        let mut total_points = 0u32;
        for _ in 0..contour_count {
            let count = u32::from(read_255_uint16(&mut n_points_stream, err)?);
            if count == 0 {
                return Err(err);
            }
            total_points = total_points.checked_add(count).ok_or(err)?;
            let end_pt = total_points
                .checked_sub(1)
                .and_then(|v| u16::try_from(v).ok())
                .ok_or(err)?;
            end_pts.push(end_pt);
        }

        points.clear();
        let mut cur_x = 0i32;
        let mut cur_y = 0i32;
        let mut min_x = i32::MAX;
        let mut min_y = i32::MAX;
        let mut max_x = i32::MIN;
        let mut max_y = i32::MIN;
        for _ in 0..total_points {
            let point = decode_triplet(&mut flag_stream, &mut glyph_stream)?;
            cur_x = cur_x.checked_add(i32::from(point.dx)).ok_or(err)?;
            cur_y = cur_y.checked_add(i32::from(point.dy)).ok_or(err)?;
            min_x = min_x.min(cur_x);
            min_y = min_y.min(cur_y);
            max_x = max_x.max(cur_x);
            max_y = max_y.max(cur_y);
            points.push(point);
        }

        let (x_min, y_min, x_max, y_max) = if has_bbox {
            (
                bbox_stream.read_be_i16(err)?,
                bbox_stream.read_be_i16(err)?,
                bbox_stream.read_be_i16(err)?,
                bbox_stream.read_be_i16(err)?,
            )
        } else {
            (
                i16::try_from(min_x).map_err(|_| err)?,
                i16::try_from(min_y).map_err(|_| err)?,
                i16::try_from(max_x).map_err(|_| err)?,
                i16::try_from(max_y).map_err(|_| err)?,
            )
        };

        let inst_len = read_255_uint16(&mut glyph_stream, err)?;
        let instructions = instruction_stream.read_bytes(usize::from(inst_len), err)?;
        let overlap_simple = match overlap_bitmap {
            Some(bitmap) => bitmap_bit(bitmap, gid)?,
            None => false,
        };

        glyf_out.extend_from_slice(&n_contours.to_be_bytes());
        glyf_out.extend_from_slice(&x_min.to_be_bytes());
        glyf_out.extend_from_slice(&y_min.to_be_bytes());
        glyf_out.extend_from_slice(&x_max.to_be_bytes());
        glyf_out.extend_from_slice(&y_max.to_be_bytes());
        for &end_pt in &end_pts {
            glyf_out.extend_from_slice(&end_pt.to_be_bytes());
        }
        glyf_out.extend_from_slice(&inst_len.to_be_bytes());
        glyf_out.extend_from_slice(instructions);
        write_simple_points(&mut glyf_out, &points, overlap_simple);
        pad_vec_to_4(&mut glyf_out);
        if glyf_out.len() > glyf_limit {
            return Err(WebFontError::TooLarge);
        }
        x_mins.push(x_min);
    }

    push_loca_offset(&mut loca_out, glyf_out.len(), index_format)?;
    if !n_contour_stream.is_empty()
        || !n_points_stream.is_empty()
        || !flag_stream.is_empty()
        || !glyph_stream.is_empty()
        || !composite_stream.is_empty()
        || !bbox_stream.is_empty()
        || !instruction_stream.is_empty()
    {
        return Err(err);
    }

    Ok((glyf_out, loca_out, x_mins))
}

fn bitmap_bit(bitmap: &[u8], index: usize) -> Result<bool, WebFontError> {
    let byte = *bitmap
        .get(index >> 3)
        .ok_or(WebFontError::InvalidTransform)?;
    let shift = 7usize.wrapping_sub(index & 7);
    Ok((byte & (1u8.wrapping_shl(u32::try_from(shift).unwrap_or(0)))) != 0)
}

fn scan_composite_components(cursor: &mut Cursor<'_>) -> Result<bool, WebFontError> {
    let err = WebFontError::InvalidTransform;
    let mut have_instructions = false;
    loop {
        let flags = cursor.read_be_u16(err)?;
        let _glyph_index = cursor.read_be_u16(err)?;
        let arg_bytes = if flags & ARG_1_AND_2_ARE_WORDS != 0 {
            4usize
        } else {
            2usize
        };
        let transform_bytes = if flags & WE_HAVE_A_SCALE != 0 {
            2usize
        } else if flags & WE_HAVE_AN_X_AND_Y_SCALE != 0 {
            4usize
        } else if flags & WE_HAVE_A_TWO_BY_TWO != 0 {
            8usize
        } else {
            0usize
        };
        let skip = arg_bytes.wrapping_add(transform_bytes);
        let _ = cursor.read_bytes(skip, err)?;
        if flags & WE_HAVE_INSTRUCTIONS != 0 {
            have_instructions = true;
        }
        if flags & MORE_COMPONENTS == 0 {
            return Ok(have_instructions);
        }
    }
}

fn with_sign(positive: bool, magnitude: i32) -> i32 {
    if positive {
        magnitude
    } else {
        magnitude.wrapping_neg()
    }
}

/// Decodes one coordinate delta triplet per WOFF 2.0 section 5.2.1 (Table 5).
pub(super) fn decode_triplet(
    flag_stream: &mut Cursor<'_>,
    glyph_stream: &mut Cursor<'_>,
) -> Result<SimplePoint, WebFontError> {
    let err = WebFontError::InvalidTransform;
    let flag = flag_stream.read_u8(err)?;
    let on_curve = flag & 0x80 == 0;
    let idx = flag & 0x7F;
    let (dx, dy) = if idx < 10 {
        let b0 = i32::from(glyph_stream.read_u8(err)?);
        let mag = (i32::from(idx & 0x0E) << 7).wrapping_add(b0);
        (0, with_sign(idx & 1 != 0, mag))
    } else if idx < 20 {
        let b0 = i32::from(glyph_stream.read_u8(err)?);
        let rel = idx.wrapping_sub(10);
        let mag = (i32::from(rel & 0x0E) << 7).wrapping_add(b0);
        (with_sign(idx & 1 != 0, mag), 0)
    } else if idx < 84 {
        let b0 = i32::from(glyph_stream.read_u8(err)?);
        let rel = i32::from(idx.wrapping_sub(20));
        let dx_mag = (rel & 0x30).wrapping_add(1).wrapping_add(b0 >> 4);
        let dy_mag = ((rel & 0x0C) << 2).wrapping_add(1).wrapping_add(b0 & 0x0F);
        (
            with_sign(rel & 1 != 0, dx_mag),
            with_sign(rel & 2 != 0, dy_mag),
        )
    } else if idx < 120 {
        let b0 = i32::from(glyph_stream.read_u8(err)?);
        let b1 = i32::from(glyph_stream.read_u8(err)?);
        let rel = idx.wrapping_sub(84);
        let dx_group = rel.checked_div(12).ok_or(err)?;
        let dy_group = (rel >> 2).checked_rem(3).ok_or(err)?;
        let dx_mag = i32::from(dx_group)
            .wrapping_mul(256)
            .wrapping_add(1)
            .wrapping_add(b0);
        let dy_mag = i32::from(dy_group)
            .wrapping_mul(256)
            .wrapping_add(1)
            .wrapping_add(b1);
        (
            with_sign(rel & 1 != 0, dx_mag),
            with_sign(rel & 2 != 0, dy_mag),
        )
    } else if idx < 124 {
        let bytes = glyph_stream.read_array::<3>(err)?;
        let rel = idx.wrapping_sub(120);
        let dx_mag = (i32::from(bytes[0]) << 4) | (i32::from(bytes[1]) >> 4);
        let dy_mag = (i32::from(bytes[1] & 0x0F) << 8) | i32::from(bytes[2]);
        (
            with_sign(rel & 1 != 0, dx_mag),
            with_sign(rel & 2 != 0, dy_mag),
        )
    } else {
        let bytes = glyph_stream.read_array::<4>(err)?;
        let rel = idx.wrapping_sub(124);
        let dx_mag = (i32::from(bytes[0]) << 8) | i32::from(bytes[1]);
        let dy_mag = (i32::from(bytes[2]) << 8) | i32::from(bytes[3]);
        (
            with_sign(rel & 1 != 0, dx_mag),
            with_sign(rel & 2 != 0, dy_mag),
        )
    };
    Ok(SimplePoint {
        on_curve,
        dx: i16::try_from(dx).map_err(|_| err)?,
        dy: i16::try_from(dy).map_err(|_| err)?,
    })
}

fn coord_flag(delta: i16, short_bit: u8, same_or_pos_bit: u8) -> u8 {
    if delta == 0 {
        same_or_pos_bit
    } else if (1..=255).contains(&delta) {
        short_bit | same_or_pos_bit
    } else if (-255..=-1).contains(&delta) {
        short_bit
    } else {
        0
    }
}

fn write_coord_delta(out: &mut Vec<u8>, delta: i16) {
    if delta == 0 {
        return;
    }
    if let Ok(pos) = u8::try_from(delta) {
        out.push(pos);
    } else if let Some(neg) = delta.checked_neg().and_then(|v| u8::try_from(v).ok()) {
        out.push(neg);
    } else {
        out.extend_from_slice(&delta.to_be_bytes());
    }
}

fn write_simple_points(out: &mut Vec<u8>, points: &[SimplePoint], overlap_simple: bool) {
    for (index, point) in points.iter().enumerate() {
        let mut flag = if point.on_curve { ON_CURVE_POINT } else { 0 };
        flag |= coord_flag(
            point.dx,
            X_SHORT_VECTOR,
            X_IS_SAME_OR_POSITIVE_X_SHORT_VECTOR,
        );
        flag |= coord_flag(
            point.dy,
            Y_SHORT_VECTOR,
            Y_IS_SAME_OR_POSITIVE_Y_SHORT_VECTOR,
        );
        if index == 0 && overlap_simple {
            flag |= OVERLAP_SIMPLE;
        }
        out.push(flag);
    }
    for point in points {
        write_coord_delta(out, point.dx);
    }
    for point in points {
        write_coord_delta(out, point.dy);
    }
}

fn pad_vec_to_4(out: &mut Vec<u8>) {
    let rem = out.len() & 3;
    if rem != 0 {
        let pad_len = 4usize.wrapping_sub(rem);
        out.extend_from_slice(&[0u8; 4][..pad_len]);
    }
}

fn push_loca_offset(
    out: &mut Vec<u8>,
    offset: usize,
    index_format: u16,
) -> Result<(), WebFontError> {
    if index_format == 0 {
        if offset & 1 != 0 {
            return Err(WebFontError::InvalidTransform);
        }
        let short = u16::try_from(offset >> 1).map_err(|_| WebFontError::InvalidTransform)?;
        out.extend_from_slice(&short.to_be_bytes());
    } else {
        let long = u32::try_from(offset).map_err(|_| WebFontError::TooLarge)?;
        out.extend_from_slice(&long.to_be_bytes());
    }
    Ok(())
}

fn expected_hmtx_len(num_glyphs: u16, num_h_metrics: u16) -> Result<usize, WebFontError> {
    if num_h_metrics == 0 || num_h_metrics > num_glyphs {
        return Err(WebFontError::InvalidTransform);
    }
    let long_bytes = usize::from(num_h_metrics).wrapping_mul(4);
    let short_bytes = usize::from(num_glyphs.wrapping_sub(num_h_metrics)).wrapping_mul(2);
    Ok(long_bytes.wrapping_add(short_bytes))
}

/// Reconstructs a transformed WOFF 2.0 `hmtx` table strictly from
/// `maxp.numGlyphs`, `hhea.numberOfHMetrics`, and the decoded glyph `xMin`
/// values; unlike transformed `loca`, WOFF 2.0 allows a padded/stale directory
/// `origLength` hint on transformed `hmtx` as long as the stream ends cleanly.
fn reconstruct_hmtx(
    data: &[u8],
    x_mins: &[i16],
    num_h_metrics: u16,
) -> Result<Vec<u8>, WebFontError> {
    let err = WebFontError::InvalidTransform;
    let num_glyphs = u16::try_from(x_mins.len()).map_err(|_| err)?;
    let expected_len = expected_hmtx_len(num_glyphs, num_h_metrics)?;
    let mut cursor = Cursor::new(data);
    let flags = cursor.read_u8(err)?;
    let omit_proportional = flags & 0x01 != 0;
    let omit_monospace = flags & 0x02 != 0;
    if flags & 0xFC != 0 || (!omit_proportional && !omit_monospace) {
        return Err(err);
    }
    let h_count = usize::from(num_h_metrics);
    let mut advances = Vec::with_capacity(h_count);
    for _ in 0..h_count {
        advances.push(cursor.read_be_u16(err)?);
    }
    let mut out = Vec::with_capacity(expected_len);
    for (i, advance) in advances.into_iter().enumerate() {
        let lsb = if omit_proportional {
            x_mins[i]
        } else {
            cursor.read_be_i16(err)?
        };
        out.extend_from_slice(&advance.to_be_bytes());
        out.extend_from_slice(&lsb.to_be_bytes());
    }
    for &x_min in &x_mins[h_count..] {
        let lsb = if omit_monospace {
            x_min
        } else {
            cursor.read_be_i16(err)?
        };
        out.extend_from_slice(&lsb.to_be_bytes());
    }
    if !cursor.is_empty() {
        return Err(err);
    }
    Ok(out)
}
