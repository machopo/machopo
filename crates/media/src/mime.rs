//! Which types of files can be played, for `canPlayType()` and a `<source>`'s
//! `type` (Chromium's `media::MimeUtil`).

use crate::video::VideoCodec;
use crate::{h264, vp9};

/// `canPlayType()`'s answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum CanPlay {
    No,
    Maybe,
    Probably,
}

/// The codecs a type's `codecs` parameter may name.
#[derive(Clone, Copy)]
enum Codecs {
    /// The type says what the codec is, and takes no parameter.
    Implied,
    /// It says so, and may name it.
    ImpliedOr(&'static [&'static str]),
    /// It is to name some of them.
    OneOf(&'static [&'static str]),
    /// Or of these pictures, which are named with what of them is used.
    OneOfOrPictures(&'static [&'static str], &'static [VideoCodec]),
}

/// As Chromium has them. What is here is what [`open`](crate::open) opens.
const TYPES: &[(&str, Codecs)] = &[
    (
        "audio/mpeg",
        Codecs::ImpliedOr(&["mp3", "mp4a.69", "mp4a.6B"]),
    ),
    ("audio/mp3", Codecs::Implied),
    ("audio/x-mp3", Codecs::Implied),
    // 1 is PCM's number in a WAVE file.
    ("audio/wav", Codecs::OneOf(&["1"])),
    ("audio/x-wav", Codecs::OneOf(&["1"])),
    ("audio/flac", Codecs::Implied),
    ("audio/ogg", OGG),
    ("application/ogg", OGG),
    ("audio/mp4", Codecs::OneOf(MP4_SOUND)),
    ("audio/x-m4a", Codecs::OneOf(&AAC)),
    ("audio/aac", Codecs::Implied),
    ("audio/webm", Codecs::OneOf(&["opus", "vorbis"])),
    (
        "video/mp4",
        Codecs::OneOfOrPictures(MP4_SOUND, &[VideoCodec::H264, VideoCodec::Vp9]),
    ),
    (
        "video/x-m4v",
        Codecs::OneOfOrPictures(&AAC, &[VideoCodec::H264]),
    ),
    (
        "video/3gpp",
        Codecs::OneOfOrPictures(&AAC, &[VideoCodec::H264]),
    ),
    (
        "video/webm",
        // The short names are of what there was first, and only here.
        Codecs::OneOfOrPictures(&["opus", "vorbis", "vp9", "vp9.0"], &[VideoCodec::Vp9]),
    ),
];

const MP4_SOUND: &[&str] = &[
    "mp3", "mp4a.69", "mp4a.6B", "opus", "Opus", "flac", "fLaC", AAC[0], AAC[1], AAC[2], AAC[3],
    AAC[4], AAC[5], AAC[6], AAC[7], AAC[8],
];

/// MPEG-2's three, and the three kinds of MPEG-4's, whose numbers may start with
/// a 0.
const AAC: [&str; 9] = [
    "mp4a.66",
    "mp4a.67",
    "mp4a.68",
    ANY_MPEG_4,
    "mp4a.40.2",
    "mp4a.40.02",
    "mp4a.40.5",
    "mp4a.40.05",
    "mp4a.40.29",
];

/// It doesn't say which kind.
const ANY_MPEG_4: &str = "mp4a.40";

const OGG: Codecs = Codecs::OneOf(&["vorbis", "flac", "fLaC", "opus"]);

/// Whether a file of the type `essence` (lowercase), with `codecs` as its
/// `codecs` parameter (empty if there is none), can be played.
pub fn can_play_type(essence: &str, codecs: &str) -> CanPlay {
    let Some((_, known)) = TYPES.iter().find(|(name, _)| *name == essence) else {
        return CanPlay::No;
    };
    // How sure it is without a parameter, and what that may name.
    let (unnamed, known, pictures) = match known {
        Codecs::Implied => (CanPlay::Probably, &[][..], &[][..]),
        Codecs::ImpliedOr(known) => (CanPlay::Probably, *known, &[][..]),
        Codecs::OneOf(known) => (CanPlay::Maybe, *known, &[][..]),
        Codecs::OneOfOrPictures(known, pictures) => (CanPlay::Maybe, *known, *pictures),
    };
    if codecs.trim_ascii().is_empty() {
        return unnamed;
    }
    // As surely as the one that is the least sure.
    let each = codecs.split(',').map(|codec| match codec.trim_ascii() {
        ANY_MPEG_4 if known.contains(&ANY_MPEG_4) => CanPlay::Maybe,
        codec if known.contains(&codec) => CanPlay::Probably,
        codec => {
            let of_each = pictures.iter().map(|pictures| match pictures {
                VideoCodec::H264 => h264::can_play(codec),
                VideoCodec::Vp9 => vp9::can_play(codec),
            });
            of_each.max().unwrap_or(CanPlay::No)
        }
    });
    each.min().unwrap_or(CanPlay::No)
}

#[cfg(test)]
mod tests {
    use super::{CanPlay, can_play_type};

    #[test]
    fn a_type_without_codecs() {
        for (essence, expected) in [
            ("audio/mpeg", CanPlay::Probably),
            ("audio/mp3", CanPlay::Probably),
            ("audio/aac", CanPlay::Probably),
            ("audio/x-mp3", CanPlay::Probably),
            ("audio/wav", CanPlay::Maybe),
            ("audio/x-wav", CanPlay::Maybe),
            ("audio/flac", CanPlay::Probably),
            ("audio/ogg", CanPlay::Maybe),
            ("application/ogg", CanPlay::Maybe),
            ("audio/mp4", CanPlay::Maybe),
            ("audio/x-m4a", CanPlay::Maybe),
            ("audio/x-flac", CanPlay::No),
            ("video/ogg", CanPlay::No),
            ("video/mp4", CanPlay::Maybe),
            ("video/x-m4v", CanPlay::Maybe),
            ("video/3gpp", CanPlay::Maybe),
            ("audio/webm", CanPlay::Maybe),
            ("video/webm", CanPlay::Maybe),
            ("video/x-matroska", CanPlay::No),
            ("application/octet-stream", CanPlay::No),
            ("", CanPlay::No),
        ] {
            assert_eq!(can_play_type(essence, ""), expected, "{essence}");
            assert_eq!(can_play_type(essence, " "), expected, "{essence}");
        }
    }

