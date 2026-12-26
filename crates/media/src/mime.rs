//! Which types of files can be played, for `canPlayType()` and a `<source>`'s
//! `type` (Chromium's `media::MimeUtil`).

use crate::audio::AudioCodec;
use crate::stream_parser::InitSegment;
use crate::video::VideoCodec;
use crate::{Decoders, h264, vp9};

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
    /// The type says that it is this one, and takes no parameter.
    Implied(AudioCodec),
    /// It says so, and may name it.
    ImpliedOr(&'static [&'static str]),
    /// It is to name some of them.
    OneOf(&'static [&'static str]),
    /// Or of these pictures, which are named with what of them is used.
    OneOfOrPictures(&'static [&'static str], &'static [VideoCodec]),
}

/// As Chromium has them. What is here is what [`open`](crate::open) opens, and what is
/// decoded if there is a decoder of it ([`Decoders`]).
const TYPES: &[(&str, Codecs)] = &[
    (
        "audio/mpeg",
        Codecs::ImpliedOr(&["mp3", "mp4a.69", "mp4a.6B"]),
    ),
    ("audio/mp3", Codecs::Implied(AudioCodec::Mp3)),
    ("audio/x-mp3", Codecs::Implied(AudioCodec::Mp3)),
    // 1 is PCM's number in a WAVE file.
    ("audio/wav", Codecs::OneOf(&["1"])),
    ("audio/x-wav", Codecs::OneOf(&["1"])),
    ("audio/flac", Codecs::Implied(AudioCodec::Flac)),
    ("audio/ogg", OGG),
    ("application/ogg", OGG),
    ("audio/mp4", Codecs::OneOf(MP4_SOUND)),
    ("audio/x-m4a", Codecs::OneOf(&AAC)),
    ("audio/aac", Codecs::Implied(AudioCodec::Aac)),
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
/// `codecs` parameter (empty if there is none), can be played with `decoders`.
pub fn can_play_type(essence: &str, codecs: &str, decoders: Decoders) -> CanPlay {
    let Some((_, known)) = TYPES.iter().find(|(name, _)| *name == essence) else {
        return CanPlay::No;
    };
    // How sure it is without a parameter, and what that may name.
    let (unnamed, known, pictures) = match known {
        Codecs::Implied(codec) if !decoders.can_decode_sound(*codec) => return CanPlay::No,
        Codecs::Implied(_) => (CanPlay::Probably, &[][..], &[][..]),
        Codecs::ImpliedOr(known) => (CanPlay::Probably, *known, &[][..]),
        Codecs::OneOf(known) => (CanPlay::Maybe, *known, &[][..]),
        Codecs::OneOfOrPictures(known, pictures) => (CanPlay::Maybe, *known, *pictures),
    };
    let is_decoded =
        |codec: &str| !AAC.contains(&codec) || decoders.can_decode_sound(AudioCodec::Aac);
    let pictures = pictures.iter().copied();
    let pictures = pictures.filter(|pictures| decoders.can_decode_pictures(*pictures));
    if codecs.trim_ascii().is_empty() {
        // Something that may be in it is decoded.
        let may_be = known.is_empty()
            || known.iter().any(|codec| is_decoded(codec))
            || pictures.clone().next().is_some();
        return if may_be { unnamed } else { CanPlay::No };
    }
    // As surely as the one that is the least sure.
    let each = codecs.split(',').map(|codec| match codec.trim_ascii() {
        codec if !is_decoded(codec) => CanPlay::No,
        ANY_MPEG_4 if known.contains(&ANY_MPEG_4) => CanPlay::Maybe,
        codec if known.contains(&codec) => CanPlay::Probably,
        codec => {
            let of_each = pictures.clone().map(|pictures| match pictures {
                VideoCodec::H264 => h264::can_play(codec),
                VideoCodec::Vp9 => vp9::can_play(codec),
            });
            of_each.max().unwrap_or(CanPlay::No)
        }
    });
    each.min().unwrap_or(CanPlay::No)
}

/// Whether a page can give files of the type `essence` (lowercase) with `codecs` as its
/// `codecs` parameter piece by piece, to be played with `decoders`:
/// `MediaSource.isTypeSupported()`. It has to say which codecs are in them, but it may not
/// be sure that they can be played: some pages name a level that there isn't, which
/// Chromium lets them.
pub fn can_be_pushed(essence: &str, codecs: &str, decoders: Decoders) -> bool {
    can_play_type(essence, codecs, decoders) != CanPlay::No && pushed(essence, codecs).is_some()
}

/// What a page says that it is going to give.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Pushed {
    audio: Vec<AudioCodec>,
    video: Vec<VideoCodec>,
    /// AAC that has an upper half, though the file may not say so.
    pub(crate) has_sbr: bool,
    /// It comes in WebM, not in MP4.
    pub(crate) is_webm: bool,
}

