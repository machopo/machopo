//! What a packet of Opus says of itself (RFC 6716).

/// How many frames of sound `packet` is decoded to: 120 ms at most.
pub(crate) fn frames(packet: &[u8]) -> Option<u32> {
    let [head, rest @ ..] = packet else {
        return None;
    };
    // How long each part of it is, by how it is coded.
    let part = match (head >> 3, head >> 3 & 3) {
        (0..12, length @ (1 | 2)) => 480_u32 << length,
        (0..12, 3) => 2_880,
        (0..12, _) => 480,
        (12..16, length) => 480 << (length & 1),
        (_, length) => 120 << length,
    };
    let parts = match head & 3 {
        0 => 1,
        1 | 2 => 2,
        _ => u32::from(rest.first()? & 0x3f),
    };
    Some(part.saturating_mul(parts)).filter(|frames| (1..=5_760).contains(frames))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_packets_first_bytes_say_how_long_it_is() {
        // The table of RFC 6716, 3.1, in tenths of a millisecond.
        let lengths = [
            [100, 200, 400, 600].repeat(3),
            [100, 200].repeat(2),
            [25, 50, 100, 200].repeat(4),
        ]
        .concat();
        assert_eq!(lengths.len(), 32);
        for (config, length) in (0..).zip(lengths) {
            let part = length * 48 / 10;
            let head = config << 3;
            // Mono or stereo is the same.
            for head in [head, head | 4] {
                assert_eq!(frames(&[head]), Some(part), "{config}");
                assert_eq!(frames(&[head, 9]), Some(part));
                for two in [1, 2] {
                    let most = Some(part * 2).filter(|frames| *frames <= 5_760);
                    assert_eq!(frames(&[head | two]), most);
                }
                for count in 0..64 {
                    // The two highest bits are something else.
                    for others in [0, 0x40, 0x80] {
                        let sum = part * u32::from(count);
                        let expected = Some(sum).filter(|sum| (1..=5_760).contains(sum));
                        assert_eq!(frames(&[head | 3, count | others]), expected);
                    }
                }
                assert_eq!(frames(&[head | 3]), None);
            }
        }
        assert_eq!(frames(&[]), None);
    }
}
