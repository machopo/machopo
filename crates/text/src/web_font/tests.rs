use std::io::Write;
use std::path::Path;

use flate2::Compression;
use flate2::write::ZlibEncoder;
use read_fonts::tables::glyf::{Glyph, PointFlags};
use read_fonts::{FileRef, FontRef, TableProvider};

use super::woff2::*;
use super::*;
use crate::{AHEM, LATO};

struct BitWriter {
    out: Vec<u8>,
    cur: u8,
    bits: u8,
}

impl BitWriter {
    fn new() -> Self {
        Self {
            out: Vec::new(),
            cur: 0,
            bits: 0,
        }
    }

    fn push_bits(&mut self, value: u32, count: u8) {
        for i in 0..count {
            let bit = ((value >> i) & 1) as u8;
            self.cur |= bit << self.bits;
            self.bits += 1;
            if self.bits == 8 {
                self.out.push(self.cur);
                self.cur = 0;
                self.bits = 0;
            }
        }
    }

    fn align_byte(&mut self) {
        if self.bits != 0 {
            self.out.push(self.cur);
            self.cur = 0;
            self.bits = 0;
        }
    }

    fn finish(mut self) -> Vec<u8> {
        self.align_byte();
        self.out
    }
}

/// Wraps `payload` in RFC 7932 uncompressed Brotli metablocks so unit tests can
/// construct deterministic WOFF 2.0 containers without a Brotli encoder crate.
fn brotli_store(payload: &[u8]) -> Vec<u8> {
    let mut bw = BitWriter::new();
    // Single 0 bit selects WBITS = 16.
    bw.push_bits(0, 1);
    for chunk in payload.chunks(65_536) {
        bw.push_bits(0, 1); // ISLAST = 0
        bw.push_bits(0, 2); // MNIBBLES = 4 nibbles
        bw.push_bits((chunk.len() - 1) as u32, 16); // MLEN - 1
        bw.push_bits(1, 1); // ISUNCOMPRESSED = 1
        bw.align_byte();
        bw.out.extend_from_slice(chunk);
    }
    bw.push_bits(1, 1); // ISLAST = 1
    bw.push_bits(1, 1); // ISLASTEMPTY = 1
    bw.finish()
}

fn write_uint_base128(out: &mut Vec<u8>, value: u32) {
    let mut buf = [0u8; 5];
    let mut n = 0usize;
    let mut v = value;
    loop {
        buf[n] = (v & 0x7F) as u8;
        n += 1;
        v >>= 7;
        if v == 0 {
            break;
        }
    }
    for i in (0..n).rev() {
        let cont = if i == 0 { 0 } else { 0x80 };
        out.push(buf[i] | cont);
    }
}

fn write_255_uint16(out: &mut Vec<u8>, value: u16) {
    if value < 253 {
        out.push(value as u8);
    } else if value < 506 {
        out.push(255);
        out.push((value - 253) as u8);
    } else if value < 762 {
        out.push(254);
        out.push((value - 506) as u8);
    } else {
        out.push(253);
        out.extend_from_slice(&value.to_be_bytes());
    }
}