impl Pushed {
    #[cfg(test)]
    pub(crate) fn with(
        audio: Option<&crate::AudioConfig>,
        video: Option<&crate::VideoConfig>,
    ) -> Self {
        Self {
            audio: audio.iter().map(|config| config.codec).collect(),
            video: video.iter().map(|config| config.codec).collect(),
            has_sbr: false,
            is_webm: false,
        }
    }

    /// Whether `init` has that: something of each kind, and nothing else.
    pub(crate) fn is_of(&self, init: &InitSegment) -> bool {
        let audio = init.audio.as_ref().map(|config| config.codec);
        let video = init.video.as_ref().map(|config| config.codec);
        is_one_of(audio, &self.audio) && is_one_of(video, &self.video)
    }
}

/// None is, if there are none.
fn is_one_of<T: PartialEq>(one: Option<T>, all: &[T]) -> bool {
    one.map_or(all.is_empty(), |one| all.contains(&one))
}

/// See [`can_be_pushed`], which is asked first: here it doesn't matter who decodes it.
pub(crate) fn pushed(essence: &str, codecs: &str) -> Option<Pushed> {
    let is_webm = matches!(essence, "audio/webm" | "video/webm");
    let is_one = is_webm || matches!(essence, "audio/mp4" | "video/mp4");
    let is_said = !codecs.trim_ascii().is_empty();
    if !is_one || !is_said || can_play_type(essence, codecs, Decoders::ALL) == CanPlay::No {
        return None;
    }
    let mut pushed = Pushed {
        audio: Vec::new(),
        video: Vec::new(),
        has_sbr: false,
        is_webm,
    };
    for codec in codecs.split(',').map(str::trim_ascii) {
        match codec {
            // Of which kind, that doesn't say.
            ANY_MPEG_4 | "avc1" | "avc3" => return None,
            "mp3" | "mp4a.69" | "mp4a.6B" => pushed.audio.push(AudioCodec::Mp3),
            "opus" | "Opus" => pushed.audio.push(AudioCodec::Opus),
            "flac" | "fLaC" => pushed.audio.push(AudioCodec::Flac),
            "vorbis" => pushed.audio.push(AudioCodec::Vorbis),
            "vp9" | "vp9.0" => pushed.video.push(VideoCodec::Vp9),
            _ if codec.starts_with("mp4a.") => {
                pushed.audio.push(AudioCodec::Aac);
                let has_sbr = matches!(codec, "mp4a.40.5" | "mp4a.40.05" | "mp4a.40.29");
                pushed.has_sbr |= has_sbr;
            }
            _ if codec.starts_with("vp09.") => pushed.video.push(VideoCodec::Vp9),
            _ => pushed.video.push(VideoCodec::H264),
        }
    }
    Some(pushed)
}

