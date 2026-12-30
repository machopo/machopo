//! Turning response bytes into text: HTML's encoding sniffing algorithm for
//! documents, and css-syntax's for stylesheets (Blink's
//! `TextResourceDecoder`). Decoding itself is encoding_rs, which follows
//! the WHATWG Encoding standard.

use encoding_rs::{Encoding, UTF_8, UTF_16BE, UTF_16LE, WINDOWS_1252, X_USER_DEFINED};
pub use protocol::prescan::{PRESCAN_BYTES, declares_wasm_scripts, prescan_metas};

/// A document's text as its body comes (Blink's `TextResourceDecoder`, which
/// the document's parser feeds as the bytes come): in the encoding its start
/// says, never another after, a character cut between two pieces decoded
/// whole.
pub struct DocumentDecoder {
    decoder: encoding_rs::Decoder,
    /// The BOM's bytes still to skip.
    bom: usize,
}

impl DocumentDecoder {
    /// The decoder of a document of `mime_type` whose transport said
    /// `charset`, from `start`, its body's first `PRESCAN_BYTES` (or all of
    /// a shorter one); `more`: more of it may come after; `parent_encoding`:
    /// a same-origin parent HTML document's encoding (HTML encoding sniffing).
    pub fn new(
        mime_type: &str,
        charset: Option<&str>,
        start: &[u8],
        more: bool,
        parent_encoding: Option<&'static Encoding>,
    ) -> Self {
        let (encoding, bom) = document_encoding(mime_type, charset, start, more, parent_encoding);
        Self {
            decoder: encoding.new_decoder_without_bom_handling(),
            bom,
        }
    }

    /// What the document's text is read in: its sheets' default.
    pub fn encoding(&self) -> &'static Encoding {
        self.decoder.encoding()
    }

    /// The text of the body's next `bytes` (`last`: the end of it); what
    /// ends cut short of a character waits for the next.
    pub fn decode(&mut self, bytes: &[u8], last: bool) -> String {
        let skip = self.bom.min(bytes.len());
        self.bom = self.bom.saturating_sub(skip);
        let mut rest = &bytes[skip..];
        let mut text = String::new();
        loop {
            // The most it may need; a length past what that counts
            // goes in steps (`OutputFull` asks for room again).
            let room = self
                .decoder
                .max_utf8_buffer_length(rest.len())
                .unwrap_or(rest.len());
            text.reserve(room);
            let (result, read, _) = self.decoder.decode_to_string(rest, &mut text, last);
            rest = &rest[read..];
            if result == encoding_rs::CoderResult::InputEmpty {
                return text;
            }
        }
    }
}

/// Whether `mime_type` (with optional parameters) is an XML MIME type per
/// MIME Sniffing (`text/xml`, `application/xml`, or `*+xml`).
fn is_xml_mime(mime_type: &str) -> bool {
    site::mime::parse_mime_type(mime_type)
        .is_some_and(|parsed| site::mime::is_xml_mime_type(&parsed.essence))
}

