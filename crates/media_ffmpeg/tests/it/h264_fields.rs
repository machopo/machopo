//! H.264 whose pictures come a field at a time, written here a bit at a time:
//! no encoder at hand makes one, let alone one with fields missing. OpenH264, which
//! some systems have alone, decodes none of it: nothing is tested there.

use media_ffmpeg::{SystemH264Decoder, SystemVideoFrame};

use crate::clip::{LIMITS, Random};
use crate::system_h264::bytes;

#[derive(Default)]
struct Bits(Vec<bool>);

impl Bits {
    fn bits(mut self, value: u32, count: u32) -> Self {
        self.0
            .extend((0..count).rev().map(|bit| value >> bit & 1 == 1));
        self
    }

    /// `ue(v)`; `se(v)` of 0 is the same.
    fn golomb(self, value: u32) -> Self {
        let len = (value + 1).ilog2();
        self.bits(0, len).bits(value + 1, len + 1)
    }

    fn bytes(mut self, value: u8, count: usize) -> Self {
        self.0.resize(self.0.len().next_multiple_of(8), false);
        for _ in 0..count {
            self = self.bits(value.into(), 8);
        }
        self
    }

    /// A NAL unit after its start code, with what keeps start codes out of it.
    fn nal(self, header: u8) -> Vec<u8> {
        let mut bits = self.bits(1, 1).0;
        bits.resize(bits.len().next_multiple_of(8), false);
        let mut nal = vec![0, 0, 0, 1, header];
        for byte in bits.chunks(8) {
            let byte = byte.iter().fold(0, |byte, bit| byte << 1 | u8::from(*bit));
            if byte <= 3 && nal[5..].ends_with(&[0, 0]) {
                nal.push(3);
            }
            nal.push(byte);
        }
        nal
    }
}

/// The parameters of pictures 16 wide and `rows` times 32 high, of which
/// `held` are held back to be shown in another order.
fn parameters(rows: u32, held: u32) -> Vec<u8> {
    let sequence = Bits::default()
        .bits(77, 8) // Main profile.
        .bits(0, 8)
        .bits(30, 8) // Level 3.
        .golomb(0) // Its id.
        .golomb(0) // `frame_num` has 4 bits.
        .golomb(2) // Shown in the order they are decoded.
        .golomb(2) // Two references.
        .bits(0, 1)
        .golomb(0) // One macroblock wide.
        .golomb(rows - 1) // A macroblock high in each field.
        .bits(0, 1) // Not only frames.
        .bits(0, 1)
        .bits(1, 1) // `direct_8x8_inference_flag`.
        .bits(0, 1)
        .bits(1, 1) // The VUI: nothing in it but the restriction.
        .bits(0, 8)
        .bits(1, 1)
        .bits(1, 1)
        .golomb(0)
        .golomb(0)
        .golomb(10)
        .golomb(10)
        .golomb(held)
        .golomb(2);
    let picture = Bits::default()
        .golomb(0)
        .golomb(0)
        .bits(0, 2)
        .golomb(0)
        .golomb(0)
        .golomb(0)
        .bits(0, 3)
        .golomb(0)
        .golomb(0)
        .golomb(0)
        .bits(0, 3);
    [sequence.nal(0x67), picture.nal(0x68)].concat()
}

#[derive(Clone, Copy, PartialEq)]
enum Structure {
    Frame,
    Top,
    Bottom,
}

/// A picture, or a field of one, all of one gray.
#[derive(Clone, Copy)]
struct Picture {
    frame_num: u32,
    structure: Structure,
    /// Starts anew: nothing before it is a reference.
    idr: bool,
    /// Whether a later one may be decoded from it.
    reference: bool,
    gray: u8,
}

impl Picture {
    fn nal(self, rows: u32) -> Vec<u8> {
        let mut slice = Bits::default()
            .golomb(0)
            .golomb(7) // All of it I slices.
            .golomb(0)
            .bits(self.frame_num % 16, 4);
        slice = match self.structure {
            Structure::Frame => slice.bits(0, 1),
            Structure::Top => slice.bits(0b10, 2),
            Structure::Bottom => slice.bits(0b11, 2),
        };
        if self.idr {
            slice = slice.golomb(0).bits(0, 2);
        } else if self.reference {
            slice = slice.bits(0, 1);
        }
        slice = slice.golomb(0);
        let macroblocks = if self.structure == Structure::Frame {
            2 * rows
        } else {
            rows
        };
        for _ in 0..macroblocks {
            // One of plain samples.
            slice = slice.golomb(25).bytes(self.gray, 256 + 128);
        }
        slice.nal(match (self.idr, self.reference) {
            (true, _) => 0x65,
            (false, true) => 0x61,
            (false, false) => 0x01,
        })
    }
}

