//! What the UI shows, in every language there is: the bubbles, the dialogs and
//! the full screen hint, each as it is open. (The sidebar's, the paste menu's
//! and the sad tab's words are tested where those are.)

use browser::{ExternalProtocolDialog, ExternalProtocolPermission, JavaScriptDialog};
use gfx::{RectF, SizeF};
use l10n::{LOCALES_WITH_STRINGS, UiStrings};
use protocol::TabId;
use protocol::renderer::JavaScriptDialogType;
use ui::{AnyViewId, Button, Checkbox, Clipboard, LabelStyle, Paragraph, ScrollView, TextContexts};

use crate::bubble::CardPlace;
use crate::chrome::{Chrome, UiMessage, UiState};
use crate::external_protocol_bubble::ExternalProtocolBubbleState;
use crate::popup_bubble::{BubbleRadioRow, PopupBubbleState, PopupIndicator};
use crate::storage_access_bubble::{
    EntryToggleButton, StorageAccessBubbleState, StorageAccessGrantEntry, StorageAccessIndicator,
};
use crate::{external_protocol_dialog, javascript_dialog};

struct NoClipboard;

impl Clipboard for NoClipboard {
    fn read(&mut self) -> Option<String> {
        None
    }
    fn write(&mut self, _: &str) -> bool {
        false
    }
}

const WINDOW: SizeF = SizeF::new(800.0, 600.0);

/// Everything that can be open, with what it says of `origin`.
fn screens(origin: &str, strings: &mut UiStrings) -> Vec<(&'static str, UiState)> {
    let place = CardPlace::below(RectF::new(740.0, 40.0, 24.0, 24.0), WINDOW);
    let state = || UiState {
        width: WINDOW.width,
        height: WINDOW.height,
        shown: vec![TabId(1)],
        tabs: vec![TabId(1)],
        titles: vec![String::new()],
        ..UiState::default()
    };
    let popups = |allowed, urls: &[&str], extra_blocked| UiState {
        popup_indicator: PopupIndicator::Blocked,
        popup_bubble: Some(PopupBubbleState {
            origin: Some(origin.to_owned()),
            allowed,
            urls: urls.iter().map(|&url| url.to_owned()).collect(),
            extra_blocked,
            place,
        }),
        ..state()
    };
    let cookies = |pending: bool, entries: &[bool]| UiState {
        storage_access_indicator: StorageAccessIndicator::Prompting,
        storage_access_bubble: Some(StorageAccessBubbleState {
            top_level_site: origin.to_owned(),
            pending: pending.then(|| origin.to_owned()),
            entries: entries
                .iter()
                .map(|&allowed| StorageAccessGrantEntry {
                    embedded_site: origin.to_owned(),
                    allowed,
                })
                .collect(),
            place,
        }),
        ..state()
    };
    let url_origin = || url::Url::parse(origin).unwrap().origin();
    let applications = UiState {
        external_protocol_indicator: true,
        external_protocol_bubble: Some(ExternalProtocolBubbleState {
            permissions: vec![ExternalProtocolPermission {
                origin: url_origin(),
                scheme: "slack".to_owned(),
            }],
            place,
        }),
        ..state()
    };
    let dialog = |dialog| UiState {
        dialog: Some(dialog),
        ..state()
    };
    let mut open = |origin, can_be_remembered| {
        dialog(external_protocol_dialog::dialog_state(
            TabId(1),
            &ExternalProtocolDialog {
                id: 1,
                application: "Slack".to_owned(),
                origin,
                can_be_remembered,
            },
            strings,
        ))
    };
    let known = open(Some(url_origin()), true);
    let unknown = open(None, false);
    let mut asks = |kind, same_origin_as_main_frame, origin| {
        dialog(javascript_dialog::dialog_state(
            TabId(1),
            &JavaScriptDialog {
                id: 1,
                kind,
                message: String::new(),
                origin,
                same_origin_as_main_frame,
            },
            strings,
        ))
    };
    let opaque = url::Origin::new_opaque;
    let prompt = JavaScriptDialogType::Prompt {
        default_value: Default::default(),
    };
    vec![
        ("pop-ups blocked", popups(false, &["https://a.example/"], 3)),
        ("pop-ups allowed", popups(true, &[], 0)),
        ("cookies asked for", cookies(true, &[])),
        ("cookies asked for again", cookies(true, &[true, false])),
        ("cookies", cookies(false, &[true, false])),
        ("applications", applications),
        ("an application", known),
        ("an application for no site", unknown),
        (
            "alert",
            asks(JavaScriptDialogType::Alert, true, url_origin()),
        ),
        (
            "confirm",
            asks(JavaScriptDialogType::Confirm, true, opaque()),
        ),
        ("prompt", asks(prompt, false, url_origin())),
        (
            "embedded",
            asks(JavaScriptDialogType::Confirm, false, opaque()),
        ),
    ]
}