#[cfg(test)]
mod tests {
    use super::{CanPlay, can_be_pushed, can_play_type, pushed};
    use crate::Decoders;
    use crate::audio::AudioCodec;
    use crate::video::VideoCodec;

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
            for codecs in ["", " "] {
                let can_play = can_play_type(essence, codecs, Decoders::ALL);
                assert_eq!(can_play, expected, "{essence}");
            }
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
                can_play_type(essence, codecs, Decoders::ALL),
                expected,
                "{essence}; codecs={codecs:?}"
            );
        }
    }

    /// As in `mediasource-is-type-supported.html` of web-platform-tests.
    #[test]
    fn a_type_that_a_page_gives_piece_by_piece() {
        for (essence, codecs, expected) in [
            ("", "", false),
            ("audio/mp4", "", false),
            ("audio/mp4", " ", false),
            ("video/mp4", "", false),
            ("audio/mp4", "bogus", false),
            ("audio/mp4", "mp4a.40.2", true),
            ("audio/mp4", "mp4a.40.5", true),
            ("audio/mp4", "mp4a.67", true),
            ("audio/mp4", "mp4a", false),
            ("audio/mp4", "mp4a.40", false),
            ("audio/mp4", "mp4a.40.", false),
            ("audio/mp4", "mp4a.67.3", false),
            ("audio/mp4", "avc1.4d001e", false),
            ("video/mp4", "avc1.4d001e", true),
            ("video/mp4", "avc1.42001e", true),
            ("video/mp4", "avc1.42001e,mp4a.40.2", true),
            ("video/mp4", " mp4a.40.5 , avc1.4d001e ", true),
            ("video/mp4", "mp4a.40.2", true),
            ("video/mp4", "Opus", true),
            ("video/mp4", "vp09.00.10.08", true),
            // Of level 0.1, and of a profile that few make.
            ("video/mp4", "avc1.4D4001", true),
            ("video/mp4", "avc3.58001e", true),
            ("video/mp4", "avc1", false),
            ("video/mp4", "avc3, mp4a.40.2", false),
            ("video/mp4", "avc1.4d001e, mp4a.40", false),
            ("video/mp4", "vp8", false),
            ("video/mp4", "vorbis", false),
            // They play, but only as whole files.
            ("video/x-m4v", "avc1.4d001e", false),
            ("audio/x-m4a", "mp4a.40.2", false),
            ("audio/mpeg", "mp3", false),
            ("audio/wav", "1", false),
            ("video/webm", "vp09.00.10.08", true),
            ("video/webm", "vp9, opus", true),
            ("video/webm", "vorbis", true),
            ("audio/webm", "opus", true),
            ("audio/webm", "vp9", false),
            ("audio/webm", "", false),
            ("video/webm", "", false),
            ("video/webm", "vp8, vorbis", false),
            ("video/webm", "avc1.4d001e", false),
            ("video/x-matroska", "vp9", false),
        ] {
            let what = format!("{essence}, {codecs}");
            let can_be = can_be_pushed(essence, codecs, Decoders::ALL);
            assert_eq!(can_be, expected, "{what}");
        }
    }

    /// With neither decoder, with that of AAC, and with that of H.264: a type is played
    /// if all that it names is decoded, or else something that may be in it.
    #[test]
    fn a_type_that_not_every_computer_decodes() {
        use CanPlay::{Maybe, No, Probably};
        for (essence, codecs, expected) in [
            ("audio/aac", "", [No, Probably, No]),
            ("audio/x-m4a", "", [No, Maybe, No]),
            ("video/x-m4v", "", [No, Maybe, Maybe]),
            ("video/3gpp", "", [No, Maybe, Maybe]),
            // Something else may be in these, and nothing of either in the others.
            ("audio/mp4", "", [Maybe; 3]),
            ("video/mp4", "", [Maybe; 3]),
            ("video/webm", "", [Maybe; 3]),
            ("audio/mp3", "", [Probably; 3]),
            ("audio/mpeg", "", [Probably; 3]),
            ("audio/flac", "", [Probably; 3]),
            ("audio/mp4", "mp4a.40.2", [No, Probably, No]),
            ("audio/mp4", "mp4a.67", [No, Probably, No]),
            ("audio/mp4", "mp4a.40", [No, Maybe, No]),
            ("audio/mp4", "opus, mp4a.40.29", [No, Probably, No]),
            // MP3, of all that MPEG-4 numbers.
            ("audio/mp4", "mp4a.6B", [Probably; 3]),
            ("video/mp4", "avc1.42E01E", [No, No, Probably]),
            ("video/mp4", "avc1", [No, No, Maybe]),
            ("video/mp4", "avc1.42E01E, opus", [No, No, Probably]),
            ("video/mp4", "avc1.42E01E, mp4a.40.2", [No; 3]),
            ("video/mp4", "vp09.00.10.08, mp4a.40.2", [No, Probably, No]),
            ("video/mp4", "vp09.00.10.08, flac", [Probably; 3]),
            ("video/webm", "vp9, opus", [Probably; 3]),
        ] {
            let what = format!("{essence}, {codecs}");
            let with = [(false, false), (true, false), (false, true)];
            let with = with.map(|(aac, h264)| Decoders { aac, h264 });
            let can_play = with.map(|decoders| can_play_type(essence, codecs, decoders));
            assert_eq!(can_play, expected, "{what}");
            // Piece by piece, one of a kind that is said.
            let is_one = matches!(essence, "audio/mp4" | "video/mp4" | "video/webm");
            let is_said = !matches!(codecs, "" | "mp4a.40" | "avc1");
            let pushed = with.map(|decoders| can_be_pushed(essence, codecs, decoders));
            let expected = expected.map(|can_play| is_one && is_said && can_play != No);
            assert_eq!(pushed, expected, "{what}");
        }
    }

    #[test]
    fn what_a_page_says_that_it_gives() {
        use AudioCodec::{Aac, Flac, Mp3, Opus, Vorbis};
        use VideoCodec::{H264, Vp9};
        let of = |essence, codecs| {
            let pushed = pushed(essence, codecs).unwrap();
            assert_eq!(pushed.is_webm, essence.ends_with("webm"), "{essence}");
            (pushed.audio, pushed.video, pushed.has_sbr)
        };
        for (codecs, audio, video, has_sbr) in [
            ("mp4a.40.2", vec![Aac], vec![], false),
            ("mp4a.67", vec![Aac], vec![], false),
            ("mp4a.40.5", vec![Aac], vec![], true),
            ("mp4a.40.05", vec![Aac], vec![], true),
            ("mp4a.40.29", vec![Aac], vec![], true),
            ("mp4a.40.5, mp4a.40.2", vec![Aac, Aac], vec![], true),
            ("mp3", vec![Mp3], vec![], false),
            ("mp4a.69", vec![Mp3], vec![], false),
            ("mp4a.6B", vec![Mp3], vec![], false),
            ("opus, Opus", vec![Opus, Opus], vec![], false),
            ("flac,fLaC", vec![Flac, Flac], vec![], false),
            ("avc3.42001e, flac", vec![Flac], vec![H264], false),
            ("vp09.00.10.08, avc1.42001e", vec![], vec![Vp9, H264], false),
        ] {
            let found = of("video/mp4", codecs);
            assert_eq!(found, (audio, video, has_sbr), "{codecs}");
        }
        for (codecs, audio, video) in [
            ("vp9,opus", vec![Opus], vec![Vp9]),
            ("vorbis, vp9.0", vec![Vorbis], vec![Vp9]),
            ("vp09.00.10.08", vec![], vec![Vp9]),
        ] {
            assert_eq!(of("video/webm", codecs), (audio, video, false), "{codecs}");
        }
        assert_eq!(of("audio/webm", "opus"), (vec![Opus], vec![], false));
        assert_eq!(of("audio/mp4", "opus"), (vec![Opus], vec![], false));
    }
}
