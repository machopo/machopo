//! Frame tokens: instance (`LocalFrameToken`, `RemoteFrameToken`,
//! `FrameToken`) and stable DevTools/WebDriver (`DevToolsFrameToken`),
//! written as 32 upper-case hex digits.

use protocol::{DevToolsFrameToken, FrameToken, LocalFrameToken, PageToken, RemoteFrameToken};

/// Its 32 upper-case hex digits, as Chrome's `frameId`; read back, of
/// either case.
#[test]
fn a_token_is_written_as_32_hex_digits() {
    let bytes = [
        0x00, 0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 0x10, 0x32, 0x54, 0x76, 0x98, 0xba,
        0xfe,
    ];
    let local = LocalFrameToken(bytes);
    let text = local.to_string();
    assert_eq!(text, "000123456789ABCDEF1032547698BAFE");
    assert_eq!(LocalFrameToken::parse(&text), Some(local));
    assert_eq!(LocalFrameToken::parse(&text.to_lowercase()), Some(local));
    assert_eq!(format!("{local:?}"), format!("LocalFrameToken({text})"));

    let remote = RemoteFrameToken(bytes);
    assert_eq!(remote.to_string(), text);
    assert_eq!(RemoteFrameToken::parse(&text), Some(remote));
    assert_eq!(RemoteFrameToken::parse(&text.to_lowercase()), Some(remote));
    assert_eq!(format!("{remote:?}"), format!("RemoteFrameToken({text})"));

    let as_local = FrameToken::from(local);
    assert_eq!(as_local, FrameToken::Local(local));
    assert_eq!(as_local.as_local(), Some(local));
    assert_eq!(as_local.as_remote(), None);

    let as_remote = FrameToken::from(remote);
    assert_eq!(as_remote, FrameToken::Remote(remote));
    assert_eq!(as_remote.as_local(), None);
    assert_eq!(as_remote.as_remote(), Some(remote));

    let devtools = DevToolsFrameToken(bytes);
    assert_eq!(devtools.to_string(), text);
    assert_eq!(DevToolsFrameToken::parse(&text), Some(devtools));
    assert_eq!(
        DevToolsFrameToken::parse(&text.to_lowercase()),
        Some(devtools)
    );
    assert_eq!(
        format!("{devtools:?}"),
        format!("DevToolsFrameToken({text})")
    );

    assert_eq!(PageToken(7), PageToken(7));
    assert_ne!(PageToken(7), PageToken(8));
}

/// Anything but 32 hex digits isn't one.
#[test]
fn what_isnt_a_token() {
    for text in [
        "",
        "000123456789ABCDEF1032547698BAF",
        "000123456789ABCDEF1032547698BAFE0",
        // Not a digit, and a sign `from_str_radix` would take.
        "000123456789ABCDEF1032547698BAFG",
        "+00123456789ABCDEF1032547698BAFE",
        // A child frame's id as the renderer wrote it before.
        "0123456789abcdef.f1",
        // 32 bytes, not 32 characters.
        "000123456789ABCDEF1032547698BAé",
    ] {
        assert_eq!(LocalFrameToken::parse(text), None, "{text:?}");
        assert_eq!(RemoteFrameToken::parse(text), None, "{text:?}");
        assert_eq!(DevToolsFrameToken::parse(text), None, "{text:?}");
    }
}
