//! What H.264 says of its pictures before any is decoded (Chromium's
//! `media::H264Parser`): how large they are, how they are colors, and how many
//! may come before one that is shown earlier. By the numbers of ITU-T H.264's
//! sections.

use std::ops::Range;

use gfx::{Rect, Size};

use crate::BitReader;

/// The profiles that say of what kind their samples are (7.3.2.1.1). In the others
/// there is only one: 4:2:0 of 8 bits.
const SAYS_ITS_SAMPLES: [u8; 13] = [100, 110, 122, 244, 44, 83, 86, 118, 128, 138, 139, 134, 135];

/// How many pictures there may be at most that wait to be shown, or for others to be
/// made from them (A.3.1).
const MAX_DPB_FRAMES: u32 = 16;

/// What a unit has in it (`nal_unit_type`, 7.4.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnitKind {
    /// A part of a picture.
    Slice,
    /// A sequence parameter set: what [`Sps`] reads.
    Sps,
    /// A picture parameter set.
    Pps,
    Other,
}

impl UnitKind {
    pub fn of(unit: &[u8]) -> Self {
        match unit.first().map(|head| head & 0x1f) {
            Some(1 | 5) => Self::Slice,
            Some(7) => Self::Sps,
            Some(8) => Self::Pps,
            _ => Self::Other,
        }
    }
}

/// The units of `packet`, up to the first that is cut short. Each has its length
/// before it, a number of so many bytes.
pub fn units(mut packet: &[u8], length_bytes: usize) -> impl Iterator<Item = &[u8]> {
    std::iter::from_fn(move || {
        let length = packet.split_off(..length_bytes)?;
        let length = length
            .iter()
            .fold(0_usize, |length, byte| length << 8 | usize::from(*byte));
        packet.split_off(..length)
    })
}

/// How many bytes a length has in the packets that go with `record`, MP4's `avcC`:
/// 4, as most have, if it doesn't say.
pub fn length_bytes(record: &[u8]) -> usize {
    let less_one = record.get(4).map_or(3, |byte| byte & 3);
    usize::from(less_one).saturating_add(1)
}

/// `packet`, or what of its units isn't cut short, as decoders have it that go by no
/// lengths: with a mark before each unit that is in none of them (annex B).
pub fn to_annex_b(packet: &[u8], length_bytes: usize) -> Vec<u8> {
    let mut stream = Vec::with_capacity(packet.len().saturating_add(16));
    units(packet, length_bytes).for_each(|unit| push_marked(&mut stream, unit));
    stream
}

fn push_marked(stream: &mut Vec<u8>, unit: &[u8]) {
    stream.extend([0, 0, 0, 1]);
    stream.extend(unit);
}

/// The sets of parameters that a stream is decoded by, each a unit.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParameterSets<'a> {
    pub sps: Vec<&'a [u8]>,
    pub pps: Vec<&'a [u8]>,
}

impl<'a> ParameterSets<'a> {
    /// Those of an `AVCDecoderConfigurationRecord` (ISO/IEC 14496-15, 5.3.3.1),
    /// which is MP4's `avcC`. None if it is cut short, or of another version.
    pub fn of_record(record: &'a [u8]) -> Option<Self> {
        let mut rest = record;
        // The version; which profile and level, which the sets say too; and how long
        // a length is.
        let [1, _, _, _, _] = rest.split_off(..5)? else {
            return None;
        };
        let mut sets = |mask: u8| {
            let count = rest.split_off_first()? & mask;
            let set = |_| {
                let length = u16::from_be_bytes(*rest.split_off(..2)?.first_chunk()?);
                rest.split_off(..usize::from(length))
            };
            (0..count).map(set).collect::<Option<Vec<_>>>()
        };
        Some(Self {
            sps: sets(0x1f)?,
            pps: sets(0xff)?,
        })
    }

    /// Those that `packet` has among its units: a stream may have others from there
    /// on, or the same ones again.
    pub fn of_packet(packet: &'a [u8], length_bytes: usize) -> Self {
        let mut sets = Self::default();
        for unit in units(packet, length_bytes) {
            match UnitKind::of(unit) {
                UnitKind::Sps => sets.sps.push(unit),
                UnitKind::Pps => sets.pps.push(unit),
                UnitKind::Slice | UnitKind::Other => {}
            }
        }
        sets
    }

    /// These sets, as [`to_annex_b`] has a packet.
    pub fn to_annex_b(&self) -> Vec<u8> {
        let mut stream = Vec::new();
        let sets = self.sps.iter().chain(&self.pps);
        sets.for_each(|set| push_marked(&mut stream, set));
        stream
    }

    /// A record with these sets, for packets whose lengths have so many bytes. None if
    /// one has no room for them, or there is none to decode by.
    pub fn to_record(&self, length_bytes: usize) -> Option<Vec<u8>> {
        let &[_, profile, limits, level, ..] = *self.sps.first()? else {
            return None;
        };
        self.pps.first()?;
        let less_one = u8::try_from(length_bytes.checked_sub(1)?).ok()?;
        let count = |sets: &[&[u8]], most: u8| {
            let count = u8::try_from(sets.len()).ok()?;
            (count <= most).then_some(count)
        };
        // What isn't said is all 1s.
        let mut record = vec![1, profile, limits, level, 0xfc | less_one];
        let kinds = [
            (&self.sps, 0xe0 | count(&self.sps, 0x1f)?),
            (&self.pps, count(&self.pps, 0xff)?),
        ];
        for (sets, count) in kinds {
            record.push(count);
            for set in sets {
                record.extend(u16::try_from(set.len()).ok()?.to_be_bytes());
                record.extend(*set);
            }
        }
        Some(record)
    }
}

/// Which picture parameter set `slice` is decoded by: its number (7.3.3).
pub fn pps_of_slice(slice: &[u8]) -> Option<u32> {
    // Three numbers of 32 bits, as long as they can be, and what is escaped of them.
    const LONGEST: usize = 40;
    let data = slice.get(1..)?;
    let data = without_escapes(data.get(..LONGEST).unwrap_or(data));
    let mut bits = BitReader::new(&data);
    // Its first block, and of what kind it is.
    bits.unsigned()?;
    bits.unsigned()?;
    pps_number(&mut bits)
}