/// `state` in `locale`, laid out and painted.
fn show(locale: &str, state: UiState) -> Chrome {
    let mut chrome = Chrome::new(true, Box::new(NoClipboard));
    chrome.set_application_locale(&locale.parse().unwrap());
    chrome.update(state);
    chrome.tree.paint();
    assert_eq!(chrome.tree.stale_views(), []);
    chrome
}

/// Each view with words, and them.
fn words(chrome: &Chrome) -> Vec<(AnyViewId, String)> {
    let tree = &chrome.tree;
    let mut words = Vec::new();
    for id in tree.find_all::<Paragraph>() {
        words.push((id.any(), tree.get(id).unwrap().text().to_owned()));
    }
    for id in tree.find_all::<Button<UiMessage>>() {
        words.push((id.any(), tree.get(id).unwrap().text().to_owned()));
    }
    for id in tree.find_all::<EntryToggleButton>() {
        words.push((id.any(), tree.get(id).unwrap().label().to_owned()));
    }
    for id in tree.find_all::<Checkbox>() {
        words.push((id.any(), tree.get(id).unwrap().text().to_owned()));
    }
    words
}

/// `text` without the names from outside it is about, which are between marks.
fn our_own(text: &str) -> String {
    let parts = text.split('\u{2068}').enumerate();
    parts
        .map(|(i, part)| match part.split_once('\u{2069}') {
            Some((_, rest)) if i > 0 => rest,
            _ => part,
        })
        .collect()
}

#[test]
fn nothing_is_said_in_english_only() {
    const ORIGIN: &str = "https://shop.example";
    let mut strings = UiStrings::new(&"en-XA".parse().unwrap());
    for (what, state) in screens(ORIGIN, &mut strings) {
        let chrome = show("en-XA", state);
        let words = words(&chrome);
        assert!(!words.is_empty(), "{what}");
        for (_, text) in words {
            // The site that asks, by itself.
            if text != ORIGIN {
                let ours = our_own(&text);
                let left = ours.contains(|c: char| c.is_ascii_alphabetic());
                assert!(
                    !left && ours.chars().any(char::is_alphabetic),
                    "{what}: {text}"
                );
            }
        }
    }
}

/// Views that are higher or wider than what they are in would be painted
/// over others, or cut off. What scrolls may hold more only if it `may_scroll`.
fn check_children_fit(chrome: &Chrome, id: AnyViewId, may_scroll: bool, what: &str) {
    let tree = &chrome.tree;
    let within = tree.absolute_bounds(id).unwrap();
    let scrolls = may_scroll
        && tree
            .find_all::<ScrollView>()
            .iter()
            .any(|list| list.any() == id);
    let children = tree.children(id);
    let bounds: Vec<RectF> = children
        .iter()
        .map(|&child| tree.absolute_bounds(child).unwrap())
        .collect();
    for (i, child) in bounds.iter().enumerate() {
        let wide = child.x >= within.x - 0.5 && child.right() <= within.right() + 0.5;
        let high = child.y >= within.y - 0.5 && child.bottom() <= within.bottom() + 0.5;
        assert!(wide && (high || scrolls), "{what}: {child:?} in {within:?}");
        for other in &bounds[i + 1..] {
            let common = child.intersect(other);
            assert!(
                common.width <= 0.5 || common.height <= 0.5,
                "{what}: {child:?} over {other:?}"
            );
        }
    }
    for &child in children {
        check_children_fit(chrome, child, may_scroll, what);
    }
}

