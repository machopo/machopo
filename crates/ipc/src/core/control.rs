//! The core's own messages, at a destination no layer above has
//! ([`CONTROL_DESTINATION`]): what hands a region over and says one may be
//! written again ([`super::region`]), how many of a pipe's bytes are in
//! its ring and how many were read ([`super::pipe`]), and what the end
//! that makes regions pulls of a getter the peer sent it
//! (`crate::getter`). They are bytes laid out by hand, a tag and
//! little-endian fields, so the core needs no serializer to read what a
//! peer sent it.

use super::frame::BadMessage;

/// The destination of the core's own messages.
pub const CONTROL_DESTINATION: u32 = u32::MAX;

/// One of the core's own messages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Control {
    /// The regions the sender has read what was in: each may be written
    /// again.
    Released(Vec<u32>),
    /// A region the receiver has from now on, its handle with the
    /// message: `writable` for one the receiver writes into (its pool's),
    /// otherwise one it reads (its table's).
    Granted {
        number: u32,
        len: u32,
        writable: bool,
    },
    /// The sender had no free region for `len` bytes and would have one
    /// more: for the end that makes regions, which grants it or doesn't.
    Wanted { len: u32 },
    /// A region of a lane, with its handle: `len` bytes the receiver
    /// writes for one other peer of the sender's to read (the sender made
    /// it, and reads none of it but to copy it on). The receiver maps it
    /// and says so (`Mapped`) before the sender hands it to that reader.
    LaneGranted { number: u32, len: u32, lane: u32 },
    /// `Wanted`, for a lane's region.
    LaneWanted { len: u32, lane: u32 },
    /// The lane's region `number` is mapped by the end that writes it.
    Mapped { number: u32 },
    /// The lane is over (its reader is gone): its regions are nobody's.
    LaneClosed { lane: u32 },
    /// The region `number`, which the receiver reads, is no more (it was
    /// of a lane that is over, or a ring no pipe has): the receiver unmaps
    /// it, and no message names it after.
    Withdrawn { number: u32 },
    /// A pipe the sender will write, its bytes in the region `ring` (one
    /// the receiver was granted, to read): the receiver holds at most the
    /// ring's length of them unread. The ring is the pipe's until the
    /// receiver closes it.
    PipeOpened { pipe: u32, ring: u32 },
    /// The pipe's next `count` bytes are in its ring, after those before.
    PipeData { pipe: u32, count: u32 },
    /// The pipe's reader read `count` more bytes: its writer may send
    /// that many more.
    PipeRead { pipe: u32, count: u64 },
    /// The pipe's writer is done: what was sent is all of it.
    PipeEnded { pipe: u32 },
    /// The pipe's reader let it go, whether it read to its end or not:
    /// its writer stops if it hasn't, and its ring may be another pipe's.
    /// Sent once a pipe.
    PipeClosed { pipe: u32 },
    /// A ring the receiver writes the bytes of the pipes the sender pulls
    /// from it into, its handle with the message: the sender made it,
    /// reads it, and says which pipe it is whose (`GetterRead`).
    RingGranted { number: u32, len: u32 },
    /// The sender pulls `len` bytes from `offset` of the getter `getter`
    /// the receiver sent it: as the pipe `pipe`, which the receiver writes
    /// into the ring `ring` (one granted to it, free). The ring is the
    /// pipe's until the receiver has ended the pipe and the sender closed
    /// it: when its reader closes first, the receiver stops and ends it.
    GetterRead {
        getter: u32,
        pipe: u32,
        ring: u32,
        offset: u64,
        len: u64,
    },
    /// The getter `getter` is let go: none of it is pulled again.
    GetterReleased { getter: u32 },
    /// A region of the direct channel `channel` the sender gave the
    /// receiver an end of (`crate::endpoint::DirectEnd`), its handle with the message:
    /// `writable` at the end that writes it, which maps it and says so
    /// (`DirectMapped`); otherwise at the one that reads it, which says
    /// so to the other, on the channel itself (`Released`). The sender
    /// made it, and the number is the region's at both ends.
    DirectGranted {
        number: u32,
        len: u32,
        channel: u32,
        writable: bool,
    },
    /// `Wanted`, for a region of the direct channel `channel`, which the
    /// sender writes.
    DirectWanted { len: u32, channel: u32 },
    /// The region `number` of the direct channel `channel` is mapped by
    /// the end that writes it.
    DirectMapped { number: u32, channel: u32 },
    /// The direct channel `channel`, which the sender wrote, is over: it
    /// is given no more regions for it.
    DirectClosed { channel: u32 },
}

