//! What the card of a page's `alert()`, `confirm()` or `prompt()` says
//! ([`crate::dialog`]; Chromium's `JavaScriptTabModalDialogViewViews`).

use browser::JavaScriptDialog;
use l10n::UiStrings;
use protocol::TabId;
use protocol::renderer::JavaScriptDialogType;

use crate::dialog::{DialogButton, DialogId, DialogState};

/// How much of a message is shown: this many lines, one longer than this
/// many characters counting as more (Chromium's `kMessageTextMaxRows` and
/// `kMessageTextMaxCols`).
const MAX_ROWS: usize = 24;
const MAX_COLUMNS: usize = 80;

/// `dialog`, which `tab`'s page has open.
pub fn dialog_state(tab: TabId, dialog: &JavaScriptDialog, strings: &mut UiStrings) -> DialogState {
    DialogState {
        tab,
        id: DialogId::JavaScript(dialog.id),
        title: title(&dialog.origin, dialog.same_origin_as_main_frame, strings),
        message: shown_message(&dialog.message),
        field: match &dialog.kind {
            JavaScriptDialogType::Prompt { default_value } => {
                Some(default_value.as_str().to_owned())
            }
            JavaScriptDialogType::Alert | JavaScriptDialogType::Confirm => None,
        },
        checkbox: None,
        ok: strings.ok(),
        cancel: (dialog.kind != JavaScriptDialogType::Alert).then(|| strings.cancel()),
        default_button: DialogButton::Ok,
    }
}

/// Who says it (Chromium's `JavaScriptDialogManager::GetTitle`): the host,
/// and the port if it isn't its scheme's. As it is written in ASCII: letters
/// of another script that look like these are told apart. All of it, however
/// long, on as many lines as that takes: cut off, it could be another
/// site's.
fn title(origin: &url::Origin, same_origin_as_main_frame: bool, strings: &mut UiStrings) -> String {
    if !origin.is_tuple() {
        return if same_origin_as_main_frame {
            strings.dialog_this_page_says()
        } else {
            strings.dialog_embedded_page_here_says()
        };
    }
    let origin = origin.ascii_serialization();
    let site = ["https://", "http://"]
        .iter()
        .find_map(|scheme| origin.strip_prefix(scheme))
        .unwrap_or(&origin);
    if same_origin_as_main_frame {
        strings.dialog_page_says(site)
    } else {
        strings.dialog_embedded_page_says(site)
    }
}

/// As much of `message` as is shown.
fn shown_message(message: &str) -> String {
    let (mut rows, mut columns) = (1_usize, 0_usize);
    for (at, letter) in message.char_indices() {
        if letter == '\n' {
            rows = rows.saturating_add(1);
            columns = 0;
        } else if columns == MAX_COLUMNS {
            rows = rows.saturating_add(1);
            columns = 1;
        } else {
            columns = columns.saturating_add(1);
        }
        if rows > MAX_ROWS {
            return format!("{}…", &message[..at]);
        }
    }
    message.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_title_says_who_speaks() {
        let title_of = |url: &str, same| {
            let origin = url::Url::parse(url).unwrap().origin();
            title(&origin, same, &mut UiStrings::new(&l10n::ENGLISH))
        };
        assert_eq!(
            title_of("https://example.com/a", true),
            "\u{2068}example.com\u{2069} says"
        );
        assert_eq!(
            title_of("http://example.com/a", true),
            "\u{2068}example.com\u{2069} says"
        );
        assert_eq!(
            title_of("https://example.com:8443/a", true),
            "\u{2068}example.com:8443\u{2069} says"
        );
        assert_eq!(
            title_of("https://ad.example/a", false),
            "An embedded page at \u{2068}ad.example\u{2069} says"
        );
        assert_eq!(title_of("data:text/html,a", true), "This page says");
        assert_eq!(
            title_of("data:text/html,a", false),
            "An embedded page on this page says"
        );
        // Its Cyrillic "а" is told from "a".
        assert_eq!(
            title_of("https://аpple.example/", true),
            "\u{2068}xn--pple-43d.example\u{2069} says"
        );
        let long = format!("{}example.com", "a.".repeat(100));
        assert_eq!(
            title_of(&format!("https://{long}/"), true),
            format!("\u{2068}{long}\u{2069} says")
        );
    }

    #[test]
    fn the_card_is_of_the_dialog() {
        let origin = url::Url::parse("https://a.example").unwrap().origin();
        let state = |kind| {
            dialog_state(
                TabId(3),
                &JavaScriptDialog {
                    id: 9,
                    kind,
                    message: "a\n".repeat(30),
                    origin: origin.clone(),
                    same_origin_as_main_frame: false,
                },
                &mut UiStrings::new(&l10n::ENGLISH),
            )
        };
        let confirm = DialogState {
            tab: TabId(3),
            id: DialogId::JavaScript(9),
            title: "An embedded page at \u{2068}a.example\u{2069} says".to_owned(),
            message: format!("{}a…", "a\n".repeat(23)),
            field: None,
            checkbox: None,
            ok: "OK".to_owned(),
            cancel: Some("Cancel".to_owned()),
            default_button: DialogButton::Ok,
        };
        assert_eq!(state(JavaScriptDialogType::Confirm), confirm);
        assert_eq!(
            state(JavaScriptDialogType::Alert),
            DialogState {
                cancel: None,
                ..confirm.clone()
            }
        );
        let default_value = protocol::bounded_dialog_text("mine");
        assert_eq!(
            state(JavaScriptDialogType::Prompt { default_value }),
            DialogState {
                field: Some("mine".to_owned()),
                ..confirm
            }
        );
    }

    #[test]
    fn a_long_message_is_cut_off() {
        let same = |message: &str| assert_eq!(shown_message(message), message);
        same("");
        same("one\n\ntwo\n");
        // 24 lines, and as many of 80 characters.
        let lines = format!("{}last", "line\n".repeat(23));
        same(&lines);
        assert_eq!(
            shown_message(&format!("{lines}\nmore")),
            format!("{lines}…")
        );
        let wide = "é".repeat(24 * 80);
        same(&wide);
        assert_eq!(shown_message(&format!("{wide}é")), format!("{wide}…"));
        // A line of 81 is two; one of 80 and its end, one.
        let two = format!("{}\n", "x".repeat(81));
        assert_eq!(
            shown_message(&two.repeat(13)),
            format!("{}…", &two.repeat(12)[..12 * 82 - 1])
        );
        let one = format!("{}\n", "x".repeat(80));
        assert_eq!(
            shown_message(&one.repeat(24)),
            format!("{}…", &one.repeat(24)[..24 * 81 - 1])
        );
    }
}