/// HTML's "encoding sniffing algorithm", in order: a BOM, the transport's
/// `charset`, `<meta charset>` in the first 1024 bytes, a same-origin parent
/// document's encoding (excluding UTF-16BE/LE), then a default.
/// `start` is the body's start (`more`: more of it may come).
///
/// The default: a start that is valid UTF-8 (all of it, but for a
/// character `more` may finish) is read as UTF-8, anything else as
/// windows-1252 (the standard's default for most locales, and what keeps
/// the result independent of the machine). Chrome runs an encoding
/// detector on the start here, which says UTF-8 for such pages, and
/// Firefox reads valid UTF-8 `file:`s as UTF-8; without this, an
/// undeclared UTF-8 page would come out garbled. XML documents default to
/// UTF-8 (honoring an ASCII XML declaration's `encoding` if recognized).
fn document_encoding(
    mime_type: &str,
    charset: Option<&str>,
    start: &[u8],
    more: bool,
    parent_encoding: Option<&'static Encoding>,
) -> (&'static Encoding, usize) {
    if let Some((encoding, len)) = Encoding::for_bom(start) {
        return (encoding, len);
    }
    if let Some(encoding) = charset.and_then(|label| Encoding::for_label(label.as_bytes())) {
        return (encoding, 0);
    }
    if is_xml_mime(mime_type) {
        if let Some(encoding) = xml_declaration_encoding(start) {
            return (encoding, 0);
        }
        return (UTF_8, 0);
    }
    if mime_type == "text/html" {
        if let Some(encoding) = prescan(&start[..start.len().min(PRESCAN_BYTES)]) {
            return (encoding, 0);
        }
        if let Some(parent) = parent_encoding.filter(|&e| e != UTF_16BE && e != UTF_16LE) {
            return (parent, 0);
        }
    }
    let utf8 = match std::str::from_utf8(start) {
        Ok(_) => true,
        // Cut off at its end: the rest of the character may come.
        Err(error) => more && error.error_len().is_none(),
    };
    if utf8 {
        return (UTF_8, 0);
    }
    (WINDOWS_1252, 0)
}

/// An XML file's text (an SVG image's; Blink's `TextResourceDecoder` for
/// XML): a BOM, the transport's `charset`, the XML declaration's
/// `encoding`, then UTF-8, XML's default.
pub fn decode_xml(charset: Option<&str>, body: &[u8]) -> String {
    let (encoding, bom_len) = Encoding::for_bom(body)
        .or_else(|| {
            charset
                .and_then(|label| Encoding::for_label(label.as_bytes()))
                .map(|e| (e, 0))
        })
        .or_else(|| xml_declaration_encoding(body).map(|e| (e, 0)))
        .unwrap_or((UTF_8, 0));
    let (text, _) = encoding.decode_without_bom_handling(&body[bom_len..]);
    text.into_owned()
}

/// `<?xml ... encoding="label"?>` at the very start, its label quoted
/// either way.
#[expect(
    clippy::arithmetic_side_effects,
    reason = "`at` is where `encoding` starts in the declaration: its end is in it too"
)]
fn xml_declaration_encoding(body: &[u8]) -> Option<&'static Encoding> {
    let rest = body.strip_prefix(b"<?xml")?;
    let declaration = &rest[..find(rest, b"?>")?];
    let at = find(declaration, b"encoding")?;
    let value = declaration[at + b"encoding".len()..]
        .trim_ascii_start()
        .strip_prefix(b"=")?
        .trim_ascii_start();
    let (&quote, value) = value.split_first()?;
    if quote != b'"' && quote != b'\'' {
        return None;
    }
    let end = value.iter().position(|&b| b == quote)?;
    Encoding::for_label(&value[..end])
}

/// A stylesheet's text (css-syntax "decode bytes") and the encoding it was
/// in: a BOM's, the transport's `charset`, `@charset`'s, then its
/// environment's: its document's, or of one another sheet imports, that
/// sheet's.
pub fn decode_stylesheet(
    charset: Option<&str>,
    body: &[u8],
    environment_encoding: &'static Encoding,
) -> (String, &'static Encoding) {
    let (encoding, bom_len) = Encoding::for_bom(body)
        .or_else(|| {
            charset
                .and_then(|label| Encoding::for_label(label.as_bytes()))
                .map(|e| (e, 0))
        })
        .or_else(|| at_charset(body).map(|e| (e, 0)))
        .unwrap_or((environment_encoding, 0));
    let (text, _) = encoding.decode_without_bom_handling(&body[bom_len..]);
    (text.into_owned(), encoding)
}

/// A classic script's text (HTML "fetch a classic script"): a BOM, the
/// transport's `charset`, then the document's encoding.
pub fn decode_script(
    charset: Option<&str>,
    body: &[u8],
    document_encoding: &'static Encoding,
) -> String {
    let (encoding, bom_len) = Encoding::for_bom(body)
        .or_else(|| {
            charset
                .and_then(|label| Encoding::for_label(label.as_bytes()))
                .map(|e| (e, 0))
        })
        .unwrap_or((document_encoding, 0));
    let (text, _) = encoding.decode_without_bom_handling(&body[bom_len..]);
    text.into_owned()
}