const RELEASED: u8 = 0;
const GRANTED: u8 = 1;
const PIPE_OPENED: u8 = 2;
const PIPE_DATA: u8 = 3;
const PIPE_READ: u8 = 4;
const PIPE_ENDED: u8 = 5;
const PIPE_CLOSED: u8 = 6;
const WANTED: u8 = 7;
const LANE_GRANTED: u8 = 8;
const LANE_WANTED: u8 = 9;
const MAPPED: u8 = 10;
const LANE_CLOSED: u8 = 11;
const WITHDRAWN: u8 = 12;
const RING_GRANTED: u8 = 13;
const GETTER_READ: u8 = 14;
const GETTER_RELEASED: u8 = 15;
const DIRECT_GRANTED: u8 = 16;
const DIRECT_WANTED: u8 = 17;
const DIRECT_MAPPED: u8 = 18;
const DIRECT_CLOSED: u8 = 19;

fn word(bytes: &[u8]) -> Result<u32, BadMessage> {
    bytes
        .try_into()
        .map(u32::from_le_bytes)
        .map_err(|_| BadMessage::Rejected)
}

impl Control {
    /// The message's payload, after what `out` has.
    pub fn encode(&self, out: &mut Vec<u8>) {
        match self {
            Self::Released(numbers) => {
                out.push(RELEASED);
                for number in numbers {
                    out.extend_from_slice(&number.to_le_bytes());
                }
            }
            Self::Granted {
                number,
                len,
                writable,
            } => {
                out.push(GRANTED);
                out.extend_from_slice(&number.to_le_bytes());
                out.extend_from_slice(&len.to_le_bytes());
                out.push(u8::from(*writable));
            }
            Self::Wanted { len } => {
                out.push(WANTED);
                out.extend_from_slice(&len.to_le_bytes());
            }
            Self::LaneGranted { number, len, lane } => {
                out.push(LANE_GRANTED);
                out.extend_from_slice(&number.to_le_bytes());
                out.extend_from_slice(&len.to_le_bytes());
                out.extend_from_slice(&lane.to_le_bytes());
            }
            Self::LaneWanted { len, lane } => {
                out.push(LANE_WANTED);
                out.extend_from_slice(&len.to_le_bytes());
                out.extend_from_slice(&lane.to_le_bytes());
            }
            Self::Mapped { number } => {
                out.push(MAPPED);
                out.extend_from_slice(&number.to_le_bytes());
            }
            Self::LaneClosed { lane } => {
                out.push(LANE_CLOSED);
                out.extend_from_slice(&lane.to_le_bytes());
            }
            Self::Withdrawn { number } => {
                out.push(WITHDRAWN);
                out.extend_from_slice(&number.to_le_bytes());
            }
            Self::PipeOpened { pipe, ring } => {
                out.push(PIPE_OPENED);
                out.extend_from_slice(&pipe.to_le_bytes());
                out.extend_from_slice(&ring.to_le_bytes());
            }
            Self::PipeData { pipe, count } => {
                out.push(PIPE_DATA);
                out.extend_from_slice(&pipe.to_le_bytes());
                out.extend_from_slice(&count.to_le_bytes());
            }
            Self::PipeRead { pipe, count } => {
                out.push(PIPE_READ);
                out.extend_from_slice(&pipe.to_le_bytes());
                out.extend_from_slice(&count.to_le_bytes());
            }
            Self::PipeEnded { pipe } => {
                out.push(PIPE_ENDED);
                out.extend_from_slice(&pipe.to_le_bytes());
            }
            Self::PipeClosed { pipe } => {
                out.push(PIPE_CLOSED);
                out.extend_from_slice(&pipe.to_le_bytes());
            }
            Self::RingGranted { number, len } => {
                out.push(RING_GRANTED);
                out.extend_from_slice(&number.to_le_bytes());
                out.extend_from_slice(&len.to_le_bytes());
            }
            Self::GetterRead {
                getter,
                pipe,
                ring,
                offset,
                len,
            } => {
                out.push(GETTER_READ);
                out.extend_from_slice(&getter.to_le_bytes());
                out.extend_from_slice(&pipe.to_le_bytes());
                out.extend_from_slice(&ring.to_le_bytes());
                out.extend_from_slice(&offset.to_le_bytes());
                out.extend_from_slice(&len.to_le_bytes());
            }
            Self::GetterReleased { getter } => {
                out.push(GETTER_RELEASED);
                out.extend_from_slice(&getter.to_le_bytes());
            }
            Self::DirectGranted {
                number,
                len,
                channel,
                writable,
            } => {
                out.push(DIRECT_GRANTED);
                out.extend_from_slice(&number.to_le_bytes());
                out.extend_from_slice(&len.to_le_bytes());
                out.extend_from_slice(&channel.to_le_bytes());
                out.push(u8::from(*writable));
            }
            Self::DirectWanted { len, channel } => {
                out.push(DIRECT_WANTED);
                out.extend_from_slice(&len.to_le_bytes());
                out.extend_from_slice(&channel.to_le_bytes());
            }
            Self::DirectMapped { number, channel } => {
                out.push(DIRECT_MAPPED);
                out.extend_from_slice(&number.to_le_bytes());
                out.extend_from_slice(&channel.to_le_bytes());
            }
            Self::DirectClosed { channel } => {
                out.push(DIRECT_CLOSED);
                out.extend_from_slice(&channel.to_le_bytes());
            }
        }
    }