/// A decoder, if the system has one of fields.
fn decoder(threads: u32) -> Option<SystemH264Decoder> {
    let has_one = SystemH264Decoder::takes_fields();
    has_one.then(|| SystemH264Decoder::new(LIMITS, threads).unwrap())
}

/// Decodes `pictures` and keeps what comes out, with the bytes it had when it
/// did; the packets that are broken to the decoder are left out.
fn decode(
    mut decoder: SystemH264Decoder,
    pictures: &[Picture],
    rows: u32,
    held: u32,
) -> Vec<(Vec<u8>, SystemVideoFrame)> {
    let mut kept = Vec::new();
    let mut take = |decoder: &mut SystemH264Decoder| {
        while let Some(frame) = decoder.receive().transpose() {
            if let Ok(frame) = frame {
                kept.push((bytes(&frame), frame));
            }
        }
    };
    let mut before = parameters(rows, held);
    for (at, picture) in pictures.iter().enumerate() {
        let packet = [std::mem::take(&mut before), picture.nal(rows)].concat();
        let _ = decoder.send(&packet, at as i64);
        take(&mut decoder);
    }
    decoder.finish();
    take(&mut decoder);
    kept
}

fn first_rows(frame: &SystemVideoFrame) -> [u8; 2] {
    [0, 1].map(|row| frame.planes()[0].row(row).unwrap()[0])
}

const TOP: Picture = Picture {
    frame_num: 0,
    structure: Structure::Top,
    idr: false,
    reference: true,
    gray: 0,
};
const BOTTOM: Picture = Picture {
    structure: Structure::Bottom,
    ..TOP
};

#[test]
fn two_fields_are_one_picture() {
    let pictures = [
        Picture {
            idr: true,
            gray: 50,
            ..TOP
        },
        Picture { gray: 60, ..BOTTOM },
        Picture {
            frame_num: 1,
            gray: 70,
            ..TOP
        },
        Picture {
            frame_num: 1,
            gray: 80,
            ..BOTTOM
        },
    ];
    for threads in [1, 4] {
        let Some(decoder) = decoder(threads) else {
            return;
        };
        let shown: Vec<_> = decode(decoder, &pictures, 1, 0)
            .iter()
            .map(|(_, frame)| first_rows(frame))
            .collect();
        assert_eq!(shown, [[50, 60], [70, 80]], "{threads} threads");
    }
}

/// A bug of FFmpeg's that we live with (`soundness.md`): it gives out a field
/// alone when the ones before it had no other half, and draws the other half
/// of this one into it when it comes after all. One that has it mended leaves the
/// field as it was.
#[test]
fn a_field_given_out_alone_may_get_its_other_half() {
    let Some(decoder) = decoder(1) else {
        return;
    };
    let pictures = [
        Picture {
            idr: true,
            gray: 50,
            ..TOP
        },
        Picture { gray: 60, ..BOTTOM },
        Picture {
            frame_num: 1,
            gray: 70,
            ..TOP
        },
        Picture {
            frame_num: 2,
            gray: 80,
            ..TOP
        },
        Picture {
            frame_num: 3,
            gray: 90,
            ..TOP
        },
        Picture {
            frame_num: 3,
            gray: 100,
            ..BOTTOM
        },
    ];
    let kept = decode(decoder, &pictures, 1, 0);
    let (was, alone) = &kept[1];
    assert!(
        was[..alone.width() as usize * 2]
            .iter()
            .all(|gray| *gray == 90)
    );
    let is_mended = first_rows(alone) == [90, 90];
    assert!(is_mended || first_rows(alone) == [90, 100]);
    assert_eq!(rows_changed(was, alone), [false, !is_mended]);
    assert_eq!(first_rows(&kept[0].1), [50, 60]);
}