    #[test]
    fn a_type_with_codecs() {
        for (essence, codecs, expected) in [
            ("audio/wav", "1", CanPlay::Probably),
            ("audio/wav", " 1 , 1 ", CanPlay::Probably),
            ("audio/wav", "1, bogus", CanPlay::No),
            ("audio/wav", "1,", CanPlay::No),
            ("audio/wav", "mp3", CanPlay::No),
            ("audio/mpeg", "mp3", CanPlay::Probably),
            ("audio/mpeg", "mp4a.69", CanPlay::Probably),
            ("audio/mpeg", "mp4a.6B", CanPlay::Probably),
            // Case counts in a codec's name.
            ("audio/mpeg", "mp4a.6b", CanPlay::No),
            ("audio/mpeg", "1", CanPlay::No),
            ("audio/mp3", "mp3", CanPlay::No),
            ("audio/flac", "flac", CanPlay::No),
            ("audio/ogg", "mp4a.40", CanPlay::No),
            ("audio/ogg", "vorbis", CanPlay::Probably),
            ("audio/ogg", "flac", CanPlay::Probably),
            ("audio/ogg", "vorbis,fLaC", CanPlay::Probably),
            ("audio/ogg", "vorbis, theora", CanPlay::No),
            ("audio/ogg", "opus", CanPlay::Probably),
            ("audio/webm", "opus", CanPlay::Probably),
            ("audio/webm", "opus, vorbis", CanPlay::Probably),
            ("audio/webm", "vp8, vorbis", CanPlay::No),
            ("audio/webm", "flac", CanPlay::No),
            ("audio/ogg", "Opus", CanPlay::No),
            ("application/ogg", "vorbis", CanPlay::Probably),
            ("audio/mp4", "mp4a.40.2", CanPlay::Probably),
            ("audio/mp4", "mp4a.40.05", CanPlay::Probably),
            ("audio/mp4", "mp4a.40.29", CanPlay::Probably),
            ("audio/mp4", "mp4a.67", CanPlay::Probably),
            ("audio/mp4", "mp4a.6B, Opus,fLaC", CanPlay::Probably),
            ("audio/mp4", "mp4a.40", CanPlay::Maybe),
            ("audio/mp4", "mp4a.40, opus", CanPlay::Maybe),
            ("audio/mp4", "mp4a.40, vorbis", CanPlay::No),
            // One that nobody else plays by software either.
            ("audio/mp4", "mp4a.40.42", CanPlay::No),
            ("audio/mp4", "mp4a", CanPlay::No),
            ("audio/mp4", "avc1.42E01E, mp4a.40.2", CanPlay::No),
            ("audio/x-m4a", "mp4a.40.2", CanPlay::Probably),
            ("audio/x-m4a", "mp3", CanPlay::No),
            ("video/mp4", "avc1.42E01E, mp4a.40.2", CanPlay::Probably),
            ("video/mp4", "avc1.42E01E", CanPlay::Probably),
            ("video/mp4", "mp4a.40.2", CanPlay::Probably),
            ("video/mp4", "avc1.64001F,flac", CanPlay::Probably),
            ("video/mp4", "avc1, mp4a.40.2", CanPlay::Maybe),
            ("video/mp4", "avc1.42E01E, mp4a.40", CanPlay::Maybe),
            ("video/mp4", "avc1.42E01E, vorbis", CanPlay::No),
            ("video/mp4", "avc1.42E01E, bogus", CanPlay::No),
            ("video/mp4", "avc1.42E01E,", CanPlay::No),
            ("video/mp4", "vp09.00.10.08", CanPlay::Probably),
            ("video/mp4", "vp09.00.10.08, mp4a.40", CanPlay::Maybe),
            ("video/mp4", "vp09.02.10.10", CanPlay::No),
            ("video/mp4", "vp9", CanPlay::No),
            ("video/x-m4v", "vp09.00.10.08", CanPlay::No),
            ("video/webm", "vp9", CanPlay::Probably),
            ("video/webm", "vp9.0, opus", CanPlay::Probably),
            ("video/webm", "vp09.00.10.08, vorbis", CanPlay::Probably),
            ("video/webm", "vp09.02.10.10, opus", CanPlay::No),
            ("video/webm", "opus", CanPlay::Probably),
            ("video/webm", "vp8, vorbis", CanPlay::No),
            ("video/webm", "avc1.42E01E", CanPlay::No),
            ("video/webm", "vp9, mp4a.40.2", CanPlay::No),
            ("audio/webm", "vp9", CanPlay::No),
            ("audio/webm", "vp09.00.10.08", CanPlay::No),
            ("video/mp4", "hvc1.1.6.L93.B0", CanPlay::No),
            ("video/x-m4v", "avc1.4D401E, mp4a.40.2", CanPlay::Probably),
            ("video/x-m4v", "avc1.4D401E, mp3", CanPlay::No),
            ("video/3gpp", "avc3.42E01E, mp4a.40.5", CanPlay::Probably),
            ("video/3gpp", "mp4v.20.8, samr", CanPlay::No),
        ] {
            assert_eq!(
                can_play_type(essence, codecs),
                expected,
                "{essence}; codecs={codecs:?}"
            );
        }
    }
}