/// `@charset "label";` at the very start, as css-syntax reads it: exactly
/// those bytes, with UTF-16 meaning UTF-8 (the bytes were ASCII after all).
fn at_charset(body: &[u8]) -> Option<&'static Encoding> {
    let rest = body.strip_prefix(b"@charset \"")?;
    let end = rest[..rest.len().min(PRESCAN_BYTES)]
        .windows(2)
        .position(|w| w == b"\";")?;
    let encoding = Encoding::for_label(&rest[..end])?;
    Some(if encoding == UTF_16BE || encoding == UTF_16LE {
        UTF_8
    } else {
        encoding
    })
}

/// HTML's "prescan a byte stream to determine its encoding": looks for a
/// `<meta charset>` or `<meta http-equiv=content-type content=...>`.
fn prescan(bytes: &[u8]) -> Option<&'static Encoding> {
    prescan_metas(bytes, meta_charset)
}

/// The encoding one `<meta>` declares, from its attributes.
fn meta_charset(attributes: &[(Vec<u8>, Vec<u8>)]) -> Option<&'static Encoding> {
    let mut seen: Vec<&[u8]> = Vec::new();
    let mut got_pragma = false;
    let mut need_pragma = None;
    let mut charset = None;
    for (name, value) in attributes {
        // Only the first of each name counts.
        if seen.contains(&name.as_slice()) {
            continue;
        }
        match name.as_slice() {
            b"http-equiv" if value.eq_ignore_ascii_case(b"content-type") => got_pragma = true,
            b"content" if charset.is_none() => {
                if let Some(encoding) = charset_from_content(value) {
                    charset = Some(encoding);
                    need_pragma = Some(true);
                }
            }
            b"charset" => {
                charset = Encoding::for_label(value);
                need_pragma = Some(false);
            }
            _ => {}
        }
        seen.push(name);
    }
    match need_pragma {
        None => return None,
        Some(true) if !got_pragma => return None,
        _ => {}
    }
    let encoding = charset?;
    Some(if encoding == UTF_16BE || encoding == UTF_16LE {
        UTF_8
    } else if encoding == X_USER_DEFINED {
        WINDOWS_1252
    } else {
        encoding
    })
}

/// HTML's "extracting a character encoding from a meta element", for
/// `content="text/html; charset=..."`.
#[expect(
    clippy::arithmetic_side_effects,
    reason = "`i` steps over bytes of `content` found or read: at most its length (a slice's, <= isize::MAX) and one"
)]
fn charset_from_content(content: &[u8]) -> Option<&'static Encoding> {
    let mut i = 0;
    loop {
        i += find(&content[i..], b"charset")? + b"charset".len();
        while content.get(i).is_some_and(|&b| is_space(b)) {
            i += 1;
        }
        if content.get(i) == Some(&b'=') {
            break;
        }
    }
    i += 1;
    while content.get(i).is_some_and(|&b| is_space(b)) {
        i += 1;
    }
    let value = match content.get(i)? {
        &quote @ (b'"' | b'\'') => {
            let rest = &content[i + 1..];
            &rest[..rest.iter().position(|&b| b == quote)?]
        }
        _ => {
            let rest = &content[i..];
            let end = rest
                .iter()
                .position(|&b| is_space(b) || b == b';')
                .unwrap_or(rest.len());
            &rest[..end]
        }
    };
    Encoding::for_label(value)
}

