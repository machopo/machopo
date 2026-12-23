//! Which types of files can be played, for `canPlayType()` and a `<source>`'s
//! `type` (Chromium's `media::MimeUtil`).

/// `canPlayType()`'s answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
    /// It is to name one of them.
    OneOf(&'static [&'static str]),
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
    (
        "audio/mp4",
        Codecs::OneOf(&[
            "mp3", "mp4a.69", "mp4a.6B", "opus", "Opus", "flac", "fLaC", AAC[0], AAC[1], AAC[2],
            AAC[3], AAC[4], AAC[5], AAC[6], AAC[7], AAC[8],
        ]),
    ),
    ("audio/x-m4a", Codecs::OneOf(&AAC)),
    ("audio/aac", Codecs::Implied),
    ("audio/webm", Codecs::OneOf(&["opus", "vorbis"])),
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
    let unnamed = codecs.trim_ascii().is_empty();
    let named = |known: &[&str]| {
        let mut named = codecs.split(',').map(str::trim_ascii);
        if !named.clone().all(|codec| known.contains(&codec)) {
            CanPlay::No
        } else if named.any(|codec| codec == ANY_MPEG_4) {
            CanPlay::Maybe
        } else {
            CanPlay::Probably
        }
    };
    match known {
        Codecs::Implied | Codecs::ImpliedOr(_) if unnamed => CanPlay::Probably,
        Codecs::OneOf(_) if unnamed => CanPlay::Maybe,
        Codecs::Implied => CanPlay::No,
        Codecs::ImpliedOr(known) | Codecs::OneOf(known) => named(known),
    }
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
            ("video/mp4", CanPlay::No),
            ("audio/webm", CanPlay::Maybe),
            ("video/webm", CanPlay::No),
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
        ] {
            assert_eq!(
                can_play_type(essence, codecs),
                expected,
                "{essence}; codecs={codecs:?}"
            );
        }
    }
}