type ExtractedSfnt = ([u8; 4], Vec<([u8; 4], Vec<u8>)>);
type CollectionSpec<'a> = (u32, &'a [([u8; 4], &'a [u16])]);

fn extract_sfnt_tables(bytes: &[u8]) -> ExtractedSfnt {
    let flavor: [u8; 4] = bytes[0..4].try_into().unwrap();
    let num_tables = u16::from_be_bytes([bytes[4], bytes[5]]) as usize;
    let mut tables = Vec::with_capacity(num_tables);
    for i in 0..num_tables {
        let base = 12 + i * 16;
        let tag: [u8; 4] = bytes[base..base + 4].try_into().unwrap();
        let offset = u32::from_be_bytes(bytes[base + 8..base + 12].try_into().unwrap()) as usize;
        let length = u32::from_be_bytes(bytes[base + 12..base + 16].try_into().unwrap()) as usize;
        tables.push((tag, bytes[offset..offset + length].to_vec()));
    }
    tables.sort_by_key(|(tag, _)| *tag);
    (flavor, tables)
}

fn zlib_compress(data: &[u8]) -> Vec<u8> {
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
    enc.write_all(data).unwrap();
    enc.finish().unwrap()
}

fn build_woff1(
    flavor: [u8; 4],
    tables: &[([u8; 4], Vec<u8>)],
    compress: bool,
    reverse_physical: bool,
    bad_checksum: bool,
    meta: Option<&[u8]>,
    priv_data: Option<&[u8]>,
) -> Vec<u8> {
    let num_tables = tables.len();
    let dir_end = 44 + num_tables * 20;
    let total_sfnt_size: usize = 12
        + num_tables * 16
        + tables
            .iter()
            .map(|(_, d)| pad4(d.len()).unwrap())
            .sum::<usize>();
    let mut encoded: Vec<Vec<u8>> = tables
        .iter()
        .map(|(_, d)| {
            if compress {
                let z = zlib_compress(d);
                if z.len() < d.len() { z } else { d.clone() }
            } else {
                d.clone()
            }
        })
        .collect();
    let mut order: Vec<usize> = (0..num_tables).collect();
    if reverse_physical {
        order.reverse();
    }
    let mut offsets = vec![0usize; num_tables];
    let mut body = Vec::new();
    let mut cursor = dir_end;
    let mut last_unpadded = dir_end;
    for &idx in &order {
        offsets[idx] = cursor;
        body.extend_from_slice(&encoded[idx]);
        let end = cursor + encoded[idx].len();
        let aligned = pad4(end).unwrap();
        body.resize(body.len() + (aligned - end), 0);
        last_unpadded = end;
        cursor = aligned;
    }
    let (meta_offset, meta_len, meta_orig) = if let Some(m) = meta {
        let off = pad4(last_unpadded).unwrap();
        body.extend_from_slice(m);
        last_unpadded = off + m.len();
        if priv_data.is_some() {
            let aligned = pad4(last_unpadded).unwrap();
            body.resize(body.len() + (aligned - last_unpadded), 0);
        }
        (off as u32, m.len() as u32, m.len() as u32)
    } else {
        (0, 0, 0)
    };
    let (priv_offset, priv_len) = if let Some(p) = priv_data {
        let off = pad4(last_unpadded).unwrap();
        body.extend_from_slice(p);
        (off as u32, p.len() as u32)
    } else {
        (0, 0)
    };
    let total_len = dir_end + body.len();
    let mut out = Vec::with_capacity(total_len);
    out.extend_from_slice(b"wOFF");
    out.extend_from_slice(&flavor);
    out.extend_from_slice(&(total_len as u32).to_be_bytes());
    out.extend_from_slice(&(num_tables as u16).to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&(total_sfnt_size as u32).to_be_bytes());
    out.extend_from_slice(&1u16.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&meta_offset.to_be_bytes());
    out.extend_from_slice(&meta_len.to_be_bytes());
    out.extend_from_slice(&meta_orig.to_be_bytes());
    out.extend_from_slice(&priv_offset.to_be_bytes());
    out.extend_from_slice(&priv_len.to_be_bytes());
    for (i, (tag, orig)) in tables.iter().enumerate() {
        let csum = if bad_checksum {
            0xDEAD_BEEF
        } else {
            sfnt_checksum(orig)
        };
        out.extend_from_slice(tag);
        out.extend_from_slice(&(offsets[i] as u32).to_be_bytes());
        out.extend_from_slice(&(encoded[i].len() as u32).to_be_bytes());
        out.extend_from_slice(&(orig.len() as u32).to_be_bytes());
        out.extend_from_slice(&csum.to_be_bytes());
    }
    let _ = &mut encoded;
    out.extend_from_slice(&body);
    out
}

struct Woff2TableInput {
    tag: [u8; 4],
    force_custom_tag: bool,
    xform_version: u8,
    orig_length: u32,
    stream: Vec<u8>,
}

fn woff2_has_transform_len(tag: &[u8; 4], xform_version: u8) -> bool {
    match tag {
        b"glyf" | b"loca" => xform_version == 0,
        b"hmtx" => xform_version == 1,
        _ => xform_version != 0,
    }
}

fn build_woff2(
    flavor: [u8; 4],
    tables: &[Woff2TableInput],
    collection: Option<CollectionSpec<'_>>,
    meta: Option<&[u8]>,
    priv_data: Option<&[u8]>,
) -> Vec<u8> {
    let mut dir = Vec::new();
    let mut payload = Vec::new();
    for t in tables {
        let tag_bits = if t.force_custom_tag {
            63u8
        } else {
            KNOWN_TAGS
                .iter()
                .position(|k| k == &t.tag)
                .map_or(63u8, |idx| idx as u8)
        };
        dir.push((t.xform_version << 6) | tag_bits);
        if tag_bits == 63 {
            dir.extend_from_slice(&t.tag);
        }
        write_uint_base128(&mut dir, t.orig_length);
        if woff2_has_transform_len(&t.tag, t.xform_version) {
            write_uint_base128(&mut dir, t.stream.len() as u32);
        }
        payload.extend_from_slice(&t.stream);
    }
    if let Some((ver, faces)) = collection {
        dir.extend_from_slice(&ver.to_be_bytes());
        write_255_uint16(&mut dir, faces.len() as u16);
        for (face_flavor, indices) in faces {
            write_255_uint16(&mut dir, indices.len() as u16);
            dir.extend_from_slice(face_flavor);
            for &idx in *indices {
                write_255_uint16(&mut dir, idx);
            }
        }
    }
    let compressed = brotli_store(&payload);
    let comp_end = 48 + dir.len() + compressed.len();
    let mut tail = Vec::new();
    let mut last_end = comp_end;
    let aligned_comp = pad4(comp_end).unwrap();
    tail.resize(aligned_comp - comp_end, 0);
    let (meta_offset, meta_len, meta_orig) = if let Some(m) = meta {
        tail.extend_from_slice(m);
        last_end = aligned_comp + m.len();
        if priv_data.is_some() {
            let aligned = pad4(last_end).unwrap();
            tail.resize(tail.len() + (aligned - last_end), 0);
        }
        (aligned_comp as u32, m.len() as u32, m.len() as u32)
    } else {
        (0, 0, 0)
    };
    let (priv_offset, priv_len) = if let Some(p) = priv_data {
        let off = pad4(last_end).unwrap();
        tail.extend_from_slice(p);
        (off as u32, p.len() as u32)
    } else {
        (0, 0)
    };
    let total_len = comp_end + tail.len();
    let mut out = Vec::with_capacity(total_len);
    out.extend_from_slice(b"wOF2");
    out.extend_from_slice(&flavor);
    out.extend_from_slice(&(total_len as u32).to_be_bytes());
    out.extend_from_slice(&(tables.len() as u16).to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&0xFFFF_FFFFu32.to_be_bytes()); // intentionally huge hint
    out.extend_from_slice(&(compressed.len() as u32).to_be_bytes());
    out.extend_from_slice(&1u16.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&meta_offset.to_be_bytes());
    out.extend_from_slice(&meta_len.to_be_bytes());
    out.extend_from_slice(&meta_orig.to_be_bytes());
    out.extend_from_slice(&priv_offset.to_be_bytes());
    out.extend_from_slice(&priv_len.to_be_bytes());
    out.extend_from_slice(&dir);
    out.extend_from_slice(&compressed);
    out.extend_from_slice(&tail);
    out
}

fn minimal_head(units_per_em: u16, index_to_loc_format: i16) -> Vec<u8> {
    let mut head = vec![0u8; 54];
    head[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
    head[12..16].copy_from_slice(&0x5F0F_3CF5u32.to_be_bytes());
    head[18..20].copy_from_slice(&units_per_em.to_be_bytes());
    head[50..52].copy_from_slice(&index_to_loc_format.to_be_bytes());
    head
}

fn minimal_hhea(num_h_metrics: u16) -> Vec<u8> {
    let mut hhea = vec![0u8; 36];
    hhea[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
    hhea[34..36].copy_from_slice(&num_h_metrics.to_be_bytes());
    hhea
}

fn minimal_maxp(num_glyphs: u16) -> Vec<u8> {
    let mut maxp = vec![0u8; 6];
    maxp[0..4].copy_from_slice(&0x0000_5000u32.to_be_bytes());
    maxp[4..6].copy_from_slice(&num_glyphs.to_be_bytes());
    maxp
}

fn minimal_cmap() -> Vec<u8> {
    // Format 0 encoding record mapping every byte to glyph 0 (valid `read-fonts` cmap).
    let mut cmap = Vec::new();
    cmap.extend_from_slice(&0u16.to_be_bytes()); // version
    cmap.extend_from_slice(&1u16.to_be_bytes()); // numTables
    cmap.extend_from_slice(&1u16.to_be_bytes()); // platformID (Mac)
    cmap.extend_from_slice(&0u16.to_be_bytes()); // encodingID
    cmap.extend_from_slice(&12u32.to_be_bytes()); // offset
    cmap.extend_from_slice(&0u16.to_be_bytes()); // format 0
    cmap.extend_from_slice(&262u16.to_be_bytes()); // length
    cmap.extend_from_slice(&0u16.to_be_bytes()); // language
    cmap.extend_from_slice(&[0u8; 256]);
    cmap
}

/// Builds a transformed WOFF 2.0 `glyf` payload containing 4 glyphs:
/// - gid 0: empty glyph (`nContours = 0`)
/// - gid 1: simple 3-point triangle with computed bbox, instruction `[0xB0, 0x01]`,
///   and optional `OVERLAP_SIMPLE` flag via `overlap_bitmap`.
/// - gid 2: simple 1-point glyph with explicit bbox `(x_min_override, -5, 50, 60)`.
/// - gid 3: composite glyph referencing gid 1 (word args + scale) and gid 2
///   (byte args + 2x2 matrix + instructions `[0x00]`) with explicit bbox `(7, 8, 90, 100)`.
fn build_sample_transformed_glyf(
    index_format: u16,
    x_min_override: i16,
    with_overlap: bool,
) -> Vec<u8> {
    let mut n_contour = Vec::new();
    let mut n_points = Vec::new();
    let mut flags = Vec::new();
    let mut glyph_stream = Vec::new();
    let mut composite = Vec::new();
    let mut bbox = Vec::new();
    let mut instructions = Vec::new();

    // 4 glyphs -> bbox bitmap is 4 bytes (bits 2 and 3 set: 0b0011_0000 = 0x30).
    bbox.extend_from_slice(&[0x30, 0, 0, 0]);

    // gid 0: empty
    n_contour.extend_from_slice(&0i16.to_be_bytes());

    // gid 1: simple triangle: (10, 20) on-curve, (+40, 0) off-curve, (-40, +30) on-curve.
    n_contour.extend_from_slice(&1i16.to_be_bytes());
    write_255_uint16(&mut n_points, 3);
    // (+10, +20): range 20..84, dx 1..16 (0x00), dy 17..32 (0x04), sign (+,+)=0x03 -> flag 20+7=27.
    flags.push(27);
    glyph_stream.push((9 << 4) | 3);
    // (+40, 0) off-curve: flag 11 | 0x80, b0 = 40.
    flags.push(11 | 0x80);
    glyph_stream.push(40);
    // (-40, +30) on-curve: dx 33..48 (0x20), dy 17..32 (0x04), sign (-,+)=0x02 -> flag 20+38=58.
    flags.push(58);
    glyph_stream.push((7 << 4) | 13);
    write_255_uint16(&mut glyph_stream, 2);
    instructions.extend_from_slice(&[0xB0, 0x01]);

    // gid 2: simple 1-point glyph with explicit bbox, point (0, -300).
    n_contour.extend_from_slice(&1i16.to_be_bytes());
    write_255_uint16(&mut n_points, 1);
    // (0, -300): idx 2 -> -(256 + 44).
    flags.push(2);
    glyph_stream.push(44);
    write_255_uint16(&mut glyph_stream, 0);
    for v in [x_min_override, -5i16, 50, 60] {
        bbox.extend_from_slice(&v.to_be_bytes());
    }

    // gid 3: composite glyph with 2 components and 1-byte instruction.
    n_contour.extend_from_slice(&(-1i16).to_be_bytes());
    for v in [7i16, 8, 90, 100] {
        bbox.extend_from_slice(&v.to_be_bytes());
    }
    let f1 = ARG_1_AND_2_ARE_WORDS | WE_HAVE_A_SCALE | MORE_COMPONENTS;
    composite.extend_from_slice(&f1.to_be_bytes());
    composite.extend_from_slice(&1u16.to_be_bytes()); // gid 1
    composite.extend_from_slice(&12i16.to_be_bytes());
    composite.extend_from_slice(&(-4i16).to_be_bytes());
    composite.extend_from_slice(&0x4000u16.to_be_bytes()); // scale 1.0
    let f2 = WE_HAVE_A_TWO_BY_TWO | WE_HAVE_INSTRUCTIONS;
    composite.extend_from_slice(&f2.to_be_bytes());
    composite.extend_from_slice(&2u16.to_be_bytes()); // gid 2
    composite.extend_from_slice(&[1, 2]); // byte args
    composite.extend_from_slice(&[0x40, 0x00, 0, 0, 0, 0, 0x40, 0x00]); // identity 2x2
    write_255_uint16(&mut glyph_stream, 1);
    instructions.push(0x00);

    let mut out = Vec::new();
    out.extend_from_slice(&0u16.to_be_bytes()); // version
    out.extend_from_slice(&(if with_overlap { 1u16 } else { 0u16 }).to_be_bytes());
    out.extend_from_slice(&4u16.to_be_bytes()); // numGlyphs
    out.extend_from_slice(&index_format.to_be_bytes());
    for s in [
        &n_contour,
        &n_points,
        &flags,
        &glyph_stream,
        &composite,
        &bbox,
        &instructions,
    ] {
        out.extend_from_slice(&(s.len() as u32).to_be_bytes());
    }
    for s in [
        n_contour,
        n_points,
        flags,
        glyph_stream,
        composite,
        bbox,
        instructions,
    ] {
        out.extend_from_slice(&s);
    }
    if with_overlap {
        // Set bit 1 (gid 1) MSB-first: 0x40.
        out.push(0x40);
    }
    out
}

fn build_transformed_woff2_font(index_format: u16, hmtx_flags: u8, with_overlap: bool) -> Vec<u8> {
    let glyf_stream = build_sample_transformed_glyf(index_format, -15, with_overlap);
    let loca_orig_len = if index_format == 0 { 5 * 2 } else { 5 * 4 };
    let head = minimal_head(1000, index_format as i16);
    let hhea = minimal_hhea(2); // 2 proportional, 2 monospace
    let maxp = minimal_maxp(4);
    let cmap = minimal_cmap();
    let mut hmtx_stream = vec![hmtx_flags];
    hmtx_stream.extend_from_slice(&500u16.to_be_bytes());
    hmtx_stream.extend_from_slice(&600u16.to_be_bytes());
    if hmtx_flags & 0x01 == 0 {
        hmtx_stream.extend_from_slice(&111i16.to_be_bytes());
        hmtx_stream.extend_from_slice(&222i16.to_be_bytes());
    }
    if hmtx_flags & 0x02 == 0 {
        hmtx_stream.extend_from_slice(&(-33i16).to_be_bytes());
        hmtx_stream.extend_from_slice(&44i16.to_be_bytes());
    }
    let tables = vec![
        Woff2TableInput {
            tag: *b"cmap",
            force_custom_tag: false,
            xform_version: 0,
            orig_length: cmap.len() as u32,
            stream: cmap,
        },
        Woff2TableInput {
            tag: *b"glyf",
            force_custom_tag: false,
            xform_version: 0,
            orig_length: 0,
            stream: glyf_stream,
        },
        Woff2TableInput {
            tag: *b"head",
            force_custom_tag: false,
            xform_version: 0,
            orig_length: head.len() as u32,
            stream: head,
        },
        Woff2TableInput {
            tag: *b"hhea",
            force_custom_tag: false,
            xform_version: 0,
            orig_length: hhea.len() as u32,
            stream: hhea,
        },
        Woff2TableInput {
            tag: *b"hmtx",
            force_custom_tag: false,
            xform_version: 1,
            orig_length: 12,
            stream: hmtx_stream,
        },
        Woff2TableInput {
            tag: *b"loca",
            force_custom_tag: false,
            xform_version: 0,
            orig_length: loca_orig_len,
            stream: Vec::new(),
        },
        Woff2TableInput {
            tag: *b"maxp",
            force_custom_tag: false,
            xform_version: 0,
            orig_length: maxp.len() as u32,
            stream: maxp,
        },
    ];
    build_woff2(SFNT_TRUETYPE, &tables, None, None, None)
}

#[test]
fn raw_sfnt_and_ttc_validation_and_limits() {
    assert_eq!(decode_web_font(&[]), Err(WebFontError::Empty));
    assert_eq!(
        decode_web_font(b"nope"),
        Err(WebFontError::UnrecognizedSignature)
    );
    let oversized = vec![0u8; MAX_WEB_FONT_INPUT_BYTES + 1];
    assert_eq!(decode_web_font(&oversized), Err(WebFontError::TooLarge));

    let ahem = decode_web_font(AHEM).unwrap();
    assert_eq!(ahem.format, WebFontFormat::Sfnt);
    assert_eq!(ahem.face_count, 1);

    let lato = decode_web_font(LATO).unwrap();
    assert_eq!(lato.format, WebFontFormat::Sfnt);
    assert_eq!(lato.face_count, 1);

    // Zero unitsPerEm must be rejected.
    let mut bad_tables = vec![
        (*b"cmap", minimal_cmap()),
        (*b"head", minimal_head(0, 0)),
        (*b"maxp", minimal_maxp(1)),
    ];
    let bad_em = assemble_sfnt_or_ttc(
        None,
        &[FontFaceSpec {
            flavor: SFNT_APPLE_TRUETYPE,
            table_indices: vec![0, 1, 2],
        }],
        &mut bad_tables,
    )
    .unwrap();
    assert_eq!(decode_web_font(&bad_em), Err(WebFontError::InvalidSfnt));

    // Missing cmap rejected.
    let mut no_cmap_tables = vec![
        (*b"head", minimal_head(1000, 0)),
        (*b"maxp", minimal_maxp(1)),
    ];
    let no_cmap = assemble_sfnt_or_ttc(
        None,
        &[FontFaceSpec {
            flavor: SFNT_TRUETYPE,
            table_indices: vec![0, 1],
        }],
        &mut no_cmap_tables,
    )
    .unwrap();
    assert_eq!(decode_web_font(&no_cmap), Err(WebFontError::InvalidSfnt));

    // Missing maxp rejected.
    let mut no_maxp_tables = vec![
        (*b"cmap", minimal_cmap()),
        (*b"head", minimal_head(1000, 0)),
    ];
    let no_maxp = assemble_sfnt_or_ttc(
        None,
        &[FontFaceSpec {
            flavor: SFNT_TRUETYPE,
            table_indices: vec![0, 1],
        }],
        &mut no_maxp_tables,
    )
    .unwrap();
    assert_eq!(decode_web_font(&no_maxp), Err(WebFontError::InvalidSfnt));

    // Too many tables rejected before deep parsing.
    let mut many = vec![0u8; 12];
    many[0..4].copy_from_slice(&SFNT_TRUETYPE);
    many[4..6].copy_from_slice(&((MAX_WEB_FONT_TABLES + 1) as u16).to_be_bytes());
    assert_eq!(decode_web_font(&many), Err(WebFontError::TooLarge));
    many[4..6].copy_from_slice(&0u16.to_be_bytes());
    assert_eq!(decode_web_font(&many), Err(WebFontError::InvalidDirectory));

    // Raw TTC v1 and v2 round-trip.
    for ver in [CollectionVersion::V1, CollectionVersion::V2] {
        let mut ttc_tables = vec![
            (*b"cmap", minimal_cmap()),
            (*b"head", minimal_head(1000, 0)),
            (*b"maxp", minimal_maxp(1)),
            (*b"head", minimal_head(2048, 0)),
        ];
        let faces = vec![
            FontFaceSpec {
                flavor: SFNT_TRUETYPE,
                table_indices: vec![2, 0, 1],
            },
            FontFaceSpec {
                flavor: SFNT_CFF,
                table_indices: vec![3, 2, 0],
            },
        ];
        let ttc = assemble_sfnt_or_ttc(Some(ver), &faces, &mut ttc_tables).unwrap();
        let decoded = decode_web_font(&ttc).unwrap();
        assert_eq!(decoded.format, WebFontFormat::Collection);
        assert_eq!(decoded.face_count, 2);
        let FileRef::Collection(col) = FileRef::new(&decoded.bytes).unwrap() else {
            panic!("expected collection");
        };
        assert_eq!(col.get(0).unwrap().head().unwrap().units_per_em(), 1000);
        assert_eq!(col.get(1).unwrap().head().unwrap().units_per_em(), 2048);
    }

    // Bad TTC version and face count limits.
    let mut bad_ttc = vec![0u8; 12];
    bad_ttc[0..4].copy_from_slice(&TTC_SIGNATURE);
    bad_ttc[4..8].copy_from_slice(&0x0003_0000u32.to_be_bytes());
    assert_eq!(
        decode_web_font(&bad_ttc),
        Err(WebFontError::InvalidCollection)
    );
    bad_ttc[4..8].copy_from_slice(&TTC_VERSION_1.to_be_bytes());
    assert_eq!(
        decode_web_font(&bad_ttc),
        Err(WebFontError::InvalidCollection)
    );
    bad_ttc[8..12].copy_from_slice(&((MAX_WEB_FONT_COLLECTION_FACES + 1) as u32).to_be_bytes());
    assert_eq!(decode_web_font(&bad_ttc), Err(WebFontError::TooLarge));
}

#[test]
fn search_range_matches_opentype_formula() {
    assert_eq!(search_range_params(1), (16, 0, 0));
    assert_eq!(search_range_params(2), (32, 1, 0));
    assert_eq!(search_range_params(3), (32, 1, 16));
    assert_eq!(search_range_params(9), (128, 3, 16));
    assert_eq!(search_range_params(16), (256, 4, 0));
}

#[test]
fn woff1_round_trip_and_strict_rejections() {
    let (flavor, tables) = extract_sfnt_tables(AHEM);
    let woff = build_woff1(
        flavor,
        &tables,
        true,
        true,
        true,
        Some(b"<meta/>"),
        Some(b"priv"),
    );
    let decoded = decode_web_font(&woff).unwrap();
    assert_eq!(decoded.format, WebFontFormat::Woff1);
    assert_eq!(decoded.face_count, 1);
    assert_eq!(
        sfnt_checksum(&decoded.bytes),
        SFNT_CHECKSUM_ADJUSTMENT_MAGIC
    );
    let font = FontRef::new(&decoded.bytes).unwrap();
    let orig = FontRef::new(AHEM).unwrap();
    assert_eq!(
        font.head().unwrap().units_per_em(),
        orig.head().unwrap().units_per_em()
    );
    assert_eq!(
        font.maxp().unwrap().num_glyphs(),
        orig.maxp().unwrap().num_glyphs()
    );

    // Uncompressed tables without optional blocks and meta-only block.
    let plain = build_woff1(flavor, &tables, false, false, false, None, None);
    assert!(decode_web_font(&plain).is_ok());
    let meta_only = build_woff1(flavor, &tables, true, false, false, Some(b"xyz"), None);
    assert!(decode_web_font(&meta_only).is_ok());
    let priv_only = build_woff1(flavor, &tables, true, false, false, None, Some(b"pq"));
    assert!(decode_web_font(&priv_only).is_ok());

    // Reject reserved != 0.
    let mut bad = plain.clone();
    bad[15] = 1;
    assert_eq!(decode_web_font(&bad), Err(WebFontError::InvalidHeader));

    // Reject TTC flavor in WOFF 1.0.
    let mut bad = plain.clone();
    bad[4..8].copy_from_slice(&TTC_SIGNATURE);
    assert_eq!(decode_web_font(&bad), Err(WebFontError::InvalidHeader));

    // Reject length mismatch / trailing byte.
    let mut bad = plain.clone();
    bad.push(0);
    assert_eq!(decode_web_font(&bad), Err(WebFontError::InvalidHeader));

    // Reject totalSfntSize mismatch.
    let mut bad = plain.clone();
    bad[19] ^= 4;
    assert_eq!(decode_web_font(&bad), Err(WebFontError::InvalidHeader));

    // Reject non-ascending table tags.
    let mut bad = plain.clone();
    let t0 = bad[44..64].to_vec();
    let t1 = bad[64..84].to_vec();
    bad[44..64].copy_from_slice(&t1);
    bad[64..84].copy_from_slice(&t0);
    assert_eq!(decode_web_font(&bad), Err(WebFontError::InvalidDirectory));

    // Reject compLength > origLength.
    let mut bad = plain.clone();
    let orig_len = u32::from_be_bytes(bad[56..60].try_into().unwrap());
    bad[52..56].copy_from_slice(&(orig_len + 1).to_be_bytes());
    assert_eq!(decode_web_font(&bad), Err(WebFontError::InvalidDirectory));

    // Reject non-zero padding between meta and private.
    let mut bad = build_woff1(flavor, &tables, false, false, false, Some(b"a"), Some(b"b"));
    let meta_off = u32::from_be_bytes(bad[24..28].try_into().unwrap()) as usize;
    bad[meta_off + 1] = 0xFF;
    assert_eq!(decode_web_font(&bad), Err(WebFontError::InvalidPadding));

    // Accept 1-3 trailing zero pad bytes after WOFF 1.0 EOF metadata (SHOULD omit),
    // reject non-zero padding byte and reject extraneous padding beyond 4-byte alignment.
    let mut padded_meta = meta_only.clone();
    padded_meta.push(0);
    let padded_len = padded_meta.len() as u32;
    padded_meta[8..12].copy_from_slice(&padded_len.to_be_bytes());
    assert!(decode_web_font(&padded_meta).is_ok());

    let mut nonzero_meta = padded_meta.clone();
    *nonzero_meta.last_mut().unwrap() = 1;
    assert_eq!(
        decode_web_font(&nonzero_meta),
        Err(WebFontError::InvalidPadding)
    );

    let mut bad = meta_only.clone();
    bad.extend_from_slice(&[0u8; 4]);
    let new_len = bad.len() as u32;
    bad[8..12].copy_from_slice(&new_len.to_be_bytes());
    assert_eq!(decode_web_font(&bad), Err(WebFontError::TrailingData));

    // Reject inconsistent zero metaOffset with non-zero metaLength.
    let mut bad = plain.clone();
    bad[31] = 1;
    assert_eq!(decode_web_font(&bad), Err(WebFontError::InvalidHeader));

    // Reject inconsistent zero privOffset with non-zero privLength.
    let mut bad = plain.clone();
    bad[43] = 1;
    assert_eq!(decode_web_font(&bad), Err(WebFontError::InvalidHeader));

    // Reject non-zero table end padding.
    let mut pad_tables = vec![
        (*b"cmap", minimal_cmap()),
        (*b"head", minimal_head(1000, 0)),
        (*b"maxp", minimal_maxp(1)),
        (*b"zzzz", vec![1u8]),
    ];
    let mut bad = build_woff1(SFNT_TRUETYPE, &pad_tables, false, false, false, None, None);
    let last = bad.len() - 1;
    bad[last] = 0xAA;
    assert_eq!(decode_web_font(&bad), Err(WebFontError::InvalidPadding));

    // Reject zlib output exceeding declared origLength.
    let raw_payload = vec![0x42u8; 64];
    let compressed = zlib_compress(&raw_payload);
    assert!(compressed.len() < 40);
    pad_tables[3].1 = vec![0x42u8; 40];
    let mut bad = build_woff1(SFNT_TRUETYPE, &pad_tables, false, false, false, None, None);
    let off =
        u32::from_be_bytes(bad[44 + 3 * 20 + 4..44 + 3 * 20 + 8].try_into().unwrap()) as usize;
    let new_padded = pad4(off + compressed.len()).unwrap();
    bad.truncate(off);
    bad.extend_from_slice(&compressed);
    bad.resize(new_padded, 0);
    let bad_len = bad.len() as u32;
    bad[8..12].copy_from_slice(&bad_len.to_be_bytes());
    bad[44 + 3 * 20 + 8..44 + 3 * 20 + 12]
        .copy_from_slice(&(compressed.len() as u32).to_be_bytes());
    assert_eq!(decode_web_font(&bad), Err(WebFontError::TooLarge));
}

#[test]
fn woff2_varints_and_triplet_table_branches() {
    // 255UInt16 across all 4 encoding forms.
    for value in [0u16, 252, 253, 505, 506, 761, 762, 65_535] {
        let mut buf = Vec::new();
        write_255_uint16(&mut buf, value);
        let mut c = Cursor::new(&buf);
        assert_eq!(
            read_255_uint16(&mut c, WebFontError::InvalidHeader).unwrap(),
            value
        );
        assert!(c.is_empty());
    }

    // UIntBase128 valid values and forbidden forms.
    for value in [0u32, 1, 127, 128, 16_384, u32::MAX] {
        let mut buf = Vec::new();
        write_uint_base128(&mut buf, value);
        let mut c = Cursor::new(&buf);
        assert_eq!(read_uint_base128(&mut c).unwrap(), value);
        assert!(c.is_empty());
    }
    assert_eq!(
        read_uint_base128(&mut Cursor::new(&[0x80, 0x01])),
        Err(WebFontError::InvalidDirectory)
    );
    assert_eq!(
        read_uint_base128(&mut Cursor::new(&[0x90, 0x80, 0x80, 0x80, 0x00])),
        Err(WebFontError::InvalidDirectory)
    );
    assert_eq!(
        read_uint_base128(&mut Cursor::new(&[0x81, 0x81, 0x81, 0x81, 0x81])),
        Err(WebFontError::InvalidDirectory)
    );

    // Every branch of WOFF 2.0 Table 5 triplet encoding.
    let cases: &[(u8, &[u8], bool, i16, i16)] = &[
        (0, &[5], true, 0, -5),
        (9 | 0x80, &[2], false, 0, 1026),
        (10, &[7], true, -7, 0),
        (19, &[3], true, 1027, 0),
        (20, &[0x00], true, -1, -1),
        (83 | 0x80, &[0xFF], false, 64, 64),
        (84, &[0x00, 0x00], true, -1, -1),
        (119, &[0x01, 0x02], true, 514, 515),
        (120, &[0x00, 0x00, 0x00], true, 0, 0),
        (123, &[0xAB, 0xCD, 0xEF], true, 0x0ABC, 0x0DEF),
        (124, &[0x80, 0x00, 0x00, 0x01], true, i16::MIN, -1),
        (127, &[0x7F, 0xFF, 0x01, 0x00], true, i16::MAX, 256),
    ];
    for &(flag, data, on_curve, dx, dy) in cases {
        let mut fc = Cursor::new(std::slice::from_ref(&flag));
        let mut gc = Cursor::new(data);
        let p = decode_triplet(&mut fc, &mut gc).unwrap();
        assert_eq!((p.on_curve, p.dx, p.dy), (on_curve, dx, dy));
    }
    // +32768 overflows i16 and must be rejected.
    let mut fc = Cursor::new(&[127]);
    let mut gc = Cursor::new(&[0x80, 0x00, 0x00, 0x00]);
    assert!(decode_triplet(&mut fc, &mut gc).is_err());
}

#[test]
fn woff2_transformed_glyf_loca_and_hmtx_round_trip() {
    for (index_format, hmtx_flags, with_overlap) in
        [(0, 0x03, true), (1, 0x01, false), (0, 0x02, false)]
    {
        let woff2 = build_transformed_woff2_font(index_format, hmtx_flags, with_overlap);
        let decoded = decode_web_font(&woff2).unwrap();
        assert_eq!(decoded.format, WebFontFormat::Woff2);
        assert_eq!(decoded.face_count, 1);
        assert_eq!(
            sfnt_checksum(&decoded.bytes),
            SFNT_CHECKSUM_ADJUSTMENT_MAGIC
        );

        let font = FontRef::new(&decoded.bytes).unwrap();
        let loca = font.loca(None).unwrap();
        let glyf = font.glyf().unwrap();
        assert!(loca.get_glyf(0u16.into(), &glyf).unwrap().is_none());

        let Some(Glyph::Simple(g1)) = loca.get_glyf(1u16.into(), &glyf).unwrap() else {
            panic!("expected simple glyph 1");
        };
        assert_eq!(
            (g1.x_min(), g1.y_min(), g1.x_max(), g1.y_max()),
            (10, 20, 50, 50)
        );
        assert_eq!(g1.instructions(), &[0xB0, 0x01]);
        let mut pts = [Default::default(); 3];
        let mut flgs = [PointFlags::default(); 3];
        g1.read_points_fast(&mut pts, &mut flgs).unwrap();
        assert_eq!((pts[0].x, pts[0].y, flgs[0].is_on_curve()), (10, 20, true));
        assert_eq!((pts[1].x, pts[1].y, flgs[1].is_on_curve()), (50, 20, false));
        assert_eq!((pts[2].x, pts[2].y, flgs[2].is_on_curve()), (10, 50, true));
        assert_eq!(g1.glyph_data()[0] & OVERLAP_SIMPLE != 0, with_overlap);

        let Some(Glyph::Simple(g2)) = loca.get_glyf(2u16.into(), &glyf).unwrap() else {
            panic!("expected simple glyph 2");
        };
        assert_eq!(
            (g2.x_min(), g2.y_min(), g2.x_max(), g2.y_max()),
            (-15, -5, 50, 60)
        );

        let Some(Glyph::Composite(g3)) = loca.get_glyf(3u16.into(), &glyf).unwrap() else {
            panic!("expected composite glyph 3");
        };
        assert_eq!(
            (g3.x_min(), g3.y_min(), g3.x_max(), g3.y_max()),
            (7, 8, 90, 100)
        );
        assert_eq!(g3.components().count(), 2);
        assert_eq!(g3.instructions(), Some(&[0x00][..]));

        let hmtx = font.hmtx().unwrap();
        let expected_lsbs = match hmtx_flags {
            0x03 => [0i16, 10, -15, 7],
            0x01 => [0, 10, -33, 44],
            0x02 => [111, 222, -15, 7],
            _ => unreachable!(),
        };
        for (gid, expected_lsb) in expected_lsbs.into_iter().enumerate() {
            assert_eq!(hmtx.side_bearing((gid as u16).into()), Some(expected_lsb));
        }
    }

    // Transformed hmtx allows a padded origLength hint when the stream ends cleanly,
    // and rejects trailing stream bytes.
    let mut padded_hmtx = vec![
        Woff2TableInput {
            tag: *b"cmap",
            force_custom_tag: false,
            xform_version: 0,
            orig_length: minimal_cmap().len() as u32,
            stream: minimal_cmap(),
        },
        Woff2TableInput {
            tag: *b"glyf",
            force_custom_tag: false,
            xform_version: 0,
            orig_length: 0,
            stream: build_sample_transformed_glyf(0, -15, false),
        },
        Woff2TableInput {
            tag: *b"head",
            force_custom_tag: false,
            xform_version: 0,
            orig_length: 54,
            stream: minimal_head(1000, 0),
        },
        Woff2TableInput {
            tag: *b"hhea",
            force_custom_tag: false,
            xform_version: 0,
            orig_length: 36,
            stream: minimal_hhea(2),
        },
        Woff2TableInput {
            tag: *b"hmtx",
            force_custom_tag: false,
            xform_version: 1,
            orig_length: 16,
            stream: vec![0x03, 0x01, 0xF4, 0x02, 0x58],
        },
        Woff2TableInput {
            tag: *b"loca",
            force_custom_tag: false,
            xform_version: 0,
            orig_length: 10,
            stream: Vec::new(),
        },
        Woff2TableInput {
            tag: *b"maxp",
            force_custom_tag: false,
            xform_version: 0,
            orig_length: 6,
            stream: minimal_maxp(4),
        },
    ];
    let decoded =
        decode_web_font(&build_woff2(SFNT_TRUETYPE, &padded_hmtx, None, None, None)).unwrap();
    assert_eq!(
        FontRef::new(&decoded.bytes)
            .unwrap()
            .table_data(read_fonts::types::Tag::new(b"hmtx"))
            .unwrap()
            .len(),
        12
    );
    padded_hmtx[4].stream.push(0);
    assert_eq!(
        decode_web_font(&build_woff2(SFNT_TRUETYPE, &padded_hmtx, None, None, None)),
        Err(WebFontError::InvalidTransform)
    );
}

#[test]
fn woff2_untransformed_custom_tag_and_collections() {
    // Untransformed TrueType with custom 4-byte tag encoding (tag index 63) and optional blocks.
    let (flavor, raw_tables) = extract_sfnt_tables(AHEM);
    let mut w2_tables: Vec<Woff2TableInput> = raw_tables
        .iter()
        .map(|(tag, data)| Woff2TableInput {
            tag: *tag,
            force_custom_tag: tag == b"name",
            xform_version: if tag == b"glyf" || tag == b"loca" {
                3
            } else {
                0
            },
            orig_length: data.len() as u32,
            stream: data.clone(),
        })
        .collect();
    w2_tables.push(Woff2TableInput {
        tag: *b"CUST",
        force_custom_tag: false,
        xform_version: 0,
        orig_length: 3,
        stream: vec![1, 2, 3],
    });
    let woff2 = build_woff2(flavor, &w2_tables, None, Some(b"<m/>"), Some(b"pr"));
    let decoded = decode_web_font(&woff2).unwrap();
    assert_eq!(decoded.format, WebFontFormat::Woff2);
    assert_eq!(
        FontRef::new(&decoded.bytes)
            .unwrap()
            .table_data(read_fonts::types::Tag::new(b"CUST"))
            .unwrap()
            .as_bytes(),
        &[1, 2, 3]
    );

    // WOFF 2.0 TTC v2 with two faces sharing cmap/hhea/maxp and transformed (glyf, loca, hmtx),
    // declared in reverse table-index order.
    let cmap = minimal_cmap();
    let head0 = minimal_head(1000, 0);
    let head1 = minimal_head(2048, 0);
    let hhea = minimal_hhea(2);
    let maxp = minimal_maxp(4);
    let glyf = build_sample_transformed_glyf(0, -10, false);
    let hmtx = vec![0x03, 0x01, 0xF4, 0x02, 0x58];
    let shared_tables = vec![
        Woff2TableInput {
            tag: *b"maxp",
            force_custom_tag: false,
            xform_version: 0,
            orig_length: maxp.len() as u32,
            stream: maxp.clone(),
        },
        Woff2TableInput {
            tag: *b"loca",
            force_custom_tag: false,
            xform_version: 0,
            orig_length: 10,
            stream: Vec::new(),
        },
        Woff2TableInput {
            tag: *b"hmtx",
            force_custom_tag: false,
            xform_version: 1,
            orig_length: 12,
            stream: hmtx.clone(),
        },
        Woff2TableInput {
            tag: *b"hhea",
            force_custom_tag: false,
            xform_version: 0,
            orig_length: hhea.len() as u32,
            stream: hhea.clone(),
        },
        Woff2TableInput {
            tag: *b"head",
            force_custom_tag: false,
            xform_version: 0,
            orig_length: head0.len() as u32,
            stream: head0.clone(),
        },
        Woff2TableInput {
            tag: *b"glyf",
            force_custom_tag: false,
            xform_version: 0,
            orig_length: 0,
            stream: glyf.clone(),
        },
        Woff2TableInput {
            tag: *b"cmap",
            force_custom_tag: false,
            xform_version: 0,
            orig_length: cmap.len() as u32,
            stream: cmap.clone(),
        },
        Woff2TableInput {
            tag: *b"head",
            force_custom_tag: false,
            xform_version: 0,
            orig_length: head1.len() as u32,
            stream: head1.clone(),
        },
    ];
    let faces_v2: &[([u8; 4], &[u16])] = &[
        (SFNT_TRUETYPE, &[0, 1, 2, 3, 4, 5, 6]),
        (SFNT_TRUETYPE, &[0, 1, 2, 3, 7, 5, 6]),
    ];
    let ttc_v2 = build_woff2(
        TTC_SIGNATURE,
        &shared_tables,
        Some((TTC_VERSION_2, faces_v2)),
        None,
        None,
    );
    let decoded_v2 = decode_web_font(&ttc_v2).unwrap();
    assert_eq!(decoded_v2.face_count, 2);
    // TTC v2 DSIG fields (bytes 20..32 for 2 faces) must be zeroed.
    assert_eq!(&decoded_v2.bytes[20..32], &[0u8; 12]);
    let FileRef::Collection(col) = FileRef::new(&decoded_v2.bytes).unwrap() else {
        panic!("expected collection");
    };
    let f0 = col.get(0).unwrap();
    let f1 = col.get(1).unwrap();
    assert_eq!(f0.head().unwrap().units_per_em(), 1000);
    assert_eq!(f1.head().unwrap().units_per_em(), 2048);
    // Table records emitted per face are strictly ascending and share cmap's physical offset.
    let f0_tags: Vec<_> = f0
        .table_directory
        .table_records()
        .iter()
        .map(|r| r.tag())
        .collect();
    assert!(f0_tags.windows(2).all(|w| w[0] < w[1]));
    let off0 = f0
        .table_directory
        .table_records()
        .iter()
        .find(|r| r.tag() == read_fonts::types::Tag::new(b"cmap"))
        .unwrap()
        .offset();
    let off1 = f1
        .table_directory
        .table_records()
        .iter()
        .find(|r| r.tag() == read_fonts::types::Tag::new(b"cmap"))
        .unwrap()
        .offset();
    assert_eq!(off0, off1);

    // Distinct transformed (glyf, loca, hmtx) per face in TTC v1.
    let glyf_b = build_sample_transformed_glyf(1, -25, false);
    let head_b = minimal_head(1000, 1);
    let distinct_tables = vec![
        Woff2TableInput {
            tag: *b"cmap",
            force_custom_tag: false,
            xform_version: 0,
            orig_length: cmap.len() as u32,
            stream: cmap,
        },
        Woff2TableInput {
            tag: *b"hhea",
            force_custom_tag: false,
            xform_version: 0,
            orig_length: hhea.len() as u32,
            stream: hhea,
        },
        Woff2TableInput {
            tag: *b"maxp",
            force_custom_tag: false,
            xform_version: 0,
            orig_length: maxp.len() as u32,
            stream: maxp,
        },
        Woff2TableInput {
            tag: *b"head",
            force_custom_tag: false,
            xform_version: 0,
            orig_length: head0.len() as u32,
            stream: head0,
        },
        Woff2TableInput {
            tag: *b"glyf",
            force_custom_tag: false,
            xform_version: 0,
            orig_length: 0,
            stream: glyf,
        },
        Woff2TableInput {
            tag: *b"loca",
            force_custom_tag: false,
            xform_version: 0,
            orig_length: 10,
            stream: Vec::new(),
        },
        Woff2TableInput {
            tag: *b"hmtx",
            force_custom_tag: false,
            xform_version: 1,
            orig_length: 12,
            stream: hmtx.clone(),
        },
        Woff2TableInput {
            tag: *b"head",
            force_custom_tag: false,
            xform_version: 0,
            orig_length: head_b.len() as u32,
            stream: head_b,
        },
        Woff2TableInput {
            tag: *b"glyf",
            force_custom_tag: false,
            xform_version: 0,
            orig_length: 0,
            stream: glyf_b,
        },
        Woff2TableInput {
            tag: *b"loca",
            force_custom_tag: false,
            xform_version: 0,
            orig_length: 20,
            stream: Vec::new(),
        },
        Woff2TableInput {
            tag: *b"hmtx",
            force_custom_tag: false,
            xform_version: 1,
            orig_length: 12,
            stream: hmtx,
        },
    ];
    let faces_distinct: &[([u8; 4], &[u16])] = &[
        (SFNT_TRUETYPE, &[0, 1, 2, 3, 4, 5, 6]),
        (SFNT_TRUETYPE, &[0, 1, 2, 7, 8, 9, 10]),
    ];
    let ttc_v1 = build_woff2(
        TTC_SIGNATURE,
        &distinct_tables,
        Some((TTC_VERSION_1, faces_distinct)),
        None,
        None,
    );
    let decoded_v1 = decode_web_font(&ttc_v1).unwrap();
    let FileRef::Collection(col1) = FileRef::new(&decoded_v1.bytes).unwrap() else {
        panic!("expected collection");
    };
    assert_eq!(
        col1.get(0)
            .unwrap()
            .hmtx()
            .unwrap()
            .side_bearing(2u16.into()),
        Some(-10)
    );
    assert_eq!(
        col1.get(1)
            .unwrap()
            .hmtx()
            .unwrap()
            .side_bearing(2u16.into()),
        Some(-25)
    );

    // Reject sharing transformed glyf with a mismatched loca index (no orphan tables).
    let bad_loca_tables = [
        &distinct_tables[0],
        &distinct_tables[3],
        &distinct_tables[2],
        &distinct_tables[4],
        &distinct_tables[5],
        &distinct_tables[5],
    ];
    let bad_loca_owned: Vec<Woff2TableInput> = bad_loca_tables
        .into_iter()
        .map(|t| Woff2TableInput {
            tag: t.tag,
            force_custom_tag: t.force_custom_tag,
            xform_version: t.xform_version,
            orig_length: t.orig_length,
            stream: t.stream.clone(),
        })
        .collect();
    let bad_faces: &[([u8; 4], &[u16])] = &[
        (SFNT_TRUETYPE, &[0, 1, 2, 3, 4]),
        (SFNT_TRUETYPE, &[0, 1, 2, 3, 5]),
    ];
    let bad_share = build_woff2(
        TTC_SIGNATURE,
        &bad_loca_owned,
        Some((TTC_VERSION_1, bad_faces)),
        None,
        None,
    );
    assert_eq!(
        decode_web_font(&bad_share),
        Err(WebFontError::InvalidCollection)
    );

    // Reject unreferenced orphan table in a collection.
    let orphan_faces: &[([u8; 4], &[u16])] = &[(SFNT_TRUETYPE, &[0, 1, 2, 3, 4, 5, 6])];
    let orphan = build_woff2(
        TTC_SIGNATURE,
        &distinct_tables,
        Some((TTC_VERSION_1, orphan_faces)),
        None,
        None,
    );
    assert_eq!(
        decode_web_font(&orphan),
        Err(WebFontError::InvalidCollection)
    );

    // Reject sharing transformed hmtx across two distinct glyf tables.
    let bad_hmtx_share: &[([u8; 4], &[u16])] = &[
        (SFNT_TRUETYPE, &[0, 1, 2, 3, 4, 5, 6]),
        (SFNT_TRUETYPE, &[0, 1, 2, 7, 8, 9, 6]),
    ];
    let bad_hmtx = build_woff2(
        TTC_SIGNATURE,
        &distinct_tables[..10],
        Some((TTC_VERSION_1, bad_hmtx_share)),
        None,
        None,
    );
    assert_eq!(
        decode_web_font(&bad_hmtx),
        Err(WebFontError::InvalidCollection)
    );

    // Reject duplicate table index inside one collection face.
    let dup_faces: &[([u8; 4], &[u16])] = &[(SFNT_TRUETYPE, &[0, 0, 1, 2, 3, 4, 5, 6])];
    let dup = build_woff2(
        TTC_SIGNATURE,
        &shared_tables,
        Some((TTC_VERSION_1, dup_faces)),
        None,
        None,
    );
    assert_eq!(decode_web_font(&dup), Err(WebFontError::InvalidCollection));
}

#[test]
fn woff2_rejects_malformed_headers_and_transforms() {
    let valid = build_transformed_woff2_font(0, 0x03, false);

    // Reserved non-zero.
    let mut bad = valid.clone();
    bad[15] = 1;
    assert_eq!(decode_web_font(&bad), Err(WebFontError::InvalidHeader));

    // Zero totalCompressedSize.
    let mut bad = valid.clone();
    bad[20..24].fill(0);
    assert_eq!(decode_web_font(&bad), Err(WebFontError::InvalidHeader));

    // Invalid hmtx transform flags (0x00 omits nothing; 0x04 uses reserved bit).
    assert_eq!(
        decode_web_font(&build_transformed_woff2_font(0, 0x00, false)),
        Err(WebFontError::InvalidTransform)
    );
    assert_eq!(
        decode_web_font(&build_transformed_woff2_font(0, 0x05, false)),
        Err(WebFontError::InvalidTransform)
    );

    // Invalid glyf transform version (1), non-zero transformed loca length, mismatched pair.
    let cmap = minimal_cmap();
    let head = minimal_head(1000, 0);
    let maxp = minimal_maxp(4);
    let base = || {
        vec![
            Woff2TableInput {
                tag: *b"cmap",
                force_custom_tag: false,
                xform_version: 0,
                orig_length: cmap.len() as u32,
                stream: cmap.clone(),
            },
            Woff2TableInput {
                tag: *b"head",
                force_custom_tag: false,
                xform_version: 0,
                orig_length: head.len() as u32,
                stream: head.clone(),
            },
            Woff2TableInput {
                tag: *b"maxp",
                force_custom_tag: false,
                xform_version: 0,
                orig_length: maxp.len() as u32,
                stream: maxp.clone(),
            },
        ]
    };
    let mut t = base();
    t.push(Woff2TableInput {
        tag: *b"glyf",
        force_custom_tag: false,
        xform_version: 1,
        orig_length: 0,
        stream: Vec::new(),
    });
    assert_eq!(
        decode_web_font(&build_woff2(SFNT_TRUETYPE, &t, None, None, None)),
        Err(WebFontError::InvalidTransform)
    );

    let mut t = base();
    t.push(Woff2TableInput {
        tag: *b"glyf",
        force_custom_tag: false,
        xform_version: 0,
        orig_length: 0,
        stream: build_sample_transformed_glyf(0, 0, false),
    });
    t.push(Woff2TableInput {
        tag: *b"loca",
        force_custom_tag: false,
        xform_version: 0,
        orig_length: 10,
        stream: vec![0],
    });
    assert_eq!(
        decode_web_font(&build_woff2(SFNT_TRUETYPE, &t, None, None, None)),
        Err(WebFontError::InvalidTransform)
    );

    let mut t = base();
    t.push(Woff2TableInput {
        tag: *b"glyf",
        force_custom_tag: false,
        xform_version: 0,
        orig_length: 0,
        stream: build_sample_transformed_glyf(0, 0, false),
    });
    t.push(Woff2TableInput {
        tag: *b"loca",
        force_custom_tag: false,
        xform_version: 3,
        orig_length: 10,
        stream: vec![0; 10],
    });
    assert_eq!(
        decode_web_font(&build_woff2(SFNT_TRUETYPE, &t, None, None, None)),
        Err(WebFontError::InvalidTransform)
    );

    // Transformed hmtx without transformed glyf/loca.
    let mut t = base();
    let hhea = minimal_hhea(2);
    t.push(Woff2TableInput {
        tag: *b"hhea",
        force_custom_tag: false,
        xform_version: 0,
        orig_length: hhea.len() as u32,
        stream: hhea,
    });
    t.push(Woff2TableInput {
        tag: *b"hmtx",
        force_custom_tag: false,
        xform_version: 1,
        orig_length: 12,
        stream: vec![0x03, 0, 1, 0, 2],
    });
    assert_eq!(
        decode_web_font(&build_woff2(SFNT_TRUETYPE, &t, None, None, None)),
        Err(WebFontError::InvalidTransform)
    );

    // Reject empty/composite bbox bitmap errors (compute bbox stream start from header sizes).
    let sample_glyf = build_sample_transformed_glyf(0, 0, false);
    let bbox_offset: usize = 36
        + (0..5)
            .map(|i| {
                u32::from_be_bytes(sample_glyf[8 + i * 4..12 + i * 4].try_into().unwrap()) as usize
            })
            .sum::<usize>();
    let mut bad_glyf = sample_glyf.clone();
    bad_glyf[bbox_offset] |= 0x80;
    let mut t = base();
    t.push(Woff2TableInput {
        tag: *b"glyf",
        force_custom_tag: false,
        xform_version: 0,
        orig_length: 0,
        stream: bad_glyf,
    });
    t.push(Woff2TableInput {
        tag: *b"loca",
        force_custom_tag: false,
        xform_version: 0,
        orig_length: 10,
        stream: Vec::new(),
    });
    assert_eq!(
        decode_web_font(&build_woff2(SFNT_TRUETYPE, &t, None, None, None)),
        Err(WebFontError::InvalidTransform)
    );

    // Composite glyph missing bbox bit (clear bit 3 = 0x10) must be rejected.
    let mut bad_glyf = sample_glyf;
    bad_glyf[bbox_offset] &= !0x10;
    let mut t = base();
    t.push(Woff2TableInput {
        tag: *b"glyf",
        force_custom_tag: false,
        xform_version: 0,
        orig_length: 0,
        stream: bad_glyf,
    });
    t.push(Woff2TableInput {
        tag: *b"loca",
        force_custom_tag: false,
        xform_version: 0,
        orig_length: 10,
        stream: Vec::new(),
    });
    assert_eq!(
        decode_web_font(&build_woff2(SFNT_TRUETYPE, &t, None, None, None)),
        Err(WebFontError::InvalidTransform)
    );

    // Trailing byte appended to transformed glyf payload.
    let mut bad_glyf = build_sample_transformed_glyf(0, 0, false);
    bad_glyf.push(0);
    let mut t = base();
    t.push(Woff2TableInput {
        tag: *b"glyf",
        force_custom_tag: false,
        xform_version: 0,
        orig_length: 0,
        stream: bad_glyf,
    });
    t.push(Woff2TableInput {
        tag: *b"loca",
        force_custom_tag: false,
        xform_version: 0,
        orig_length: 10,
        stream: Vec::new(),
    });
    assert_eq!(
        decode_web_font(&build_woff2(SFNT_TRUETYPE, &t, None, None, None)),
        Err(WebFontError::InvalidTransform)
    );

    // Unknown glyf optionFlags bit rejected.
    let mut bad_glyf = build_sample_transformed_glyf(0, 0, false);
    bad_glyf[3] = 0x02;
    let mut t = base();
    t.push(Woff2TableInput {
        tag: *b"glyf",
        force_custom_tag: false,
        xform_version: 0,
        orig_length: 0,
        stream: bad_glyf,
    });
    t.push(Woff2TableInput {
        tag: *b"loca",
        force_custom_tag: false,
        xform_version: 0,
        orig_length: 10,
        stream: Vec::new(),
    });
    assert_eq!(
        decode_web_font(&build_woff2(SFNT_TRUETYPE, &t, None, None, None)),
        Err(WebFontError::InvalidTransform)
    );

    // Wrong loca origLength rejected.
    let mut t = base();
    t.push(Woff2TableInput {
        tag: *b"glyf",
        force_custom_tag: false,
        xform_version: 0,
        orig_length: 0,
        stream: build_sample_transformed_glyf(0, 0, false),
    });
    t.push(Woff2TableInput {
        tag: *b"loca",
        force_custom_tag: false,
        xform_version: 0,
        orig_length: 12,
        stream: Vec::new(),
    });
    assert_eq!(
        decode_web_font(&build_woff2(SFNT_TRUETYPE, &t, None, None, None)),
        Err(WebFontError::InvalidTransform)
    );

    // Corrupted Brotli payload fails decompression.
    let mut bad = valid.clone();
    let mid = bad.len() - 4;
    bad[mid] ^= 0xFF;
    assert_eq!(
        decode_web_font(&bad),
        Err(WebFontError::DecompressionFailed)
    );

    // Non-zero stream padding when input ends on a 4-byte aligned length beyond comp_end.
    let mut pad_base = base();
    pad_base.push(Woff2TableInput {
        tag: *b"CUST",
        force_custom_tag: false,
        xform_version: 0,
        orig_length: 1,
        stream: vec![9],
    });
    let mut padded = build_woff2(SFNT_TRUETYPE, &pad_base, None, None, None);
    let comp_size = u32::from_be_bytes(padded[20..24].try_into().unwrap()) as usize;
    let unpadded = padded.len() - (padded.len() % 4);
    let _ = (comp_size, unpadded);
    // Find a payload length whose compressed end leaves at least 1 trailing zero pad byte.
    let mut found_padded = false;
    for extra in 1usize..=8 {
        let mut tables = base();
        tables.push(Woff2TableInput {
            tag: *b"CUST",
            force_custom_tag: false,
            xform_version: 0,
            orig_length: extra as u32,
            stream: vec![9; extra],
        });
        let mut w2 = build_woff2(SFNT_TRUETYPE, &tables, None, None, None);
        if w2.last() == Some(&0) {
            let last = w2.len() - 1;
            w2[last] = 0x01;
            if decode_web_font(&w2) == Err(WebFontError::InvalidPadding) {
                found_padded = true;
                break;
            }
        }
    }
    assert!(found_padded);
    let _ = &mut padded;
}

#[test]
#[ignore = "reads external ../third_party/wpt font fixtures when explicitly invoked"]
fn decode_all_wpt_woff_and_woff2_fixtures() {
    let wpt_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../third_party/wpt");
    let mut stack = vec![wpt_root.clone()];
    let mut ok = 0usize;
    let mut failures = Vec::new();
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
                continue;
            };
            if !matches!(ext.to_ascii_lowercase().as_str(), "woff" | "woff2") {
                continue;
            }
            let rel = path.strip_prefix(&wpt_root).unwrap().display().to_string();
            let data = std::fs::read(&path).unwrap();
            match decode_web_font(&data) {
                Ok(_) => ok += 1,
                Err(err) => failures.push((rel, err)),
            }
        }
    }
    eprintln!(
        "decoded {ok} wpt woff/woff2 files, {} failures: {failures:#?}",
        failures.len()
    );
    assert!(ok > 100);
}
