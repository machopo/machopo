//! What the card says that asks the user before another program opens a
//! page's URL ([`crate::dialog`]; Chromium's `ExternalProtocolDialog`).

use browser::ExternalProtocolDialog;
use l10n::UiStrings;
use protocol::TabId;

use crate::dialog::{DialogButton, DialogId, DialogState};

/// As much of a program's name as is shown, in characters (Chromium's
/// `kMaxCommandCharsToDisplay`).
const MAX_NAME_LENGTH: usize = 32;

/// `dialog`, which `tab` shows. What a page can have asked for a click or a
/// key on is as good as Cancel: that is the default.
pub fn dialog_state(
    tab: TabId,
    dialog: &ExternalProtocolDialog,
    strings: &mut UiStrings,
) -> DialogState {
    let application = elide(&dialog.application);
    // With its scheme, as the site may be one that anybody can write to on
    // the way (`http:`).
    let site = dialog.origin.as_ref().map(url::Origin::ascii_serialization);
    let checkbox = site.as_ref().filter(|_| dialog.can_be_remembered);
    let checkbox = checkbox.map(|site| strings.open_application_always(site));
    let message = match &site {
        Some(site) => strings.open_application_wanted_by(site),
        None => strings.open_application_wanted_by_unknown(),
    };
    DialogState {
        tab,
        id: DialogId::ExternalProtocol(dialog.id),
        title: strings.open_application_ask(&application),
        message,
        field: None,
        checkbox,
        ok: strings.open_application(&application),
        cancel: Some(strings.cancel()),
        default_button: DialogButton::Cancel,
    }
}

/// `name`, its middle left out if it is long (Chromium's `gfx::ElideString`).
fn elide(name: &str) -> String {
    const ELLIPSIS: &str = "...";
    const RIGHT: usize = (MAX_NAME_LENGTH - ELLIPSIS.len()) / 2;
    const LEFT: usize = MAX_NAME_LENGTH - ELLIPSIS.len() - RIGHT;
    let length = name.chars().count();
    if length <= MAX_NAME_LENGTH {
        return name.to_owned();
    }
    let left = name.chars().take(LEFT);
    let right = name.chars().skip(length.saturating_sub(RIGHT));
    left.chain(ELLIPSIS.chars()).chain(right).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A name from outside is set apart from the sentence it is in, so that it
    /// can't change the order the sentence is read in: a mark before it, one
    /// after.
    #[test]
    fn the_card_names_the_program_and_the_site() {
        let state = |url: Option<&str>, can_be_remembered| {
            let origin = url.map(|url| url::Url::parse(url).unwrap().origin());
            dialog_state(
                TabId(3),
                &ExternalProtocolDialog {
                    id: 9,
                    application: "Slack".to_owned(),
                    origin,
                    can_be_remembered,
                },
                &mut UiStrings::new(&l10n::ENGLISH),
            )
        };
        let message = |url| state(url, false).message;
        let always = "Always allow \u{2068}https://a.example\u{2069} to open links of this type in the \
                      associated app";
        assert_eq!(
            state(Some("https://a.example/b"), true),
            DialogState {
                tab: TabId(3),
                id: DialogId::ExternalProtocol(9),
                title: "Open \u{2068}Slack\u{2069}?".to_owned(),
                message: "\u{2068}https://a.example\u{2069} wants to open this application."
                    .to_owned(),
                field: None,
                checkbox: Some(always.to_owned()),
                ok: "Open \u{2068}Slack\u{2069}".to_owned(),
                cancel: Some("Cancel".to_owned()),
                default_button: DialogButton::Cancel,
            }
        );
        assert_eq!(
            message(Some("http://а.example:81/")),
            "\u{2068}http://xn--80a.example:81\u{2069} wants to open this application."
        );
        assert_eq!(message(None), "A website wants to open this application.");
        assert_eq!(state(Some("http://a.example/b"), false).checkbox, None);
    }

    #[test]
    fn a_long_name_loses_its_middle() {
        let name = |length| "é".repeat(length);
        assert_eq!(elide(""), "");
        assert_eq!(elide(&name(32)), name(32));
        assert_eq!(elide(&name(33)), format!("{}...{}", name(15), name(14)));
        let long = format!("{}{}{}", "a".repeat(15), "b".repeat(90), "c".repeat(14));
        let elided = format!("{}...{}", "a".repeat(15), "c".repeat(14));
        assert_eq!(elide(&long), elided);
    }
}