/// The number of `pps`, a picture parameter set, and that of the sequence parameter set
/// that it goes with (7.3.2.2).
pub fn numbers_of_pps(pps: &[u8]) -> Option<(u32, u32)> {
    let data = without_escapes(pps.get(1..)?);
    let mut bits = BitReader::new(&data);
    Some((pps_number(&mut bits)?, sps_number(&mut bits)?))
}

fn pps_number(bits: &mut BitReader<'_>) -> Option<u32> {
    bits.unsigned().filter(|number| *number <= 255)
}

fn sps_number(bits: &mut BitReader<'_>) -> Option<u32> {
    bits.unsigned().filter(|number| *number <= 31)
}

/// What a sequence parameter set says of the pictures after it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sps {
    /// Its number, which there are others besides.
    pub number: u32,
    pub samples: Samples,
    /// Whether a picture may be of two fields, each every other row.
    pub has_fields: bool,
    /// Of all that is coded, in whole blocks.
    pub coded_size: Size,
    /// What of that is seen.
    pub visible_rect: Rect,
    /// How wide a pixel is, and how high, if that is said.
    pub pixel_aspect: Option<(u32, u32)>,
    /// How the planes are colors, by H.273's number: 2 if that isn't said.
    pub matrix: u8,
    /// Whether black is 0 and white 255, not 16 and 235.
    pub is_full_range: bool,
    /// How many pictures at most come before one that is shown before all of them.
    pub reorder_depth: usize,
}

impl Sps {
    /// What `unit` says. None if it isn't one, or says what can't be.
    pub fn read(unit: &[u8]) -> Option<Self> {
        let (_, data) = split_set(unit)?;
        Self::read_data(&data).map(|(sps, _)| sps)
    }

    /// `unit` as if nothing were cropped of its pictures. None if it can't be read.
    pub fn uncropped(unit: &[u8]) -> Option<Vec<u8>> {
        let (head, data) = split_set(unit)?;
        let (_, crop) = Self::read_data(&data)?;
        let mut rest = BitReader::new(&data);
        let mut bits = Vec::with_capacity(data.len().saturating_mul(8));
        while let Some(bit) = rest.flag() {
            // The first of them says whether there are others.
            let at = rest.position().saturating_sub(1);
            if at == crop.start {
                bits.push(false);
            } else if !crop.contains(&at) {
                bits.push(bit);
            }
        }
        let byte = |bits: &[bool]| {
            let byte = bits
                .iter()
                .fold(0_u8, |byte, bit| byte << 1 | u8::from(*bit));
            byte << 8_usize.saturating_sub(bits.len())
        };
        let mut data: Vec<u8> = bits.chunks(8).map(byte).collect();
        // The last bit that is 1 is its end.
        while data.pop_if(|byte| *byte == 0).is_some() {}
        Some([&[head], &*with_escapes(&data)].concat())
    }

    /// What a set whose bytes are `data` says, and which of its bits say what is cropped.
    fn read_data(data: &[u8]) -> Option<(Self, Range<usize>)> {
        let mut bits = BitReader::new(data);
        let profile = u8::try_from(bits.bits(8)?).ok()?;
        let limits = bits.bits(8)?;
        let level = bits.bits(8)?;
        let number = sps_number(&mut bits)?;
        let samples = Samples::read(profile, &mut bits)?;
        // There are no more kinds.
        if samples.chroma_format > 3 {
            return None;
        }
        if SAYS_ITS_SAMPLES.contains(&profile) {
            skip_scaling_lists(&mut bits, samples)?;
        }
        // How many frames it counts to.
        bits.unsigned()?;
        let is_shown_as_decoded = read_picture_order(&mut bits)?;
        // How many pictures others are made from, and whether some may be missing.
        bits.unsigned()?;
        bits.flag()?;
        let blocks_across = bits.unsigned()?.checked_add(1)?;
        let rows_of_a_field = bits.unsigned()?.checked_add(1)?;
        let has_fields = !bits.flag()?;
        if has_fields {
            // Whether they are of one picture's blocks.
            bits.flag()?;
        }
        let fields = if has_fields { 2 } else { 1 };
        let blocks_down = rows_of_a_field.checked_mul(fields)?;
        // How motion is said.
        bits.flag()?;
        let coded_size = Size::new(blocks_across.checked_mul(16)?, blocks_down.checked_mul(16)?);
        let crop = bits.position();
        let visible_rect = if bits.flag()? {
            let (across, down) = samples.crop_unit();
            read_crop(&mut bits, coded_size, (across, down.checked_mul(fields)?))?
        } else {
            Rect::new(0, 0, coded_size.width, coded_size.height)
        };
        let crop = crop..bits.position();
        let vui = if bits.flag()? {
            Vui::read(&mut bits)?
        } else {
            Vui::default()
        };
        let reorder_depth = if is_shown_as_decoded {
            0
        } else {
            let most = most_frames(profile, limits, level, blocks_across, blocks_down);
            let is_intra_only =
                limits & 0x10 != 0 && matches!(profile, 44 | 86 | 100 | 110 | 122 | 244);
            let said = vui.reorder_depth.or(is_intra_only.then_some(0));
            said.unwrap_or(most).min(most)
        };
        let sps = Self {
            number,
            samples,
            has_fields,
            coded_size,
            visible_rect,
            pixel_aspect: vui.pixel_aspect,
            matrix: vui.matrix.unwrap_or(2),
            is_full_range: vui.is_full_range,
            reorder_depth: usize::try_from(reorder_depth).ok()?,
        };
        Some((sps, crop))
    }
}

/// The head of `unit`, and what is in it. None if it isn't a sequence parameter set.
fn split_set(unit: &[u8]) -> Option<(u8, Vec<u8>)> {
    if UnitKind::of(unit) != UnitKind::Sps {
        return None;
    }
    let (head, data) = unit.split_first()?;
    Some((*head, without_escapes(data)))
}

/// Of what kind samples are: the first that a sequence parameter set says after its
/// number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Samples {
    /// 0 has no colors, 1 is 4:2:0, 2 is 4:2:2 and 3 is 4:4:4.
    pub chroma_format: u32,
    /// How many bits more than 8 the brightness has, and the colors.
    pub more_bits: [u32; 2],
}

