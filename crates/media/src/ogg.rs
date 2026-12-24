//! What an Ogg file (RFC 3533) has besides its sound.

use crate::Error;
use crate::bytes::Bytes;

/// How the first packet of a stream of pictures starts: Theora's, VP8's, Dirac's, and
/// that of a player that put there whatever Windows had.
const PICTURES: [&[u8]; 4] = [b"\x80theora", b"OVP80", b"BBCD\0", b"\x01video"];

/// A page, up to how many pieces it is of.
const HEADER: usize = 27;

/// Whether the file at `start` has pictures. The first page of each of its streams has
/// the first packet of that and nothing else, and all of those come before the rest.
pub(crate) fn has_pictures(bytes: &mut Bytes, start: u64) -> Result<bool, Error> {
    let mut at = start;
    loop {
        let header = bytes.at(at, HEADER).map_err(Error::Read)?;
        let is_first = header.get(5).is_some_and(|kind| kind & 0b10 != 0);
        let (true, true, Some(&pieces)) = (header.starts_with(b"OggS"), is_first, header.get(26))
        else {
            return Ok(false);
        };
        let pieces = usize::from(pieces);
        let packet_at = at.saturating_add((HEADER as u64).saturating_add(pieces as u64));
        let sizes = bytes.at(at.saturating_add(HEADER as u64), pieces);
        let sizes = sizes.map_err(Error::Read)?;
        // At most 255 of at most 255.
        let size: u64 = sizes.iter().map(|size| u64::from(*size)).sum();
        let packet = bytes.at(packet_at, 8).map_err(Error::Read)?;
        if PICTURES.iter().any(|one| packet.starts_with(one)) {
            return Ok(true);
        }
        at = packet_at.saturating_add(size);
    }
}