fn is_space(b: u8) -> bool {
    matches!(b, b'\t' | b'\n' | b'\x0C' | b'\r' | b' ')
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

#[cfg(test)]
mod tests {
    use encoding_rs::{BIG5, SHIFT_JIS, UTF_16LE, WINDOWS_1252};

    use super::*;

    fn html(body: &[u8]) -> &'static Encoding {
        document_encoding("text/html", None, body, false, None).0
    }

    /// The text of a body of `mime_type` that comes in `pieces`, and what
    /// it was read in.
    fn decode_in_pieces(mime_type: &str, pieces: &[&[u8]]) -> (String, &'static Encoding) {
        let start: Vec<u8> = pieces.concat().into_iter().take(PRESCAN_BYTES).collect();
        let whole = pieces.concat().len() <= PRESCAN_BYTES;
        let mut decoder = DocumentDecoder::new(mime_type, None, &start, !whole, None);
        let mut text = String::new();
        for piece in pieces {
            text.push_str(&decoder.decode(piece, false));
        }
        text.push_str(&decoder.decode(b"", true));
        (text, decoder.encoding())
    }

    #[test]
    fn bom_beats_the_header_which_beats_meta() {
        let meta = b"<meta charset=big5>";
        assert_eq!(
            document_encoding("text/html", Some("shift_jis"), meta, false, None).0,
            SHIFT_JIS
        );
        let with_bom = [&b"\xFF\xFE"[..], meta].concat();
        assert_eq!(
            document_encoding("text/html", Some("shift_jis"), &with_bom, false, None),
            (UTF_16LE, 2)
        );
        assert_eq!(html(meta), BIG5);
        // An unknown label in the header is skipped.
        assert_eq!(
            document_encoding("text/html", Some("bogus"), meta, false, None).0,
            BIG5
        );
    }

    #[test]
    fn meta_forms() {
        assert_eq!(html(b"<META CHARSET='Big5'>"), BIG5);
        assert_eq!(
            html(b"<meta http-equiv=\"Content-Type\" content=\"text/html; charset=shift_jis\">"),
            SHIFT_JIS
        );
        // `content` needs the pragma.
        assert_eq!(
            html(b"<meta content=\"text/html; charset=big5\">\xE9"),
            WINDOWS_1252
        );
        // Only the first `charset` attribute counts.
        assert_eq!(html(b"<meta charset=big5 charset=shift_jis>"), BIG5);
        // UTF-16 in a meta is UTF-8; x-user-defined is windows-1252.
        assert_eq!(html(b"<meta charset=utf-16le>\xE9"), UTF_8);
        assert_eq!(html(b"<meta charset=x-user-defined>"), WINDOWS_1252);
    }

    /// XML: a BOM, the header, the declaration, then UTF-8 (not
    /// windows-1252, even for bytes that aren't UTF-8).
    #[test]
    fn xml_encodings() {
        let declared = "<?xml version=\"1.0\" encoding='Shift_JIS'?><a>\u{8868}</a>";
        let (bytes, _, _) = SHIFT_JIS.encode(declared);
        assert!(decode_xml(None, &bytes).contains('\u{8868}'));
        assert!(!decode_xml(Some("windows-1252"), &bytes).contains('\u{8868}'));
        let with_bom = [&b"\xEF\xBB\xBF"[..], "<a>\u{e9}</a>".as_bytes()].concat();
        assert_eq!(decode_xml(Some("shift_jis"), &with_bom), "<a>\u{e9}</a>");
        assert_eq!(
            decode_xml(None, "<a>\u{e9}</a>".as_bytes()),
            "<a>\u{e9}</a>"
        );
        assert_eq!(decode_xml(None, b"<a>\xE9</a>"), "<a>\u{FFFD}</a>");
    }

    #[test]
    fn a_meta_declares_wasm_scripts() {
        assert!(declares_wasm_scripts(
            b"<!DOCTYPE html><meta name=script content=wasm>"
        ));
        // The values in any case; the attributes in any order, among others.
        assert!(declares_wasm_scripts(
            b"<meta charset=utf-8><META id=x CONTENT='WASM' NAME=\"Script\">"
        ));
        // Another name, another content, one of the two.
        assert!(!declares_wasm_scripts(b"<meta name=scripts content=wasm>"));
        assert!(!declares_wasm_scripts(b"<meta name=script content=js>"));
        assert!(!declares_wasm_scripts(b"<meta name=script>"));
        assert!(!declares_wasm_scripts(b"<meta content=wasm>"));
        assert!(!declares_wasm_scripts(b""));
        // Not in a comment, nor in another tag's attribute.
        assert!(!declares_wasm_scripts(
            b"<!-- <meta name=script content=wasm> -->"
        ));
        assert!(!declares_wasm_scripts(
            b"<p title='<meta name=script content=wasm>'>"
        ));
        // Past the first 1024 bytes it doesn't count.
        let late = [&[b' '; 1024][..], b"<meta name=script content=wasm>"].concat();
        assert!(!declares_wasm_scripts(&late));
        let just = [&[b' '; 993][..], b"<meta name=script content=wasm>"].concat();
        assert_eq!(just.len(), 1024);
        assert!(declares_wasm_scripts(&just));
    }

    #[test]
    fn prescan_skips_comments_and_other_tags() {
        assert_eq!(
            html(b"<!-- <meta charset=big5> --><meta charset=shift_jis>"),
            SHIFT_JIS
        );
        assert_eq!(html(b"<!--><meta charset=big5>"), BIG5);
        assert_eq!(html(b"<p title='<meta charset=big5>'>\xE9"), WINDOWS_1252);
        assert_eq!(
            html(b"<!DOCTYPE html><html><head><meta charset=big5>"),
            BIG5
        );
        // Past the first 1024 bytes it doesn't count.
        let late = [&[b' '; 1024][..], b"<meta charset=big5>\xE9"].concat();
        assert_eq!(html(&late), WINDOWS_1252);
    }

    #[test]
    fn default_is_utf8_when_valid_else_windows_1252() {
        assert_eq!(html("<p>中文".as_bytes()), UTF_8);
        assert_eq!(html(b"<p>caf\xE9"), WINDOWS_1252);
        assert_eq!(
            document_encoding("application/xhtml+xml", None, b"\xE9", false, None).0,
            UTF_8
        );
        assert_eq!(
            document_encoding(
                "application/xml",
                None,
                b"\x00\x00\xFE\xFF",
                false,
                Some(WINDOWS_1252)
            )
            .0,
            UTF_8
        );
        assert_eq!(
            document_encoding(
                "text/xml; charset=bogus",
                None,
                b"\xE9",
                false,
                Some(WINDOWS_1252)
            )
            .0,
            UTF_8
        );
        assert_eq!(
            document_encoding("image/svg+xml", None, b"\xE9", false, Some(WINDOWS_1252)).0,
            UTF_8
        );
        let (text, encoding) = decode_in_pieces("text/plain", &[b"caf\xE9"]);
        assert_eq!((text.as_str(), encoding), ("café", WINDOWS_1252));
    }

    #[test]
    fn a_body_decodes_as_it_comes() {
        // A character cut between two pieces is decoded whole.
        let (text, encoding) = decode_in_pieces(
            "text/html",
            &[
                "<p>中".as_bytes(),
                &"文".as_bytes()[..1],
                &"文".as_bytes()[1..],
            ],
        );
        assert_eq!((text.as_str(), encoding), ("<p>中文", UTF_8));
        // The BOM, skipped, may come in a piece of its own.
        let (text, encoding) = decode_in_pieces("text/html", &[b"\xEF\xBB", b"\xBFok"]);
        assert_eq!((text.as_str(), encoding), ("ok", UTF_8));
        // A start cut in a character is UTF-8 if more may come, not if it
        // is all the body.
        let cut = &"中".as_bytes()[..2];
        assert_eq!(
            document_encoding("text/html", None, cut, true, None).0,
            UTF_8
        );
        assert_eq!(
            document_encoding("text/html", None, cut, false, None).0,
            WINDOWS_1252
        );
        // What comes after the start doesn't change the encoding: an
        // undeclared page whose start is ASCII stays UTF-8.
        let start = vec![b'a'; PRESCAN_BYTES];
        let (text, encoding) = decode_in_pieces("text/html", &[&start, b"caf\xE9"]);
        assert_eq!(encoding, UTF_8);
        assert!(text.ends_with("caf\u{FFFD}"), "{text}");
    }

    #[test]
    fn stylesheets() {
        let big5 = "p{content:'中'}";
        let (bytes, _, _) = BIG5.encode(big5);
        assert_eq!(
            decode_stylesheet(Some("big5"), &bytes, UTF_8),
            (big5.to_owned(), BIG5)
        );
        let with_rule = [&b"@charset \"big5\";"[..], &bytes].concat();
        assert_eq!(
            decode_stylesheet(None, &with_rule, UTF_8),
            (format!("@charset \"big5\";{big5}"), BIG5)
        );
        // Falls back to its environment's encoding.
        assert_eq!(
            decode_stylesheet(None, &bytes, BIG5),
            (big5.to_owned(), BIG5)
        );
        // `@charset "utf-16"` is read as UTF-8.
        assert_eq!(
            decode_stylesheet(None, "@charset \"utf-16\";é".as_bytes(), WINDOWS_1252),
            ("@charset \"utf-16\";é".to_owned(), UTF_8)
        );
        // The BOM wins over everything.
        assert_eq!(
            decode_stylesheet(Some("big5"), b"\xEF\xBB\xBFp{}", BIG5),
            ("p{}".to_owned(), UTF_8)
        );
    }

    #[test]
    fn html_child_inherits_same_origin_parent_encoding_except_utf16() {
        let utf32_be_bom = b"\x00\x00\xFE\xFF\x00\x00\x00a";
        assert_eq!(
            document_encoding("text/html", None, utf32_be_bom, false, Some(UTF_8)).0,
            UTF_8
        );
        assert_eq!(
            document_encoding("text/html", None, utf32_be_bom, false, Some(WINDOWS_1252)).0,
            WINDOWS_1252
        );
        // Valid UTF-8 ASCII bytes still inherit parent windows-1252.
        assert_eq!(
            document_encoding("text/html", None, b"hello", false, Some(WINDOWS_1252)).0,
            WINDOWS_1252
        );
        // UTF-16BE and UTF-16LE are not inherited without a BOM.
        assert_eq!(
            document_encoding("text/html", None, b"caf\xE9", false, Some(UTF_16LE)).0,
            WINDOWS_1252
        );
        assert_eq!(
            document_encoding("text/html", None, b"caf\xE9", false, Some(UTF_16BE)).0,
            WINDOWS_1252
        );
        // BOM, transport charset, and meta beat parent encoding.
        assert_eq!(
            document_encoding("text/html", None, b"\xFF\xFE\x00\x00", false, Some(UTF_8)),
            (UTF_16LE, 2)
        );
        assert_eq!(
            document_encoding("text/html", Some("big5"), b"hi", false, Some(WINDOWS_1252)).0,
            BIG5
        );
        assert_eq!(
            document_encoding(
                "text/html",
                None,
                b"<meta charset=shift_jis>",
                false,
                Some(WINDOWS_1252)
            )
            .0,
            SHIFT_JIS
        );
        // Plain text and XML do not inherit parent HTML encoding.
        assert_eq!(
            document_encoding("text/plain", None, b"hello", false, Some(WINDOWS_1252)).0,
            UTF_8
        );
    }

    #[test]
    fn document_decoder_strips_only_one_bom() {
        let (utf8, enc) = decode_in_pieces("text/html", &[b"\xEF\xBB\xBF\xEF\xBB\xBF"]);
        assert_eq!((utf8.as_str(), enc), ("\u{FEFF}", UTF_8));
        let (le, enc) = decode_in_pieces("text/html", &[b"\xFF\xFE\xFF\xFE"]);
        assert_eq!((le.as_str(), enc), ("\u{FEFF}", UTF_16LE));
        let (be, enc) = decode_in_pieces("text/html", &[b"\xFE\xFF\xFE\xFF"]);
        assert_eq!((be.as_str(), enc), ("\u{FEFF}", UTF_16BE));
    }
}