impl Samples {
    /// What is said of them in a set of `profile`, whose number was read.
    pub fn read(profile: u8, bits: &mut BitReader<'_>) -> Option<Self> {
        if !SAYS_ITS_SAMPLES.contains(&profile) {
            return Some(Self {
                chroma_format: 1,
                more_bits: [0, 0],
            });
        }
        let chroma_format = bits.unsigned()?;
        if chroma_format == 3 {
            // Whether each color is coded as if it were a picture.
            bits.flag()?;
        }
        Some(Self {
            chroma_format,
            more_bits: [bits.unsigned()?, bits.unsigned()?],
        })
    }

    /// Whether they are 4:2:0 of 8 bits.
    pub fn is_8_bit_420(self) -> bool {
        self.chroma_format == 1 && self.more_bits == [0, 0]
    }

    /// Whether they are that, or have no colors, which decoders make gray ones of.
    pub fn is_8_bit_420_or_gray(self) -> bool {
        self.chroma_format <= 1 && self.more_bits == [0, 0]
    }

    /// How many pixels a picture without fields is cropped by at a time, across and
    /// down (7.4.2.1.1).
    fn crop_unit(self) -> (u32, u32) {
        match self.chroma_format {
            1 => (2, 2),
            2 => (2, 1),
            _ => (1, 1),
        }
    }
}

/// `data` without the bytes that are only there so that nothing in it looks like the
/// start of a unit: a 3 after two 0s (7.4.1.1).
fn without_escapes(data: &[u8]) -> Vec<u8> {
    let mut kept = Vec::with_capacity(data.len());
    let mut zeros = 0_u32;
    for &byte in data {
        if zeros >= 2 && byte == 3 {
            zeros = 0;
            continue;
        }
        zeros = if byte == 0 {
            zeros.saturating_add(1)
        } else {
            0
        };
        kept.push(byte);
    }
    kept
}

/// `data` with those bytes, after its first.
fn with_escapes(data: &[u8]) -> Vec<u8> {
    let mut escaped = Vec::with_capacity(data.len());
    let mut zeros = 0_u32;
    for &byte in data {
        if zeros >= 2 && byte <= 3 {
            escaped.push(3);
            zeros = 0;
        }
        zeros = if byte == 0 {
            zeros.saturating_add(1)
        } else {
            0
        };
        escaped.push(byte);
    }
    escaped
}

/// Past what follows `samples` in the profiles that say what those are.
fn skip_scaling_lists(bits: &mut BitReader<'_>, samples: Samples) -> Option<()> {
    // Whether what is lossless is so by a way of its own.
    bits.flag()?;
    if bits.flag()? {
        let lists = if samples.chroma_format == 3 { 12 } else { 8 };
        for list in 0..lists {
            if bits.flag()? {
                skip_scaling_list(bits, if list < 6 { 16 } else { 64 })?;
            }
        }
    }
    Some(())
}

/// Past a list of `count` numbers by which what is coded is scaled (7.3.2.1.1.1).
fn skip_scaling_list(bits: &mut BitReader<'_>, count: u32) -> Option<()> {
    let mut last = 8_i32;
    for _ in 0..count {
        last = last.checked_add(bits.signed()?)?.rem_euclid(256);
        // The rest are as the last was.
        if last == 0 {
            break;
        }
    }
    Some(())
}

/// Past how a picture's place in the order that they are shown in is said. Whether
/// that is the order that they are decoded in.
fn read_picture_order(bits: &mut BitReader<'_>) -> Option<bool> {
    let kind = bits.unsigned()?;
    match kind {
        0 => {
            bits.unsigned()?;
        }
        1 => {
            bits.flag()?;
            bits.signed()?;
            bits.signed()?;
            let count = bits.unsigned().filter(|count| *count <= 255)?;
            for _ in 0..count {
                bits.signed()?;
            }
        }
        2 => {}
        _ => return None,
    }
    Some(kind == 2)
}

/// What is left of a picture of `size` whose edges are cropped, by whole `units`: none
/// if nothing is.
fn read_crop(bits: &mut BitReader<'_>, size: Size, units: (u32, u32)) -> Option<Rect> {
    let mut edge = |unit: u32| bits.unsigned()?.checked_mul(unit);
    let (left, right) = (edge(units.0)?, edge(units.0)?);
    let (top, bottom) = (edge(units.1)?, edge(units.1)?);
    let rest = |side: u32, before: u32, after: u32| {
        let rest = side.checked_sub(before)?.checked_sub(after)?;
        (rest > 0).then_some(rest)
    };
    Some(Rect::new(
        i32::try_from(left).ok()?,
        i32::try_from(top).ok()?,
        rest(size.width, left, right)?,
        rest(size.height, top, bottom)?,
    ))
}

/// How many pictures of so many blocks may be kept at once at a level (A.3.1, table
/// A-1): the most there are at any, if there is no such level.
fn most_frames(profile: u8, limits: u32, level: u32, across: u32, down: u32) -> u32 {
    // Level 1b is written as 11 by these, with this bit.
    let is_1b = limits & 0x10 != 0 && matches!(profile, 66 | 77 | 88);
    let blocks: u32 = match level {
        9 | 10 => 396,
        11 if is_1b => 396,
        11 => 900,
        12 | 13 | 20 => 2_376,
        21 => 4_752,
        22 | 30 => 8_100,
        31 => 18_000,
        32 => 20_480,
        40 | 41 => 32_768,
        42 => 34_816,
        50 => 110_400,
        51 | 52 => 184_320,
        60..=62 => 696_320,
        _ => return MAX_DPB_FRAMES,
    };
    let frames = blocks.checked_div(across.saturating_mul(down));
    frames.map_or(MAX_DPB_FRAMES, |frames| frames.min(MAX_DPB_FRAMES))
}

/// What a set may say on top (E.1.1), as much as is of use here.
#[derive(Debug, Default)]
struct Vui {
    pixel_aspect: Option<(u32, u32)>,
    matrix: Option<u8>,
    is_full_range: bool,
    reorder_depth: Option<u32>,
}