/// Whether any of the even rows, and any of the odd ones, isn't what it `was`.
fn rows_changed(was: &[u8], frame: &SystemVideoFrame) -> [bool; 2] {
    let (mut was, mut changed) = (was, [false; 2]);
    for plane in frame.planes() {
        for (at, row) in plane.rows().enumerate() {
            changed[at % 2] |= was.split_off(..row.len()).unwrap() != row;
        }
    }
    assert!(was.is_empty());
    changed
}

/// Both halves in one packet, as MP4 has them, are one picture whatever was
/// missing before.
#[test]
fn two_fields_of_a_packet_are_one_picture_after_missing_ones() {
    let Some(mut decoder) = decoder(1) else {
        return;
    };
    let packets = [
        vec![
            Picture {
                idr: true,
                gray: 50,
                ..TOP
            },
            Picture { gray: 60, ..BOTTOM },
        ],
        vec![Picture {
            frame_num: 1,
            gray: 70,
            ..TOP
        }],
        vec![Picture {
            frame_num: 2,
            gray: 80,
            ..TOP
        }],
        vec![
            Picture {
                frame_num: 3,
                gray: 90,
                ..TOP
            },
            Picture {
                frame_num: 3,
                gray: 100,
                ..BOTTOM
            },
        ],
    ];
    let mut shown = Vec::new();
    let mut before = parameters(1, 0);
    for packet in packets {
        let its = packet.into_iter().flat_map(|picture| picture.nal(1));
        let packet: Vec<u8> = before.drain(..).chain(its).collect();
        decoder.send(&packet, 0).unwrap();
        while let Some(frame) = decoder.receive().unwrap() {
            shown.push(first_rows(&frame));
        }
    }
    assert_eq!(shown, [[50, 60], [90, 100]]);
}

/// Fields and frames in any order, on any number of threads. The exception is
/// the other half of a field, as above: never more than that.
#[test]
fn a_picture_given_out_stays_as_it_was() {
    let mut random = Random::new(7);
    let (mut given_out, mut changed) = (0, Vec::new());
    for round in 0..600 {
        let (rows, held, threads) = (1 + random.below(3), random.below(3), 1 + random.below(4));
        let Some(decoder) = decoder(threads) else {
            return;
        };
        let mut frame_num = 0;
        let pictures: Vec<_> = (0..24)
            .map(|at| {
                let idr = at == 0 || random.below(16) == 0;
                frame_num = if idr {
                    0
                } else {
                    frame_num + u32::from(random.below(3) != 0)
                };
                Picture {
                    frame_num,
                    structure: match random.below(8) {
                        0 => Structure::Frame,
                        1..=4 => Structure::Top,
                        _ => Structure::Bottom,
                    },
                    idr,
                    reference: idr || random.below(4) != 0,
                    gray: 16 + at * 8,
                }
            })
            .collect();
        let kept = decode(decoder, &pictures, rows, held);
        given_out += kept.len();
        if kept
            .iter()
            .any(|(was, frame)| rows_changed(was, frame) == [true; 2])
        {
            changed.push((round, threads));
        }
    }
    assert!(given_out > 5000, "only {given_out} pictures");
    assert!(
        changed.is_empty(),
        "{} rounds (round, threads): {changed:?}",
        changed.len()
    );
}

/// The decoder reads the size again for each picture.
#[test]
fn the_size_may_change_midway() {
    let Some(mut decoder) = decoder(1) else {
        return;
    };
    let (small, large) = (
        [
            parameters(1, 0),
            Picture {
                idr: true,
                gray: 50,
                ..TOP
            }
            .nal(1),
        ]
        .concat(),
        [
            parameters(3, 0),
            Picture {
                idr: true,
                structure: Structure::Frame,
                gray: 90,
                ..TOP
            }
            .nal(3),
        ]
        .concat(),
    );
    let mut sizes = Vec::new();
    for packet in [&small, &Picture { gray: 60, ..BOTTOM }.nal(1), &large] {
        decoder.send(packet, 0).unwrap();
        while let Some(frame) = decoder.receive().unwrap() {
            sizes.push((frame.width(), frame.height(), first_rows(&frame)));
        }
    }
    assert_eq!(sizes, [(16, 32, [50, 60]), (16, 96, [90, 90])]);
}
