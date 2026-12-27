//! What `packets.py` writes: u32 codec (0 H.264 in Annex B, 2 AAC), rate or width, channels or height, the
//! extradata's length, the packets' count; the extradata; each packet: i64 time in 100 ns, u32 whether a key, u32 length, its bytes.
use std::io::Read;

pub struct Packet { pub pts: i64, pub key: bool, pub data: Vec<u8> }
pub struct Clip { pub codec: u32, pub a: u32, pub b: u32, pub extra: Vec<u8>, pub packets: Vec<Packet> }

impl Clip {
    pub fn read(mut from: impl Read) -> Self {
        let mut all = Vec::new();
        from.read_to_end(&mut all).unwrap();
        let mut at = 0;
        let mut take = |n: usize| { let piece = all[at..at + n].to_vec(); at += n; piece };
        let four = |v: Vec<u8>| u32::from_le_bytes(v.try_into().unwrap());
        let head: Vec<u32> = (0..5).map(|_| four(take(4))).collect();
        let extra = take(head[3] as usize);
        let packets = (0..head[4]).map(|_| {
            let pts = i64::from_le_bytes(take(8).try_into().unwrap());
            let key = four(take(4)) != 0;
            let n = four(take(4)) as usize;
            Packet { pts, key, data: take(n) }
        }).collect();
        Self { codec: head[0], a: head[1], b: head[2], extra, packets }
    }
}

pub struct Random(pub u64);
impl Random {
    pub fn next(&mut self) -> u64 { self.0 ^= self.0 << 13; self.0 ^= self.0 >> 7; self.0 ^= self.0 << 17; self.0 }
    pub fn below(&mut self, n: usize) -> usize { (self.next() % n.max(1) as u64) as usize }
}

/// `data` with a few bits changed, cut short, or with a piece written over.
pub fn damage(data: &[u8], random: &mut Random) -> Vec<u8> {
    let mut data = data.to_vec();
    if data.is_empty() { return data; }
    match random.below(3) {
        0 => for _ in 0..1 + random.below(8) { let at = random.below(data.len()); data[at] ^= 1 << random.below(8); },
        1 => data.truncate(random.below(data.len())),
        _ => { let at = random.below(data.len()); let to = (at + 1 + random.below(64)).min(data.len()); for byte in &mut data[at..to] { *byte = random.next() as u8; } }
    }
    data
}