#[test]
fn every_language_fits() {
    // As long as a name can be, and in labels as long as those can be.
    let long = format!(
        "https://{}example:65535",
        format!("{}.", "w".repeat(60)).repeat(4)
    );
    let mut text = TextContexts::new(true);
    let bold = LabelStyle::new(12.0).bold(true);
    for locale in LOCALES_WITH_STRINGS.iter().copied().chain(["en-XA"]) {
        let mut strings = UiStrings::new(&locale.parse().unwrap());
        for origin in ["https://shop.example", &long] {
            for (what, state) in screens(origin, &mut strings) {
                let what = format!("{locale}, {what}, {} letters", origin.len());
                let chrome = show(locale, state);
                let tree = &chrome.tree;
                let open = [
                    chrome.popup_bubble_view().map(|view| view.any()),
                    chrome.storage_access_bubble_view().map(|view| view.any()),
                    chrome
                        .external_protocol_bubble_view()
                        .map(|view| view.any()),
                    chrome.dialog_view().map(|view| view.any()),
                ];
                let [open] = open.into_iter().flatten().collect::<Vec<_>>()[..] else {
                    panic!("{what}: not one open");
                };
                check_children_fit(&chrome, open, origin == long, &what);
                let card = tree.absolute_bounds(open).unwrap();
                let window = RectF::from_size(WINDOW);
                assert_eq!(card.intersect(&window), card, "{what}");
                for id in tree.find_all::<Button<UiMessage>>() {
                    let label = tree.get(id).unwrap().text();
                    let width = text.label_styled(label, bold).width();
                    let button = tree.absolute_bounds(id).unwrap();
                    assert!(button.width > width + 16.0, "{what}: {label}");
                }
                for id in tree.find_all::<EntryToggleButton>() {
                    let label = tree.get(id).unwrap().label();
                    let width = text.label(label, 11.0).width();
                    let button = tree.absolute_bounds(id).unwrap();
                    assert!(button.width > width + 8.0, "{what}: {label}");
                }
            }
        }
    }
}

/// Of the choices a bubble gives, each says what a click on it does.
#[test]
fn the_words_are_those_of_what_is_clicked() {
    const ORIGIN: &str = "https://shop.example";
    let mut english = UiStrings::new(&l10n::ENGLISH);
    for (what, state) in screens(ORIGIN, &mut english) {
        let chrome = show("en-US", state);
        let tree = &chrome.tree;
        let said = |id: AnyViewId| {
            let mut words = words(&chrome);
            words.retain(|(view, _)| tree.is_within(*view, id));
            let [(_, text)] = &words[..] else {
                panic!("{what}: {words:?}");
            };
            our_own(text)
        };
        let radio = |name| tree.find::<BubbleRadioRow>(name).map(|id| said(id.any()));
        let button = |name| {
            tree.find::<Button<UiMessage>>(name)
                .map(|id| said(id.any()))
        };
        let toggles = || {
            let toggles = tree.find_all::<EntryToggleButton>();
            toggles
                .into_iter()
                .map(|id| said(id.any()))
                .collect::<Vec<_>>()
        };
        let title = words(&chrome).swap_remove(0).1;
        let (allow, block) = (
            "Always allow pop-ups from ",
            "Continue blocking pop-ups from ",
        );
        let radios = [radio("popup-allow-radio"), radio("popup-block-radio")];
        let buttons = [
            button("storage-access-allow-btn"),
            button("storage-access-block-btn"),
        ];
        let of = |words: [&str; 2]| words.map(|words| Some(words.to_owned()));
        match what {
            "pop-ups blocked" => {
                assert_eq!(
                    (title.as_str(), radios),
                    ("Pop-ups blocked", of([allow, block]))
                );
            }
            "pop-ups allowed" => {
                assert_eq!(
                    (title.as_str(), radios),
                    ("Pop-ups allowed", of([allow, block]))
                );
            }
            "cookies asked for" => assert_eq!(buttons, of(["Allow", "Block"])),
            // Its entries are one allowed, one not.
            "cookies" => assert_eq!(toggles(), ["Allowed", "Blocked"]),
            _ => {}
        }
    }
}