impl Vui {
    fn read(bits: &mut BitReader<'_>) -> Option<Self> {
        let mut vui = Self::default();
        if bits.flag()? {
            vui.pixel_aspect = read_pixel_aspect(bits)?;
        }
        // Whether what is near the edges may be left out.
        if bits.flag()? {
            bits.flag()?;
        }
        if bits.flag()? {
            // Which system the video was made for.
            bits.bits(3)?;
            vui.is_full_range = bits.flag()?;
            if bits.flag()? {
                // The primaries, and how light goes with the numbers.
                bits.bits(16)?;
                vui.matrix = Some(u8::try_from(bits.bits(8)?).ok()?);
            }
        }
        // Where the samples of the colors are, for each field.
        if bits.flag()? {
            bits.unsigned()?;
            bits.unsigned()?;
        }
        // How long a picture is shown.
        if bits.flag()? {
            bits.bits(32)?;
            bits.bits(32)?;
            bits.flag()?;
        }
        // How fast the stream may come, said for two kinds of it.
        let mut has_buffering = false;
        for _ in 0..2 {
            if bits.flag()? {
                skip_buffering(bits)?;
                has_buffering = true;
            }
        }
        if has_buffering {
            bits.flag()?;
        }
        // Whether pictures say how they are shown.
        bits.flag()?;
        if bits.flag()? {
            // What motion is not past the edges, and how large what is coded is.
            bits.flag()?;
            for _ in 0..4 {
                bits.unsigned()?;
            }
            vui.reorder_depth = Some(bits.unsigned()?);
            // How many pictures are kept.
            bits.unsigned()?;
        }
        Some(vui)
    }
}

/// How wide a pixel is, and how high (table E-1). None if it is said that that isn't
/// known, or by a number that isn't one yet.
fn read_pixel_aspect(bits: &mut BitReader<'_>) -> Option<Option<(u32, u32)>> {
    Some(match bits.bits(8)? {
        1 => Some((1, 1)),
        2 => Some((12, 11)),
        3 => Some((10, 11)),
        4 => Some((16, 11)),
        5 => Some((40, 33)),
        6 => Some((24, 11)),
        7 => Some((20, 11)),
        8 => Some((32, 11)),
        9 => Some((80, 33)),
        10 => Some((18, 11)),
        11 => Some((15, 11)),
        12 => Some((64, 33)),
        13 => Some((160, 99)),
        14 => Some((4, 3)),
        15 => Some((3, 2)),
        16 => Some((2, 1)),
        255 => {
            let (across, down) = (bits.bits(16)?, bits.bits(16)?);
            (across > 0 && down > 0).then_some((across, down))
        }
        _ => None,
    })
}

