//! A clip's packets, as `packets.py` writes them.
use std::io::Read;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Codec { H264, Vp9 }

pub struct Packet { pub pts: i64, pub key: bool, pub data: Vec<u8> }

pub struct Clip { pub codec: Codec, pub width: u32, pub height: u32, pub packets: Vec<Packet> }

impl Clip {
    pub fn read(mut from: impl Read) -> Self {
        let mut bytes = Vec::new();
        from.read_to_end(&mut bytes).unwrap();
        let mut at = 0;
        let mut take = |n: usize| { at += n; &bytes[at - n..at] };
        let mut u32_ = || u32::from_le_bytes(take(4).try_into().unwrap());
        let (codec, width, height, count) = (u32_(), u32_(), u32_(), u32_());
        let packets = (0..count).map(|_| {
            let pts = i64::from_le_bytes(take(8).try_into().unwrap());
            let key = u32::from_le_bytes(take(4).try_into().unwrap()) != 0;
            let length = u32::from_le_bytes(take(4).try_into().unwrap());
            Packet { pts, key, data: take(length as usize).to_vec() }
        }).collect();
        Self { codec: if codec == 1 { Codec::H264 } else { Codec::Vp9 }, width, height, packets }
    }
}

/// FNV-1a over 8 bytes at a time: a picture's, to tell two apart.
pub struct Hash(pub u64);
impl Hash {
    pub fn new() -> Self { Self(0xcbf2_9ce4_8422_2325) }
    pub fn add(&mut self, bytes: &[u8]) {
        let (words, rest) = bytes.as_chunks::<8>();
        for word in words { self.0 = (self.0 ^ u64::from_le_bytes(*word)).wrapping_mul(0x100_0000_01b3).rotate_left(23); }
        for byte in rest { self.0 = (self.0 ^ u64::from(*byte)).wrapping_mul(0x100_0000_01b3); }
    }
}

/// The hash of a picture from its rows: the luma's, then the chroma's as NV12 has them.
pub fn hash_nv12(width: usize, height: usize, y: &[u8], y_stride: usize, uv: &[u8], uv_stride: usize) -> u64 {
    let mut hash = Hash::new();
    for row in 0..height { hash.add(&y[row * y_stride..][..width]); }
    for row in 0..height.div_ceil(2) { hash.add(&uv[row * uv_stride..][..width.next_multiple_of(2)]); }
    hash.0
}