    /// How many handles come with the message.
    pub const fn handles(&self) -> usize {
        match self {
            Self::Granted { .. }
            | Self::LaneGranted { .. }
            | Self::RingGranted { .. }
            | Self::DirectGranted { .. } => 1,
            _ => 0,
        }
    }

    /// A payload read back: anything [`Control::encode`] doesn't write is
    /// a bad message.
    pub fn decode(payload: &[u8]) -> Result<Self, BadMessage> {
        let (&tag, rest) = payload.split_first().ok_or(BadMessage::Rejected)?;
        if tag == RELEASED {
            return match rest.as_chunks() {
                (numbers, []) => Ok(Self::Released(
                    numbers.iter().copied().map(u32::from_le_bytes).collect(),
                )),
                _ => Err(BadMessage::Rejected),
            };
        }
        // Every other message begins with a number: a region's, a pipe's
        // or a length.
        let (first, rest) = rest.split_at_checked(4).ok_or(BadMessage::Rejected)?;
        let first = word(first)?;
        match (tag, rest) {
            (GRANTED, &[a, b, c, d, writable @ (0 | 1)]) => Ok(Self::Granted {
                number: first,
                len: u32::from_le_bytes([a, b, c, d]),
                writable: writable == 1,
            }),
            (PIPE_OPENED, &[a, b, c, d]) => Ok(Self::PipeOpened {
                pipe: first,
                ring: u32::from_le_bytes([a, b, c, d]),
            }),
            (PIPE_DATA, &[a, b, c, d]) => Ok(Self::PipeData {
                pipe: first,
                count: u32::from_le_bytes([a, b, c, d]),
            }),
            (PIPE_READ, count) => Ok(Self::PipeRead {
                pipe: first,
                count: count
                    .try_into()
                    .map(u64::from_le_bytes)
                    .map_err(|_| BadMessage::Rejected)?,
            }),
            (WANTED, []) => Ok(Self::Wanted { len: first }),
            (LANE_GRANTED, &[a, b, c, d, e, f, g, h]) => Ok(Self::LaneGranted {
                number: first,
                len: u32::from_le_bytes([a, b, c, d]),
                lane: u32::from_le_bytes([e, f, g, h]),
            }),
            (LANE_WANTED, &[a, b, c, d]) => Ok(Self::LaneWanted {
                len: first,
                lane: u32::from_le_bytes([a, b, c, d]),
            }),
            (MAPPED, []) => Ok(Self::Mapped { number: first }),
            (LANE_CLOSED, []) => Ok(Self::LaneClosed { lane: first }),
            (WITHDRAWN, []) => Ok(Self::Withdrawn { number: first }),
            (PIPE_ENDED, []) => Ok(Self::PipeEnded { pipe: first }),
            (PIPE_CLOSED, []) => Ok(Self::PipeClosed { pipe: first }),
            (RING_GRANTED, &[a, b, c, d]) => Ok(Self::RingGranted {
                number: first,
                len: u32::from_le_bytes([a, b, c, d]),
            }),
            (GETTER_READ, rest) => {
                let (pipe, rest) = rest.split_at_checked(4).ok_or(BadMessage::Rejected)?;
                let (ring, rest) = rest.split_at_checked(4).ok_or(BadMessage::Rejected)?;
                let (offset, len) = rest.split_at_checked(8).ok_or(BadMessage::Rejected)?;
                let long = |bytes: &[u8]| {
                    bytes
                        .try_into()
                        .map(u64::from_le_bytes)
                        .map_err(|_| BadMessage::Rejected)
                };
                Ok(Self::GetterRead {
                    getter: first,
                    pipe: word(pipe)?,
                    ring: word(ring)?,
                    offset: long(offset)?,
                    len: long(len)?,
                })
            }
            (GETTER_RELEASED, []) => Ok(Self::GetterReleased { getter: first }),
            (DIRECT_GRANTED, &[a, b, c, d, e, f, g, h, writable @ (0 | 1)]) => {
                Ok(Self::DirectGranted {
                    number: first,
                    len: u32::from_le_bytes([a, b, c, d]),
                    channel: u32::from_le_bytes([e, f, g, h]),
                    writable: writable == 1,
                })
            }
            (DIRECT_WANTED, &[a, b, c, d]) => Ok(Self::DirectWanted {
                len: first,
                channel: u32::from_le_bytes([a, b, c, d]),
            }),
            (DIRECT_MAPPED, &[a, b, c, d]) => Ok(Self::DirectMapped {
                number: first,
                channel: u32::from_le_bytes([a, b, c, d]),
            }),
            (DIRECT_CLOSED, []) => Ok(Self::DirectClosed { channel: first }),
            _ => Err(BadMessage::Rejected),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cores_own_messages_read_back() {
        let messages = [
            Control::Released(vec![]),
            Control::Released(vec![1, u32::MAX, 0x0102_0304]),
            Control::Granted {
                number: 7,
                len: 1 << 16,
                writable: true,
            },
            Control::Granted {
                number: u32::MAX,
                len: 1 << 30,
                writable: false,
            },
            Control::Wanted { len: 0 },
            Control::Wanted { len: u32::MAX },
            Control::LaneGranted {
                number: 9,
                len: 1 << 16,
                lane: 1,
            },
            Control::LaneGranted {
                number: u32::MAX,
                len: 1 << 30,
                lane: u32::MAX,
            },
            Control::LaneWanted {
                len: 1 << 20,
                lane: 0x0102_0304,
            },
            Control::Mapped { number: 0 },
            Control::Mapped { number: u32::MAX },
            Control::LaneClosed { lane: 7 },
            Control::Withdrawn { number: 8 },
            Control::PipeOpened { pipe: 3, ring: 9 },
            Control::PipeData { pipe: 3, count: 0 },
            Control::PipeData {
                pipe: u32::MAX,
                count: u32::MAX,
            },
            Control::PipeRead { pipe: 3, count: 0 },
            Control::PipeRead {
                pipe: 4,
                count: u64::MAX,
            },
            Control::PipeEnded { pipe: 5 },
            Control::PipeClosed { pipe: 6 },
            Control::RingGranted {
                number: 4,
                len: 1 << 19,
            },
            Control::GetterRead {
                getter: 1,
                pipe: 2,
                ring: 3,
                offset: u64::MAX,
                len: 1 << 40,
            },
            Control::GetterReleased { getter: u32::MAX },
            Control::DirectGranted {
                number: 7,
                len: 1 << 18,
                channel: 3,
                writable: true,
            },
            Control::DirectGranted {
                number: u32::MAX,
                len: 1 << 30,
                channel: u32::MAX,
                writable: false,
            },
            Control::DirectWanted {
                len: 1 << 24,
                channel: 0x0102_0304,
            },
            Control::DirectMapped {
                number: 5,
                channel: 6,
            },
            Control::DirectClosed { channel: 9 },
        ];
        for control in &messages {
            let mut payload = vec![];
            control.encode(&mut payload);
            assert_eq!(Control::decode(&payload).as_ref(), Ok(control));
            assert_eq!(
                control.handles(),
                usize::from(matches!(
                    control,
                    Control::Granted { .. }
                        | Control::LaneGranted { .. }
                        | Control::RingGranted { .. }
                        | Control::DirectGranted { .. }
                ))
            );
        }
        // No two kinds are written alike.
        let tags: Vec<u8> = messages
            .iter()
            .map(|control| {
                let mut payload = vec![];
                control.encode(&mut payload);
                payload[0]
            })
            .collect();
        assert_eq!(
            tags,
            [
                0, 0, 1, 1, 7, 7, 8, 8, 9, 10, 10, 11, 12, 2, 3, 3, 4, 4, 5, 6, 13, 14, 15, 16, 16,
                17, 18, 19
            ]
        );
    }

    #[test]
    fn each_field_is_where_it_is_written() {
        let payload = |control: Control| {
            let mut payload = vec![0xaa];
            control.encode(&mut payload);
            payload
        };
        assert_eq!(
            payload(Control::Released(vec![0x0102_0304])),
            [0xaa, 0, 4, 3, 2, 1],
            "after what was there"
        );
        assert_eq!(
            payload(Control::Granted {
                number: 0x0102_0304,
                len: 0x0506_0708,
                writable: true
            }),
            [0xaa, 1, 4, 3, 2, 1, 8, 7, 6, 5, 1]
        );
        assert_eq!(
            payload(Control::Wanted { len: 0x0102_0304 }),
            [0xaa, 7, 4, 3, 2, 1]
        );
        assert_eq!(
            payload(Control::PipeOpened {
                pipe: 0x0102_0304,
                ring: 0x0506_0708
            }),
            [0xaa, 2, 4, 3, 2, 1, 8, 7, 6, 5]
        );
        assert_eq!(
            payload(Control::PipeData {
                pipe: 0x0102_0304,
                count: 0x0506_0708
            }),
            [0xaa, 3, 4, 3, 2, 1, 8, 7, 6, 5]
        );
        assert_eq!(
            payload(Control::PipeRead {
                pipe: 0x0102_0304,
                count: 0x0506_0708_090a_0b0c
            }),
            [0xaa, 4, 4, 3, 2, 1, 0x0c, 0x0b, 0x0a, 9, 8, 7, 6, 5]
        );
        assert_eq!(
            payload(Control::PipeEnded { pipe: 0x0102_0304 }),
            [0xaa, 5, 4, 3, 2, 1]
        );
        assert_eq!(
            payload(Control::PipeClosed { pipe: 0x0102_0304 }),
            [0xaa, 6, 4, 3, 2, 1]
        );
        assert_eq!(
            payload(Control::RingGranted {
                number: 0x0102_0304,
                len: 0x0506_0708
            }),
            [0xaa, 13, 4, 3, 2, 1, 8, 7, 6, 5]
        );
        assert_eq!(
            payload(Control::GetterRead {
                getter: 0x0102_0304,
                pipe: 0x0506_0708,
                ring: 0x090a_0b0c,
                offset: 0x1112_1314_1516_1718,
                len: 0x2122_2324_2526_2728
            }),
            [
                0xaa, 14, 4, 3, 2, 1, 8, 7, 6, 5, 0x0c, 0x0b, 0x0a, 9, 0x18, 0x17, 0x16, 0x15,
                0x14, 0x13, 0x12, 0x11, 0x28, 0x27, 0x26, 0x25, 0x24, 0x23, 0x22, 0x21
            ]
        );
        assert_eq!(
            payload(Control::GetterReleased {
                getter: 0x0102_0304
            }),
            [0xaa, 15, 4, 3, 2, 1]
        );
        assert_eq!(
            payload(Control::DirectGranted {
                number: 0x0102_0304,
                len: 0x0506_0708,
                channel: 0x090a_0b0c,
                writable: true
            }),
            [0xaa, 16, 4, 3, 2, 1, 8, 7, 6, 5, 0x0c, 0x0b, 0x0a, 9, 1]
        );
        assert_eq!(
            payload(Control::DirectWanted {
                len: 0x0102_0304,
                channel: 0x0506_0708
            }),
            [0xaa, 17, 4, 3, 2, 1, 8, 7, 6, 5]
        );
        assert_eq!(
            payload(Control::DirectMapped {
                number: 0x0102_0304,
                channel: 0x0506_0708
            }),
            [0xaa, 18, 4, 3, 2, 1, 8, 7, 6, 5]
        );
        assert_eq!(
            payload(Control::DirectClosed {
                channel: 0x0102_0304
            }),
            [0xaa, 19, 4, 3, 2, 1]
        );
    }

    #[test]
    fn a_control_message_nobody_writes_is_a_bad_message() {
        let bad: [&[u8]; 42] = [
            &[],
            &[8],
            &[8, 0, 0, 0, 0],
            &[0xff, 0, 0, 0, 0],
            // Wanted: short, long.
            &[7, 0, 0, 0],
            &[7, 0, 0, 0, 0, 0],
            // Released: not whole numbers.
            &[0, 1],
            &[0, 1, 2, 3, 4, 5],
            // Granted: short, long, a flag that is neither.
            &[1],
            &[1, 0, 0, 0, 0, 0, 0, 0, 0],
            &[1, 0, 0, 0, 0, 0, 0, 0, 0, 2],
            &[1, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0],
            // PipeOpened: short, long.
            &[2, 0, 0, 0, 0, 0, 0, 0],
            &[2, 0, 0, 0, 0, 0, 0, 0, 0, 0],
            // PipeData: short, long.
            &[3, 0, 0, 0, 0, 0, 0, 0],
            &[3, 0, 0, 0, 0, 0, 0, 0, 0, 0],
            // PipeRead: short, long.
            &[4, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
            &[4, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
            // PipeEnded, PipeClosed: short, long.
            &[5, 0, 0, 0],
            &[5, 0, 0, 0, 0, 0],
            &[6, 0, 0, 0],
            &[6, 0, 0, 0, 0, 0],
            &[6],
            // RingGranted: short, long.
            &[13, 0, 0, 0, 0, 0, 0, 0],
            &[13, 0, 0, 0, 0, 0, 0, 0, 0, 0],
            // GetterRead: short in each field, long (28 bytes after the tag).
            &[14, 0, 0, 0, 0, 0, 0, 0],
            &[14, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
            &[14, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
            &[
                14, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            ],
            &[
                14, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
                0, 0, 0,
            ],
            // GetterReleased: short, long.
            &[15, 0, 0, 0],
            &[15, 0, 0, 0, 0, 0],
            // DirectGranted: short, long, a flag that is neither.
            &[16, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
            &[16, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2],
            &[16, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0],
            // DirectWanted, DirectMapped, DirectClosed: short, long.
            &[17, 0, 0, 0, 0, 0, 0, 0],
            &[17, 0, 0, 0, 0, 0, 0, 0, 0, 0],
            &[18, 0, 0, 0, 0, 0, 0, 0],
            &[18, 0, 0, 0, 0, 0, 0, 0, 0, 0],
            &[19, 0, 0, 0],
            &[19, 0, 0, 0, 0, 0],
            &[20, 0, 0, 0, 0],
        ];
        for payload in bad {
            assert_eq!(
                Control::decode(payload),
                Err(BadMessage::Rejected),
                "{payload:?}"
            );
        }
    }
}
