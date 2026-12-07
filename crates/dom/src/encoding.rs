//! Character encoding helpers (WHATWG Encoding Standard; Blink's
//! `WTF::TextEncoding`): output encoding mapping, HTML error-mode encoding
//! (`&#NNNN;` for forms and `%26%23NNNN%3B` for URL query overrides), and URL
//! parsing with an encoding override (`encoding-parse a URL`).

use std::borrow::Cow;
use std::cell::RefCell;
use std::fmt::Write as _;

use elise::{Gc, GcObject, JsEdge, LocalExternal};
use encoding_rs::EncoderResult;
pub use encoding_rs::Encoding;
use url::Url;

use crate::{Cx, sites};

/// WHATWG Encoding's "get an output encoding": maps `UTF-16BE`, `UTF-16LE`,
/// and `replacement` to `UTF-8`, returning all other encodings unchanged.
#[inline]
#[must_use]
pub fn output_encoding(encoding: &'static Encoding) -> &'static Encoding {
    encoding.output_encoding()
}

/// Encodes `input` using `encoding`'s output encoding in WHATWG HTML error
/// mode (unmappable scalar values become literal `&#<decimal>;`, and stateful
/// encodings such as `ISO-2022-JP` return to ASCII before entities and at
/// EOF). UTF-8 takes a zero-allocation borrowed fast path.
#[inline]
#[must_use]
pub fn encode_html<'a>(encoding: &'static Encoding, input: &'a str) -> Cow<'a, [u8]> {
    let out = output_encoding(encoding);
    if out == encoding_rs::UTF_8 {
        return Cow::Borrowed(input.as_bytes());
    }
    // `encoding_rs::Encoding::encode` implements WHATWG Encoding's `encode`
    // with HTML numeric character references for unmappable code points.
    let (bytes, _, _) = out.encode(input);
    bytes
}

/// Encodes a URL query fragment using `encoding` (already mapped through
/// [`output_encoding`] and known not to be UTF-8) for `url`'s
/// `encoding_override` hook.
///
/// WHATWG URL's query state emits unmappable code points as `%26%23<dec>%3B`
/// (unlike literal `&` and `;`, which remain unescaped in query strings).
/// Because `url` only runs the query percent-encode set over the returned
/// bytes (which leaves `&`, `;`, and `%` untouched), emitting literal
/// `&#<dec>;` via `encode_html` would turn into `&%23<dec>;` instead of
/// `%26%23<dec>%3B`.
fn encode_url_query<'a>(out: &'static Encoding, input: &'a str) -> Cow<'a, [u8]> {
    if input.is_empty() {
        return Cow::Borrowed(&[]);
    }
    // Fast path: let `encoding_rs` encode directly when everything maps cleanly.
    let (encoded, _, had_errors) = out.encode(input);
    if !had_errors {
        return encoded;
    }

    let mut encoder = out.new_encoder();
    let initial = encoder
        .max_buffer_length_from_utf8_without_replacement(input.len())
        .unwrap_or(input.len())
        .max(32);
    let mut buf = vec![0u8; initial];
    let mut len = 0usize;
    let mut rest = input;
    let mut entity = String::new();

    loop {
        let (result, read, written) =
            encoder.encode_from_utf8_without_replacement(rest, &mut buf[len..], true);
        rest = &rest[read..];
        len = len.saturating_add(written);
        match result {
            EncoderResult::InputEmpty => {
                buf.truncate(len);
                return Cow::Owned(buf);
            }
            EncoderResult::OutputFull => {
                let extra = encoder
                    .max_buffer_length_from_utf8_without_replacement(rest.len())
                    .unwrap_or(rest.len())
                    .max(32);
                buf.resize(len.saturating_add(extra), 0);
            }
            EncoderResult::Unmappable(ch) => {
                // Feed `%26%23<dec>%3B` back through `encoder` (`last = false`)
                // so ISO-2022-JP switches from jis0208/katakana to ASCII while
                // staying in Roman state until an ASCII-only byte or EOF,
                // matching WHATWG Encoding (`encoding_rs` also maps
                // U+000E/U+000F/U+001B to `Unmappable('\u{FFFD}')`).
                entity.clear();
                let _ = write!(&mut entity, "%26%23{}%3B", u32::from(ch));
                let mut e_rest = entity.as_str();
                loop {
                    let (e_res, e_read, e_written) = encoder.encode_from_utf8_without_replacement(
                        e_rest,
                        &mut buf[len..],
                        false,
                    );
                    e_rest = &e_rest[e_read..];
                    len = len.saturating_add(e_written);
                    match e_res {
                        EncoderResult::InputEmpty => break,
                        EncoderResult::OutputFull => {
                            buf.resize(len.saturating_add(32), 0);
                        }
                        EncoderResult::Unmappable(_) => {
                            unreachable!("ASCII `%26%23<digits>%3B` is always mappable")
                        }
                    }
                }
            }
        }
    }
}

/// HTML's "encoding-parse a URL": parses `input` against `base` using
/// `encoding`'s output encoding for special non-WebSocket query components
/// (fragments stay UTF-8, handled by `url`). UTF-8 skips installing an
/// encoding override.
pub fn parse_url_with_encoding(
    base: Option<&Url>,
    input: &str,
    encoding: &'static Encoding,
) -> Result<Url, url::ParseError> {
    let out = output_encoding(encoding);
    if out == encoding_rs::UTF_8 {
        return Url::options().base_url(base).parse(input);
    }
    Url::options()
        .base_url(base)
        .encoding_override(Some(&|s| encode_url_query(out, s)))
        .parse(input)
}

/// Mutable streaming state inside a `TextDecoder`.
pub struct TextDecoderState {
    pub decoder: encoding_rs::Decoder,
    pub do_not_flush: bool,
}

/// WHATWG Encoding's `TextDecoder` (Blink's `TextDecoder`).
#[derive(GcObject)]
pub struct TextDecoder {
    encoding: LocalExternal<&'static Encoding>,
    fatal: bool,
    ignore_bom: bool,
    state: LocalExternal<RefCell<TextDecoderState>>,
    wrapper: JsEdge,
}

/// WHATWG Encoding's `TextEncoder` (Blink's `TextEncoder`).
#[derive(GcObject)]
pub struct TextEncoder {
    wrapper: JsEdge,
}

/// Constructs a fresh `encoding_rs::Decoder` matching `TextDecoder`'s
/// `ignoreBOM` flag (BOM removal applies only to UTF-8, UTF-16BE, and UTF-16LE).
#[must_use]
pub fn new_text_decoder(encoding: &'static Encoding, ignore_bom: bool) -> encoding_rs::Decoder {
    if ignore_bom {
        encoding.new_decoder_without_bom_handling()
    } else {
        encoding.new_decoder_with_bom_removal()
    }
}

impl<'gc> Cx<'_, 'gc> {
    /// Allocates a new `TextDecoder` for `encoding` with `fatal` and
    /// `ignore_bom` flags.
    pub fn create_text_decoder(
        &self,
        encoding: &'static Encoding,
        fatal: bool,
        ignore_bom: bool,
    ) -> Gc<'gc, TextDecoder> {
        let state = TextDecoderState {
            decoder: new_text_decoder(encoding, ignore_bom),
            do_not_flush: false,
        };
        self.gc.alloc_in(
            &sites::OTHER,
            TextDecoderInit {
                encoding: LocalExternal::new(encoding),
                fatal,
                ignore_bom,
                state: LocalExternal::new(RefCell::new(state)),
                wrapper: (),
            },
        )
    }

    pub fn text_decoder_encoding(&self, decoder: Gc<'gc, TextDecoder>) -> &'static Encoding {
        decoder.into_ref().encoding.get()
    }

    pub fn text_decoder_fatal(&self, decoder: Gc<'gc, TextDecoder>) -> bool {
        decoder.into_ref().fatal
    }

    pub fn text_decoder_ignore_bom(&self, decoder: Gc<'gc, TextDecoder>) -> bool {
        decoder.into_ref().ignore_bom
    }

    /// Runs `f` with mutable access to `decoder`'s streaming state.
    pub fn with_text_decoder_state<R>(
        &self,
        decoder: Gc<'gc, TextDecoder>,
        f: impl FnOnce(&mut TextDecoderState) -> R,
    ) -> R {
        f(&mut decoder.into_ref().state.get().borrow_mut())
    }

    pub(crate) fn text_decoder_wrapper_edge(&self, decoder: Gc<'gc, TextDecoder>) -> &'gc JsEdge {
        &decoder.into_ref().wrapper
    }

    /// Allocates a new stateless UTF-8 `TextEncoder`.
    pub fn create_text_encoder(&self) -> Gc<'gc, TextEncoder> {
        self.gc
            .alloc_in(&sites::OTHER, TextEncoderInit { wrapper: () })
    }

    pub(crate) fn text_encoder_wrapper_edge(&self, encoder: Gc<'gc, TextEncoder>) -> &'gc JsEdge {
        &encoder.into_ref().wrapper
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_encoding_maps_utf16_and_replacement_to_utf8() {
        assert_eq!(output_encoding(encoding_rs::UTF_8), encoding_rs::UTF_8);
        assert_eq!(output_encoding(encoding_rs::UTF_16BE), encoding_rs::UTF_8);
        assert_eq!(output_encoding(encoding_rs::UTF_16LE), encoding_rs::UTF_8);
        assert_eq!(
            output_encoding(encoding_rs::REPLACEMENT),
            encoding_rs::UTF_8
        );
        assert_eq!(
            output_encoding(encoding_rs::SHIFT_JIS),
            encoding_rs::SHIFT_JIS
        );
        assert_eq!(output_encoding(encoding_rs::BIG5), encoding_rs::BIG5);
        assert_eq!(
            output_encoding(encoding_rs::ISO_2022_JP),
            encoding_rs::ISO_2022_JP
        );
    }

    #[test]
    fn encode_html_utf8_and_utf16_borrow_without_allocating() {
        let s = "hello 世界";
        let utf8 = encode_html(encoding_rs::UTF_8, s);
        assert!(matches!(utf8, Cow::Borrowed(_)));
        assert_eq!(utf8.as_ref(), s.as_bytes());

        let utf16 = encode_html(encoding_rs::UTF_16LE, s);
        assert!(matches!(utf16, Cow::Borrowed(_)));
        assert_eq!(utf16.as_ref(), s.as_bytes());
    }

    #[test]
    fn encode_html_legacy_encodings_and_entities() {
        // Unmappable character in Big5 becomes a decimal HTML entity.
        assert_eq!(encode_html(encoding_rs::BIG5, "†").as_ref(), b"&#8224;");
        // Mappable character in EUC-KR and windows-1252.
        assert_eq!(
            encode_html(encoding_rs::EUC_KR, "†").as_ref(),
            &[0xA2, 0xD3]
        );
        assert_eq!(
            encode_html(encoding_rs::WINDOWS_1252, "†").as_ref(),
            &[0x86]
        );
        // Shift_JIS fullwidth minus sign.
        assert_eq!(
            encode_html(encoding_rs::SHIFT_JIS, "\u{2212}").as_ref(),
            &[0x81, 0x7C]
        );
        // ISO-2022-JP maps U+000E to U+FFFD entity and resets shift state.
        assert_eq!(
            encode_html(encoding_rs::ISO_2022_JP, "\u{000E}A").as_ref(),
            b"&#65533;A"
        );
        assert_eq!(
            encode_html(encoding_rs::ISO_2022_JP, "\u{203E}\\").as_ref(),
            b"\x1B(J~\x1B(B\\"
        );
        // Unmappable code point inside ISO-2022-JP kanji run returns to ASCII before entity.
        assert_eq!(
            encode_html(encoding_rs::ISO_2022_JP, "あ😀い").as_ref(),
            b"\x1B$B$\"\x1B(B&#128512;\x1B$B$$\x1B(B"
        );
        // In ISO-2022-JP Roman state, entities remain in Roman and shift back
        // to ASCII at EOF (matching WHATWG Encoding).
        assert_eq!(
            encode_html(encoding_rs::ISO_2022_JP, "\u{203E}😀").as_ref(),
            b"\x1B(J~&#128512;\x1B(B"
        );
        // GBK vs GB18030 euro sign distinction.
        assert_eq!(encode_html(encoding_rs::GBK, "€").as_ref(), &[0x80]);
        assert_eq!(
            encode_html(encoding_rs::GB18030, "€").as_ref(),
            &[0xA2, 0xE3]
        );
        // GB18030 PUA unmappable entity.
        assert_eq!(
            encode_html(encoding_rs::GB18030, "\u{E5E5}").as_ref(),
            b"&#58853;"
        );
        // ISO-8859-2 entity.
        assert_eq!(
            encode_html(encoding_rs::ISO_8859_2, "\u{00A2}").as_ref(),
            b"&#162;"
        );
    }

    #[test]
    fn parse_url_with_encoding_only_overrides_special_non_ws_query() {
        let base = Url::parse("https://example.com/dir/page.html").unwrap();
        // Query uses document encoding; unmappable code points emit `%26%23<dec>%3B`,
        // literal `&` and `;` stay unescaped, and fragment always stays UTF-8.
        let big5 =
            parse_url_with_encoding(Some(&base), "?a=†&b=1;c=%26%238224%3B#†", encoding_rs::BIG5)
                .unwrap();
        assert_eq!(big5.query(), Some("a=%26%238224%3B&b=1;c=%26%238224%3B"));
        assert_eq!(big5.fragment(), Some("%E2%80%A0"));

        let win =
            parse_url_with_encoding(Some(&base), "next?q=é#é", encoding_rs::WINDOWS_1252).unwrap();
        assert_eq!(win.as_str(), "https://example.com/dir/next?q=%E9#%C3%A9");

        // UTF-16LE output encoding is UTF-8.
        let utf16 = parse_url_with_encoding(Some(&base), "?†#†", encoding_rs::UTF_16LE).unwrap();
        assert_eq!(utf16.query(), Some("%E2%80%A0"));
        assert_eq!(utf16.fragment(), Some("%E2%80%A0"));

        // ISO-2022-JP control characters, Roman state, Katakana, and kanji runs.
        let iso =
            parse_url_with_encoding(Some(&base), "?\u{000E}A", encoding_rs::ISO_2022_JP).unwrap();
        assert_eq!(iso.query(), Some("%26%2365533%3BA"));
        let iso_roman = parse_url_with_encoding(
            Some(&base),
            "?\u{203E}\x0E\x0F\x1Bx",
            encoding_rs::ISO_2022_JP,
        )
        .unwrap();
        assert_eq!(
            iso_roman.query(),
            Some("%1B(J~%26%2365533%3B%26%2365533%3B%26%2365533%3Bx%1B(B")
        );
        let iso_kana =
            parse_url_with_encoding(Some(&base), "?\u{FF61}\x0Ex", encoding_rs::ISO_2022_JP)
                .unwrap();
        assert_eq!(iso_kana.query(), Some("%1B$B!%23%1B(B%26%2365533%3Bx"));
        let iso_kanji =
            parse_url_with_encoding(Some(&base), "?あ😀い", encoding_rs::ISO_2022_JP).unwrap();
        assert_eq!(
            iso_kanji.query(),
            Some("%1B$B$%22%1B(B%26%23128512%3B%1B$B$$%1B(B")
        );

        // Long input containing many unmappable characters exercises `OutputFull` growth.
        let many = format!("?{}", "†".repeat(64));
        let big5_many = parse_url_with_encoding(Some(&base), &many, encoding_rs::BIG5).unwrap();
        assert_eq!(big5_many.query(), Some("%26%238224%3B".repeat(64).as_str()));

        // WebSocket schemes always use UTF-8 for query per URL Standard.
        let ws = parse_url_with_encoding(None, "wss://example.com/?q=é", encoding_rs::WINDOWS_1252)
            .unwrap();
        assert_eq!(ws.query(), Some("q=%C3%A9"));

        // Non-special schemes always use UTF-8 for query per URL Standard.
        let custom =
            parse_url_with_encoding(None, "foo://host/?q=é", encoding_rs::WINDOWS_1252).unwrap();
        assert_eq!(custom.query(), Some("q=%C3%A9"));
    }
}
