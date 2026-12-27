//! What the system's software decodes, against what is known of each track: the same as is
//! asked of the GPU, but the CPU does it, and no driver has a part in it. So these are
//! run with the others.

use protocol::video_decoder::DecodedBy::Software;

use super::by_the_gpu::{
    By, KEY_MIDWAY, decode_at_once, decode_the_same, goes_on, small, starts_after_a_key,
};
use super::*;
use crate::VideoToolboxDecoders;
use crate::test_decoder::{full_range, h264_grays, moving};

const BY: By<'_> = (Software, &VideoToolboxDecoders);

#[test]
fn it_decodes_what_the_tracks_have() {
    let _gpu = gpu();
    let (grays, moving, full_range) = (h264_grays(), moving(), full_range());
    let tracks = [
        (&grays, 0),
        (&moving, 0),
        (&full_range, 0),
        (&moving, KEY_MIDWAY),
    ];
    decode_the_same(BY, &tracks);
}

/// Small ones, too, and of two fields. The hardware is given only the first.
#[test]
fn it_decodes_small_pictures_and_those_of_fields() {
    let _gpu = gpu();
    let small = small!("h264", 178, 146);
    let cropped = small!("h264_cropped", 92, 58);
    let interlaced = small!("h264_interlaced", 96, 64);
    // Less than a block across, which the system doesn't crop to by itself.
    let narrow = small!("h264_narrow", 6, 130);
    let tracks = [(&small, 0), (&cropped, 0), (&interlaced, 0), (&narrow, 0)];
    decode_the_same(BY, &tracks);
}

#[test]
fn a_stream_goes_on_as_another() {
    let _gpu = gpu();
    let tracks = [moving(), h264_grays(), full_range(), moving()];
    goes_on(BY, &tracks);
    // The packets say how it is cropped, too.
    let narrow = || small!("h264_narrow", 6, 130);
    goes_on(BY, &[small!("h264_cropped", 92, 58), narrow(), narrow()]);
}

#[test]
fn what_is_shown_may_start_after_a_key() {
    let _gpu = gpu();
    starts_after_a_key(BY);
}

/// Each takes some 4 MB.
#[test]
fn as_many_decoders_as_there_may_be_decode_at_once() {
    let _gpu = gpu();
    decode_at_once(BY, &moving());
}