/// Past what is said of how fast a stream may come (E.1.2).
fn skip_buffering(bits: &mut BitReader<'_>) -> Option<()> {
    let count = bits.unsigned().filter(|less_one| *less_one <= 31)?;
    bits.bits(8)?;
    for _ in 0..=count {
        bits.unsigned()?;
        bits.unsigned()?;
        bits.flag()?;
    }
    bits.bits(20)?;
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A set of parameters as it is written, bit by bit.
    #[derive(Clone, Default)]
    struct Writer(Vec<bool>);

    impl Writer {
        fn bits(mut self, value: u32, count: u32) -> Self {
            self.0
                .extend((0..count).rev().map(|at| value >> at & 1 == 1));
            self
        }

        fn flag(self, flag: bool) -> Self {
            self.bits(flag.into(), 1)
        }

        fn unsigned(self, value: u32) -> Self {
            let length = (value + 1).ilog2();
            self.bits(0, length).bits(value + 1, length + 1)
        }

        fn signed(self, value: i32) -> Self {
            let twice = value.unsigned_abs() * 2;
            self.unsigned(if value > 0 { twice - 1 } else { twice })
        }

        fn all(self, more: Self) -> Self {
            Self([self.0, more.0].concat())
        }

        /// The unit, with what ends it, and escaped.
        fn unit(self) -> Vec<u8> {
            let bits = self.flag(true).0;
            let byte = |bits: &[bool]| {
                let bit = |(at, bit): (usize, &bool)| u8::from(*bit) << (7 - at);
                bits.iter().enumerate().map(bit).sum::<u8>()
            };
            let mut unit = vec![0x67];
            for byte in bits.chunks(8).map(byte) {
                if unit.ends_with(&[0, 0]) && byte <= 3 {
                    unit.push(3);
                }
                unit.push(byte);
            }
            unit
        }
    }

    /// What a set says; the parts that differ from test to test.
    #[derive(Clone)]
    struct Set {
        profile: u8,
        limits: u32,
        level: u32,
        samples: Writer,
        order: Writer,
        blocks: [u32; 2],
        has_fields: bool,
        crop: Option<[u32; 4]>,
        vui: Option<Writer>,
    }

    impl Set {
        fn new(profile: u8) -> Self {
            Self {
                profile,
                limits: 0,
                level: 40,
                samples: Writer::default(),
                order: Writer::default().unsigned(0).unsigned(2),
                blocks: [120, 68],
                has_fields: false,
                crop: None,
                vui: None,
            }
        }

        fn unit(&self) -> Vec<u8> {
            let mut set = Writer::default()
                .bits(self.profile.into(), 8)
                .bits(self.limits, 8)
                .bits(self.level, 8)
                .unsigned(0)
                .all(self.samples.clone())
                .unsigned(0)
                .all(self.order.clone())
                .unsigned(4)
                .flag(false)
                .unsigned(self.blocks[0] - 1)
                .unsigned(self.blocks[1] - 1)
                .flag(!self.has_fields);
            if self.has_fields {
                set = set.flag(false);
            }
            set = set.flag(true).flag(self.crop.is_some());
            for edge in self.crop.iter().flatten() {
                set = set.unsigned(*edge);
            }
            set = set.flag(self.vui.is_some());
            set.all(self.vui.clone().unwrap_or_default()).unit()
        }

        #[track_caller]
        fn read(&self) -> Sps {
            Sps::read(&self.unit()).unwrap()
        }
    }

    /// What a set says of samples whose kind is `chroma_format`, with so many bits
    /// more than 8, and no lists.
    fn samples(chroma_format: u32, more_bits: [u32; 2]) -> Writer {
        let mut samples = Writer::default().unsigned(chroma_format);
        if chroma_format == 3 {
            samples = samples.flag(false);
        }
        let [luma, chroma] = more_bits;
        let samples = samples.unsigned(luma).unsigned(chroma);
        samples.flag(false).flag(false)
    }

    /// What may be said on top, but for the parts given.
    #[derive(Clone, Default)]
    struct Said {
        aspect: Option<Writer>,
        colors: Option<Writer>,
        buffering: [Option<Writer>; 2],
        reorder: Option<u32>,
        /// Whether all else that may be is said too.
        and_more: bool,
    }

    impl Said {
        fn writer(self) -> Writer {
            let optional = |writer: Writer, part: Option<Writer>| {
                let writer = writer.flag(part.is_some());
                writer.all(part.unwrap_or_default())
            };
            let more = |part: Writer| self.and_more.then_some(part);
            let vui = optional(Writer::default(), self.aspect);
            let vui = optional(vui, more(Writer::default().flag(true)));
            let vui = optional(vui, self.colors);
            let vui = optional(vui, more(Writer::default().unsigned(2).unsigned(3)));
            let times = Writer::default().bits(1001, 32).bits(60_000, 32).flag(true);
            let vui = optional(vui, more(times));
            let has_buffering = self.buffering.iter().any(Option::is_some);
            let [first, second] = self.buffering;
            let mut vui = optional(optional(vui, first), second);
            if has_buffering {
                vui = vui.flag(false);
            }
            let reorder = self.reorder.map(|depth| {
                let limits = Writer::default().flag(true).unsigned(2).unsigned(1);
                let limits = limits.unsigned(16).unsigned(15);
                limits.unsigned(depth).unsigned(depth + 1)
            });
            optional(vui.flag(true), reorder)
        }
    }

    #[test]
    fn a_picture_is_as_large_as_its_blocks_but_for_what_is_cropped() {
        let set = Set::new(77);
        let sps = set.read();
        assert_eq!(sps.coded_size, Size::new(1920, 1088));
        assert_eq!(sps.visible_rect, Rect::new(0, 0, 1920, 1088));
        assert!(!sps.has_fields);
        // Of 4:2:0, by two pixels each way.
        let crop = Some([1, 2, 3, 4]);
        let sps = Set {
            crop,
            ..set.clone()
        }
        .read();
        assert_eq!(sps.coded_size, Size::new(1920, 1088));
        assert_eq!(sps.visible_rect, Rect::new(2, 6, 1914, 1074));
        // Each field has half the rows, and two are cropped at a time of each.
        let fields = Set {
            crop,
            blocks: [120, 34],
            has_fields: true,
            ..set.clone()
        };
        let sps = fields.read();
        assert!(sps.has_fields);
        assert_eq!(sps.coded_size, Size::new(1920, 1088));
        assert_eq!(sps.visible_rect, Rect::new(2, 12, 1914, 1060));
        // Of the others, only as far apart as their colors are.
        for (chroma_format, visible_rect) in [
            (0, Rect::new(1, 3, 1917, 1081)),
            (1, Rect::new(2, 6, 1914, 1074)),
            (2, Rect::new(2, 3, 1914, 1081)),
            (3, Rect::new(1, 3, 1917, 1081)),
        ] {
            let samples = samples(chroma_format, [0, 0]);
            let set = Set {
                samples,
                crop,
                ..Set::new(100)
            };
            assert_eq!(set.read().visible_rect, visible_rect, "{chroma_format}");
        }
        // All but the last pixels, and none.
        let small = Set {
            blocks: [1, 1],
            ..set
        };
        let crop = Some([3, 4, 0, 7]);
        let sps = Set {
            crop,
            ..small.clone()
        }
        .read();
        assert_eq!(sps.visible_rect, Rect::new(6, 0, 2, 2));
        for crop in [
            [4, 4, 0, 0],
            [0, 0, 8, 0],
            [0, 9, 0, 0],
            [u32::MAX - 1, 0, 0, 0],
        ] {
            let crop = Some(crop);
            let set = Set {
                crop,
                ..small.clone()
            };
            assert_eq!(Sps::read(&set.unit()), None, "{crop:?}");
        }
        // Larger than can be said.
        let blocks = [1 << 28, 1];
        assert_eq!(Sps::read(&Set { blocks, ..small }.unit()), None);
    }

    #[test]
    fn samples_are_of_the_kind_that_is_said_in_the_profiles_that_say_it() {
        for profile in SAYS_ITS_SAMPLES {
            for (chroma_format, more_bits, is) in [
                (1, [0, 0], true),
                (0, [0, 0], false),
                (2, [0, 0], false),
                (3, [0, 0], false),
                (1, [2, 0], false),
                (1, [0, 2], false),
            ] {
                let samples = samples(chroma_format, more_bits);
                let sps = Set {
                    samples,
                    ..Set::new(profile)
                }
                .read();
                assert_eq!(
                    sps.samples.is_8_bit_420(),
                    is,
                    "{profile}, {chroma_format}, {more_bits:?}"
                );
                assert_eq!(sps.samples.is_8_bit_420_or_gray(), is || chroma_format == 0);
                assert_eq!(sps.coded_size, Size::new(1920, 1088));
            }
            let samples = samples(4, [0, 0]);
            let set = Set {
                samples,
                ..Set::new(profile)
            };
            assert_eq!(Sps::read(&set.unit()), None);
        }
        for profile in [66, 77, 88] {
            assert!(Set::new(profile).read().samples.is_8_bit_420());
        }
    }

    /// What comes after them is where it is said, however much is before it.
    #[test]
    fn lists_to_scale_by_are_read_past() {
        // One that is there to its end, one whose rest is as the last, and one that
        // isn't there.
        let whole =
            |count| (0..count).fold(Writer::default().flag(true), |list, _| list.signed(-1));
        let short = Writer::default().flag(true).signed(3).signed(-11);
        let around = Writer::default().flag(true).signed(127).signed(121);
        let none = Writer::default().flag(false);
        for (chroma_format, large) in [(1, 2), (3, 6)] {
            let mut samples = Writer::default().unsigned(chroma_format);
            if chroma_format == 3 {
                samples = samples.flag(true);
            }
            let mut samples = samples.unsigned(0).unsigned(0).flag(true).flag(true);
            // The first six are of 16 numbers.
            for list in [&whole(8), &short, &none, &around, &short, &none] {
                samples = samples.all(list.clone());
            }
            for at in 0..large {
                samples = samples.all(if at % 2 == 0 {
                    short.clone()
                } else {
                    none.clone()
                });
            }
            let sps = Set {
                samples,
                crop: Some([0, 0, 0, 4]),
                ..Set::new(100)
            }
            .read();
            assert_eq!(sps.coded_size, Size::new(1920, 1088), "{chroma_format}");
        }
        // Those that end only as all of their numbers are there.
        let long = |count: u32| {
            let list = Writer::default().flag(true);
            (0..count).fold(list, |list, at| {
                list.signed(if at % 2 == 0 { 1 } else { -1 })
            })
        };
        let samples = Writer::default().unsigned(1).unsigned(0).unsigned(0);
        let mut samples = samples.flag(false).flag(true);
        for at in 0..8 {
            samples = samples.all(long(if at < 6 { 16 } else { 64 }));
        }
        let sps = Set {
            samples,
            ..Set::new(100)
        }
        .read();
        assert_eq!(sps.coded_size, Size::new(1920, 1088));
    }

    #[test]
    fn what_is_said_on_top() {
        let read = |said: Said| {
            let vui = Some(said.writer());
            Set {
                vui,
                ..Set::new(77)
            }
            .read()
        };
        let none = Set::new(77).read();
        assert_eq!(
            (none.pixel_aspect, none.matrix, none.is_full_range),
            (None, 2, false)
        );
        assert_eq!(read(Said::default()), none);
        // The colors: the range alone, and all of them.
        let range = Writer::default().bits(5, 3).flag(true).flag(false);
        let colors = Writer::default().bits(5, 3).flag(false).flag(true);
        let colors = colors.bits(9, 8).bits(16, 8).bits(6, 8);
        let buffering = |count: u32| {
            let mut said = Writer::default().unsigned(count - 1).bits(0x24, 8);
            for at in 0..count {
                said = said.unsigned(1000 + at).unsigned(2000).flag(true);
            }
            Some(said.bits(0xfffff, 20))
        };
        for and_more in [false, true] {
            for buffering in [
                [None, None],
                [buffering(1), None],
                [None, buffering(32)],
                [buffering(2), buffering(1)],
            ] {
                let said = Said {
                    buffering,
                    and_more,
                    ..Said::default()
                };
                let sps = read(Said {
                    colors: Some(range.clone()),
                    reorder: Some(3),
                    ..said.clone()
                });
                assert_eq!(
                    (sps.matrix, sps.is_full_range, sps.reorder_depth),
                    (2, true, 3)
                );
                let sps = read(Said {
                    colors: Some(colors.clone()),
                    reorder: Some(1),
                    ..said
                });
                assert_eq!(
                    (sps.matrix, sps.is_full_range, sps.reorder_depth),
                    (6, false, 1)
                );
            }
        }
        // How wide a pixel is: by a number, or two.
        let known = |number| Writer::default().bits(number, 8);
        let said = |across, down| known(255).bits(across, 16).bits(down, 16);
        for (aspect, expected) in [
            (known(0), None),
            (known(1), Some((1, 1))),
            (known(4), Some((16, 11))),
            (known(16), Some((2, 1))),
            (known(17), None),
            (said(64, 45), Some((64, 45))),
            (said(0, 45), None),
            (said(64, 0), None),
        ] {
            let sps = read(Said {
                aspect: Some(aspect),
                reorder: Some(2),
                ..Said::default()
            });
            assert_eq!((sps.pixel_aspect, sps.reorder_depth), (expected, 2));
        }
        // It ends too early.
        let mut unit = Set {
            vui: Some(
                Said {
                    and_more: true,
                    ..Said::default()
                }
                .writer(),
            ),
            ..Set::new(77)
        }
        .unit();
        unit.truncate(unit.len() - 3);
        assert_eq!(Sps::read(&unit), None);
    }

    #[test]
    fn a_picture_waits_for_as_many_as_may_come_before_it() {
        let said = |reorder| {
            Said {
                reorder,
                ..Said::default()
            }
            .writer()
        };
        let depth = |set: Set| set.read().reorder_depth;
        let set = Set::new(100);
        let samples = samples(1, [0, 0]);
        let set = Set { samples, ..set };
        // As many as the level has room for, of pictures of 1920 by 1088.
        assert_eq!(depth(set.clone()), 4);
        for (level, blocks, expected) in [
            (10, [22, 18], 1),
            (11, [22, 18], 2),
            (12, [22, 18], 6),
            (13, [22, 18], 6),
            (20, [22, 18], 6),
            (21, [22, 18], 12),
            (22, [45, 36], 5),
            (30, [45, 36], 5),
            (31, [80, 45], 5),
            (32, [80, 45], 5),
            (40, [80, 45], 9),
            (41, [80, 45], 9),
            (42, [120, 68], 4),
            (50, [120, 68], 13),
            (51, [240, 135], 5),
            (52, [240, 135], 5),
            (60, [512, 270], 5),
            (62, [512, 270], 5),
            // No more than there may ever be.
            (62, [22, 18], 16),
            // Larger than it may be there, so that none waits.
            (10, [120, 68], 0),
            // No such level.
            (99, [120, 68], 16),
        ] {
            let set = Set {
                level,
                blocks,
                ..set.clone()
            };
            assert_eq!(depth(set), expected, "{level}, {blocks:?}");
        }
        // Level 1b, in the profiles that have it as 11.
        let small = Set {
            level: 11,
            limits: 0x10,
            blocks: [11, 9],
            ..Set::new(77)
        };
        assert_eq!(depth(small.clone()), 4);
        assert_eq!(depth(Set { limits: 0, ..small }), 9);
        // In the others that bit is something else.
        let vui = Some(said(Some(9)));
        let small = Set {
            level: 11,
            limits: 0x10,
            blocks: [11, 9],
            vui,
            ..set.clone()
        };
        assert_eq!(depth(small), 9);
        // As many as it says, if that isn't more than that.
        for (reorder, expected) in [(0, 0), (2, 2), (4, 4), (5, 4), (1000, 4)] {
            let vui = Some(said(Some(reorder)));
            assert_eq!(depth(Set { vui, ..set.clone() }), expected);
        }
        let vui = Some(said(None));
        assert_eq!(depth(Set { vui, ..set.clone() }), 4);
        // All are made from no others, in some profiles, if that bit is there.
        let limits = 0x10;
        assert_eq!(
            depth(Set {
                limits,
                ..set.clone()
            }),
            0
        );
        assert_eq!(
            depth(Set {
                limits,
                ..Set::new(77)
            }),
            4
        );
        let vui = Some(said(Some(2)));
        assert_eq!(
            depth(Set {
                limits,
                vui,
                ..set.clone()
            }),
            2
        );
        // The order that they are shown in is that of the packets.
        let order = Writer::default().unsigned(2);
        assert_eq!(
            depth(Set {
                order: order.clone(),
                ..set.clone()
            }),
            0
        );
        let vui = Some(said(Some(2)));
        assert_eq!(
            depth(Set {
                order,
                vui,
                ..set.clone()
            }),
            0
        );
        // Or is said by more.
        let order = Writer::default().unsigned(1).flag(false);
        let order = order.signed(-3).signed(7).unsigned(3);
        let order = order.signed(1).signed(-2).signed(3);
        assert_eq!(
            depth(Set {
                order,
                ..set.clone()
            }),
            4
        );
        let order = Writer::default().unsigned(3);
        assert_eq!(Sps::read(&Set { order, ..set }.unit()), None);
    }

    /// Bytes that are only there so that it doesn't look like the start of a unit.
    #[test]
    fn what_is_escaped_is_read_as_it_was() {
        assert_eq!(
            without_escapes(&[0, 0, 3, 1, 0, 0, 3, 0, 0, 3]),
            [0, 0, 1, 0, 0, 0, 0]
        );
        assert_eq!(
            without_escapes(&[0, 3, 0, 0, 4, 3, 0, 0, 0, 3]),
            [0, 3, 0, 0, 4, 3, 0, 0, 0]
        );
        // As in most, whose times are small numbers of 32 bits.
        let said = Said {
            and_more: true,
            reorder: Some(1),
            ..Said::default()
        };
        let vui = Some(said.writer());
        let unit = Set {
            vui,
            ..Set::new(77)
        }
        .unit();
        assert!(unit.windows(3).any(|bytes| bytes == [0, 0, 3]), "{unit:x?}");
        assert_eq!(Sps::read(&unit).unwrap().reorder_depth, 1);
    }

    /// All else is as it was, bit by bit, wherever it is by then.
    #[test]
    fn a_set_is_as_if_nothing_were_cropped() {
        let said = Said {
            and_more: true,
            reorder: Some(1),
            ..Said::default()
        };
        for vui in [None, Some(said.writer())] {
            for blocks in [[1, 1], [120, 68]] {
                let of = |crop| {
                    let set = Set {
                        crop,
                        blocks,
                        vui: vui.clone(),
                        ..Set::new(77)
                    };
                    set.unit()
                };
                let whole = of(None);
                assert_eq!(Sps::uncropped(&whole).unwrap(), whole);
                for last in 0..=7 {
                    let set = of(Some([0, last, 2, 3]));
                    assert_ne!(set, whole);
                    assert_eq!(Sps::uncropped(&set).unwrap(), whole, "{last}");
                }
            }
        }
        // It is still of the kind that it was.
        let mut other = Set::new(77).unit();
        other[0] = 0x27;
        assert_eq!(Sps::uncropped(&other).unwrap(), other);
        assert_eq!(Sps::read(&other).unwrap().number, 0);
        assert_eq!(Sps::uncropped(&other[..5]), None);
        assert_eq!(Sps::uncropped(&[]), None);
    }

    #[test]
    fn what_is_written_is_escaped() {
        for (data, escaped) in [
            (&[0, 0, 0, 0, 0][..], &[0, 0, 3, 0, 0, 3, 0][..]),
            (&[0, 0, 1, 0, 0, 2], &[0, 0, 3, 1, 0, 0, 3, 2]),
            (&[0, 0, 3, 0, 3], &[0, 0, 3, 3, 0, 3]),
            (&[0, 0, 4, 0, 1], &[0, 0, 4, 0, 1]),
        ] {
            assert_eq!(with_escapes(data), escaped);
            assert_eq!(without_escapes(escaped), data);
        }
    }

    /// Whatever the lengths are written in; and nothing is left of what is cut short.
    #[test]
    fn units_may_be_told_apart_by_marks() {
        for length_bytes in 1..=4 {
            let length = |of: u8| [&[0; 3][4 - length_bytes..], &[of]].concat();
            let packet = [
                &length(2)[..],
                &[0x65, 9],
                &length(1),
                &[7],
                &length(5),
                &[1],
            ]
            .concat();
            let expected = [0, 0, 0, 1, 0x65, 9, 0, 0, 0, 1, 7];
            assert_eq!(to_annex_b(&packet, length_bytes), expected);
        }
        let sets = ParameterSets {
            sps: vec![&[0x67, 1], &[0x67, 2]],
            pps: vec![&[0x68]],
        };
        let expected = [
            [0, 0, 0, 1, 0x67, 1].as_slice(),
            &[0, 0, 0, 1, 0x67, 2],
            &[0, 0, 0, 1, 0x68],
        ];
        assert_eq!(sets.to_annex_b(), expected.concat());
    }

    /// A slice names a picture parameter set, and that the other: by numbers.
    #[test]
    fn sets_are_found_by_their_numbers() {
        let unit = |head: u8, writer: Writer| {
            let mut unit = writer.unit();
            unit[0] = head;
            unit
        };
        let numbers = |pps, sps| Writer::default().unsigned(pps).unsigned(sps);
        for (pps, sps, is) in [
            (0, 0, true),
            (3, 1, true),
            (255, 31, true),
            (256, 0, false),
            (0, 32, false),
        ] {
            let found = numbers_of_pps(&unit(0x68, numbers(pps, sps)));
            assert_eq!(found, is.then_some((pps, sps)));
        }
        let slice = |block, kind, pps| {
            let start = Writer::default().unsigned(block).unsigned(kind);
            // More than is looked at.
            let more = (0..20).fold(Writer::default().unsigned(pps), |all, _| all.bits(0, 32));
            unit(0x65, start.all(more))
        };
        for (block, kind, pps, found) in [
            (0, 7, 0, Some(0)),
            (0, 2, 5, Some(5)),
            // Which has bytes that are only there to escape others.
            ((1 << 23) - 1, 9, 255, Some(255)),
            (0, 7, 256, None),
        ] {
            assert_eq!(pps_of_slice(&slice(block, kind, pps)), found, "{pps}");
        }
        let escaped = slice((1 << 23) - 1, 9, 255);
        assert_eq!(escaped[1..5], [0, 0, 3, 1]);
        for cut_short in [&[][..], &[0x65], &[0x65, 0x80]] {
            assert_eq!(pps_of_slice(cut_short), None);
            assert_eq!(numbers_of_pps(cut_short), None);
        }
    }

    #[test]
    fn only_a_set_is_read() {
        let mut unit = Set::new(77).unit();
        for (head, is) in [(0x67, true), (0x27, true), (0x68, false), (0x65, false)] {
            unit[0] = head;
            assert_eq!(Sps::read(&unit).is_some(), is, "{head:x}");
        }
        assert_eq!(Sps::read(&[]), None);
        // Cut short anywhere: what is after the last thing said is of no use.
        unit[0] = 0x67;
        for length in 0..unit.len() - 1 {
            assert_eq!(Sps::read(&unit[..length]), None, "{length}");
        }
    }

    /// Whatever the bytes are, it says something or nothing.
    #[test]
    fn no_bytes_are_too_much_for_it() {
        let said = Said {
            and_more: true,
            reorder: Some(1),
            ..Said::default()
        };
        let vui = Some(said.writer());
        let samples = samples(1, [0, 0]);
        let whole = Set {
            vui,
            samples,
            ..Set::new(100)
        }
        .unit();
        let mut random = 1_u32;
        let mut next = || {
            random ^= random << 13;
            random ^= random >> 17;
            random ^= random << 5;
            random
        };
        for _ in 0..200_000 {
            let mut unit = whole.clone();
            for _ in 0..=next() % 3 {
                let at = next() as usize % unit.len();
                unit[at] = next() as u8;
            }
            if let Some(sps) = Sps::read(&unit) {
                let Rect {
                    x,
                    y,
                    width,
                    height,
                } = sps.visible_rect;
                assert!(width > 0 && x as u32 + width <= sps.coded_size.width);
                assert!(height > 0 && y as u32 + height <= sps.coded_size.height);
                assert!(sps.reorder_depth <= 16);
            }
            // Whatever becomes of its end, there is one after all that is read.
            let ended = [&unit[..], &[0xff; 16]].concat();
            let (read, uncropped) = (Sps::read(&ended), Sps::uncropped(&ended));
            assert_eq!(read.is_some(), uncropped.is_some());
            if let (Some(read), Some(uncropped)) = (read, uncropped) {
                let Size { width, height } = read.coded_size;
                let expected = Sps {
                    visible_rect: Rect::new(0, 0, width, height),
                    ..read
                };
                assert_eq!(Sps::read(&uncropped), Some(expected));
            }
            let _ = (pps_of_slice(&unit), numbers_of_pps(&unit));
            let _ = ParameterSets::of_record(&unit);
            let _ = ParameterSets::of_packet(&unit, 1 + unit.len() % 4);
        }
    }

    #[test]
    fn a_packet_is_units_after_their_lengths() {
        let packet = [0, 0, 0, 2, 0x67, 9, 0, 0, 0, 0, 0, 0, 0, 1, 0x65];
        let found: Vec<_> = units(&packet, 4).collect();
        assert_eq!(found, [&[0x67, 9][..], &[], &[0x65]]);
        // Up to one that is cut short, in its length or after it.
        assert_eq!(units(&packet[..14], 4).count(), 2);
        assert_eq!(units(&packet[..12], 4).count(), 2);
        assert_eq!(units(&packet[..5], 4).count(), 0);
        assert_eq!(units(&[1, 0x65, 2, 0x41, 9], 1).count(), 2);
        assert_eq!(units(&[0, 1, 0x65, 1, 0], 2).count(), 1);
        for (byte, expected) in [(0xfc, 1), (0xfd, 2), (0xfe, 3), (0xff, 4)] {
            assert_eq!(length_bytes(&[1, 77, 0, 40, byte, 0xe1]), expected);
        }
        assert_eq!(length_bytes(&[1, 77, 0]), 4);
    }

    #[test]
    fn sets_are_in_a_record_or_among_the_units_of_a_packet() {
        let (one, other) = ([0x67, 77, 1, 40, 9], [0x67, 100, 2, 41]);
        let (first, second) = ([0x68, 1, 2], [0x68, 3]);
        let sets = ParameterSets {
            sps: vec![&one, &other],
            pps: vec![&first, &second],
        };
        // As it is in a file: the profile and all are the first set's.
        let record = [
            &[1, 77, 1, 40, 0xfd, 0xe2, 0, 5][..],
            &one,
            &[0, 4],
            &other,
            &[2, 0, 3],
            &first,
            &[0, 2],
            &second,
        ];
        let record = record.concat();
        assert_eq!(sets.to_record(2).unwrap(), record);
        assert_eq!(ParameterSets::of_record(&record).unwrap(), sets);
        // More may follow, that some profiles say again.
        let longer = [&record[..], &[0xfd, 0xf8, 0xf8, 0]].concat();
        assert_eq!(ParameterSets::of_record(&longer).unwrap(), sets);
        for length in 0..record.len() {
            assert_eq!(
                ParameterSets::of_record(&record[..length]),
                None,
                "{length}"
            );
        }
        let mut later = record.clone();
        later[0] = 2;
        assert_eq!(ParameterSets::of_record(&later), None);

        let packet = [
            &[2, 9, 0x10, 5][..],
            &one,
            &[3],
            &first,
            &[4],
            &other,
            &[2],
            &second,
        ];
        let packet = [&packet.concat()[..], &[2, 0x65, 0]].concat();
        assert_eq!(ParameterSets::of_packet(&packet, 1), sets);
        let none = ParameterSets::of_packet(&[2, 0x65, 0], 1);
        assert_eq!(none, ParameterSets::default());

        // There is none without either, or with more than it can say.
        assert_eq!(none.to_record(4), None);
        let of = |sps: usize, pps: usize| ParameterSets {
            sps: vec![&one; sps],
            pps: vec![&first; pps],
        };
        for (sps, pps, is) in [
            (1, 0, false),
            (0, 1, false),
            (31, 255, true),
            (32, 1, false),
            (1, 256, false),
        ] {
            assert_eq!(of(sps, pps).to_record(4).is_some(), is, "{sps}, {pps}");
        }
        let long = vec![0x67; 0x1_0000];
        for (length, is) in [(0xffff, true), (0x1_0000, false), (3, false)] {
            let sps = vec![&long[..length]];
            let sets = ParameterSets {
                sps,
                pps: vec![&first],
            };
            assert_eq!(sets.to_record(4).is_some(), is, "{length}");
        }
    }
}
