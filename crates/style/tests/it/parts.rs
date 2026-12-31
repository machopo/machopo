//! A form control's UA shadow tree's parts, matched as their host's
//! pseudo-elements: the UA's rules for them (`input::-internal-inner-
//! editor`, `::placeholder`), the author's (the host's tree's: the
//! document's, or the shadow tree's it is in, not another), styled again
//! with their host; a control's native look (`effective_appearance`), its
//! parts' too, none where the author styles it; a media element's controls,
//! whose own parts' rules win over a page's controls'; a `<details>`' summary
//! and content (`::details-content`, which has `::before` and states of its
//! own); a `<meter>`'s and a `<progress>`' parts, by whether their host has a
//! native look.

use computed_style::{
    ComputedStyle, CursorKeyword, Display, EffectiveAppearance, LengthPercentage,
    LengthPercentageOrAuto, ListStyleType, Size, StyleColor, Visibility, WhiteSpaceCollapse,
};
use dom::{MediaControl, ShadowRootInit, ShadowRootMode, SlotAssignmentMode};
use gfx::Color;

use crate::Page;

/// The style of `part` of the control whose `id` is `id` (its UA shadow
/// tree built first, if it has none): its inner editor if `editor`, else
/// its placeholder.
fn part_style(page: &mut Page, id: &str, editor: bool) -> std::sync::Arc<ComputedStyle> {
    page.with(id, |cx, control| cx.ensure_shadow_tree(control));
    page.recalc();
    let token = &page.token;
    let document = &page.document;
    page.dom.read(|cx| {
        let control = crate::by_id(cx, document.get(cx.gc), id).expect("the control");
        let node = if editor {
            cx.inner_editor(control)
        } else {
            cx.placeholder_element(control)
        }
        .expect("the part");
        cx.computed_style(node, token).expect("styled").clone()
    })
}

#[test]
fn the_uas_and_the_authors_rules() {
    let mut page = Page::new(
        "<!doctype html><style>input::placeholder { color: rgb(1, 2, 3) } .other::placeholder { color: rgb(9, 9, 9) }</style>\
         <input id=t placeholder=p><textarea id=a placeholder=p></textarea><div id=host></div>",
    );
    // The UA's: an inner editor is a block, a text field's on one line.
    let style = part_style(&mut page, "t", true);
    assert_eq!(style.display, Display::Block);
    assert_eq!(style.white_space_collapse, WhiteSpaceCollapse::Preserve);
    // The author's beat the UA's color; another class's doesn't match; the
    // inner editor isn't the placeholder.
    assert_eq!(part_style(&mut page, "t", false).color, Color::rgb(1, 2, 3));
    assert_ne!(part_style(&mut page, "t", true).color, Color::rgb(1, 2, 3));
    // A text area's placeholder: the UA's color (the author's rule is an
    // input's), its line breaks kept.
    let area = part_style(&mut page, "a", false);
    assert_eq!(area.color, Color::rgb(117, 117, 117));
    assert_eq!(area.text_wrap_mode, computed_style::TextWrapMode::Wrap);
    assert_eq!(part_style(&mut page, "a", true).display, Display::Block);
    // A control in a shadow tree: that tree's rules, not the document's.
    page.with("host", |cx, host| {
        let root = cx.attach_shadow(
            host,
            ShadowRootInit {
                mode: ShadowRootMode::Open,
                delegates_focus: false,
                slot_assignment: SlotAssignmentMode::Named,
                clonable: false,
                serializable: false,
            },
        );
        let document = cx.document_of(host);
        let style = cx.create_element(document, dom::QualName::html("style"));
        let text = cx.create_text(document, "input::placeholder { color: rgb(4, 5, 6) }");
        cx.append_child(style, text).unwrap();
        cx.append_child(root, style).unwrap();
        let inner = cx.create_element(document, dom::QualName::html("input"));
        cx.set_attribute(inner, "id", "inner");
        cx.set_attribute(inner, "placeholder", "p");
        cx.append_child(root, inner).unwrap();
        cx.ensure_shadow_tree(inner);
    });
    page.recalc();
    let token = &page.token;
    let document = &page.document;
    let color = page.dom.read(|cx| {
        let host = crate::by_id(cx, document.get(cx.gc), "host").unwrap();
        let root = cx.shadow_root(host).unwrap();
        let inner = crate::by_id(cx, root, "inner").unwrap();
        let holder = cx.placeholder_element(inner).unwrap();
        cx.computed_style(holder, token).unwrap().color.clone()
    });
    assert_eq!(color, Color::rgb(4, 5, 6));
}

#[test]
fn a_part_is_styled_again_with_its_host() {
    let mut page = Page::new(
        "<!doctype html><style>input.on::placeholder { color: rgb(1, 2, 3) } input:disabled::placeholder { color: rgb(4, 5, 6) }</style>\
         <input id=t placeholder=p>",
    );
    assert_ne!(part_style(&mut page, "t", false).color, Color::rgb(1, 2, 3));
    page.with("t", |cx, t| cx.set_attribute(t, "class", "on"));
    assert_eq!(part_style(&mut page, "t", false).color, Color::rgb(1, 2, 3));
    page.with("t", |cx, t| cx.set_attribute(t, "disabled", ""));
    assert_eq!(part_style(&mut page, "t", false).color, Color::rgb(4, 5, 6));
}

#[test]
fn a_controls_native_look() {
    let mut page = Page::new(
        "<!doctype html><style>#styled { background: red } #none { appearance: none }</style>\
         <input id=t><input id=c type=checkbox><input id=r type=range><input id=b type=submit><button id=bb></button>\
         <textarea id=a></textarea><select id=s></select><select id=l size=3></select><input id=h type=hidden>\
         <input id=styled><input id=none type=checkbox><input id=q type=search><div id=d></div>",
    );
    let look = |page: &mut Page, id: &str| page.style(id).effective_appearance;
    assert_eq!(look(&mut page, "t"), EffectiveAppearance::TextField);
    assert_eq!(look(&mut page, "c"), EffectiveAppearance::Checkbox);
    assert_eq!(look(&mut page, "r"), EffectiveAppearance::SliderHorizontal);
    assert_eq!(look(&mut page, "b"), EffectiveAppearance::PushButton);
    assert_eq!(look(&mut page, "bb"), EffectiveAppearance::PushButton);
    assert_eq!(look(&mut page, "a"), EffectiveAppearance::TextArea);
    assert_eq!(look(&mut page, "s"), EffectiveAppearance::Menulist);
    assert_eq!(look(&mut page, "l"), EffectiveAppearance::Listbox);
    assert_eq!(look(&mut page, "h"), EffectiveAppearance::None);
    assert_eq!(
        look(&mut page, "styled"),
        EffectiveAppearance::None,
        "the author's background"
    );
    assert_eq!(look(&mut page, "none"), EffectiveAppearance::None);
    assert_eq!(look(&mut page, "d"), EffectiveAppearance::None);
    // A check box is the theme's size.
    assert_eq!(
        page.style("c").box_data.width,
        computed_style::Size::Px(13.0)
    );
    // A search field's clear button, a part.
    page.with("q", |cx, q| cx.ensure_shadow_tree(q));
    page.recalc();
    let token = &page.token;
    let document = &page.document;
    let cancel = page.dom.read(|cx| {
        let q = crate::by_id(cx, document.get(cx.gc), "q").unwrap();
        let container = cx
            .first_child(cx.user_agent_shadow_root(q).unwrap())
            .unwrap();
        let cancel = cx.last_child(container).unwrap();
        cx.computed_style(cancel, token)
            .unwrap()
            .effective_appearance
    });
    assert_eq!(cancel, EffectiveAppearance::SearchFieldCancelButton);
}

#[test]
fn an_audios_controls() {
    let mut page = Page::new(
        "<!doctype html><style>
           audio::-webkit-media-controls-mute-button { display: none }
           audio::-webkit-media-controls-panel { background-color: rgb(1, 2, 3) }
           audio::-webkit-media-controls-play-button,
           audio::-webkit-media-controls-volume-slider { transition: none }
           input { width: 77px; margin: 9px } button { width: 99px }
         </style><audio id=a controls></audio>",
    );
    page.with("a", |cx, audio| cx.ensure_shadow_tree(audio));
    /// The style of a control, or of what is `up` elements up from it.
    fn styles(page: &mut Page, control: MediaControl, up: usize) -> std::sync::Arc<ComputedStyle> {
        page.recalc();
        let token = &page.token;
        let document = &page.document;
        page.dom.read(|cx| {
            let audio = crate::by_id(cx, document.get(cx.gc), "a").unwrap();
            let control = cx.media_control_of(audio, control).unwrap();
            let node = std::iter::successors(Some(control), |&node| cx.parent(node)).nth(up);
            cx.computed_style(node.unwrap(), token)
                .expect("styled")
                .clone()
        })
    }
    /// A slider's track and thumb.
    fn slider(page: &mut Page, control: MediaControl) -> [std::sync::Arc<ComputedStyle>; 2] {
        page.recalc();
        let token = &page.token;
        let document = &page.document;
        page.dom.read(|cx| {
            let audio = crate::by_id(cx, document.get(cx.gc), "a").unwrap();
            let slider = cx.media_control_of(audio, control).unwrap();
            let thumb = cx.slider_thumb(slider).unwrap();
            [cx.parent(thumb).unwrap(), thumb]
                .map(|node| cx.computed_style(node, token).expect("styled").clone())
        })
    }
    let px = |px: f32| Size::Px(px);
    // The page's rules for its own controls aren't these', but the pseudo
    // elements' are.
    let play = styles(&mut page, MediaControl::Play, 0);
    assert_eq!(
        (play.box_data.width.clone(), play.box_data.height.clone()),
        (px(32.0), px(32.0))
    );
    assert_eq!(play.effective_appearance, EffectiveAppearance::None);
    // Nothing to play.
    assert_eq!(play.opacity, 0.3);
    assert_eq!(play.resolve(&play.background_color).a, 0);
    assert_eq!(
        styles(&mut page, MediaControl::Mute, 0).display,
        Display::None
    );
    // The focus ring of the one that mutes is all there: not under the
    // slider beside it, nor cut off by what is around both.
    let mute = styles(&mut page, MediaControl::Mute, 0);
    assert_eq!(mute.position, computed_style::Position::Relative);
    let around = styles(&mut page, MediaControl::Mute, 1);
    assert_eq!(around.overflow_x, computed_style::Overflow::Visible);
    let panel = styles(&mut page, MediaControl::Play, 1);
    assert_eq!(panel.resolve(&panel.background_color), Color::rgb(1, 2, 3));
    page.with("a", |cx, audio| {
        let play = cx.media_control_of(audio, MediaControl::Play).unwrap();
        cx.remove_attribute(play, "disabled");
        cx.set_hover_element(cx.document_of(audio), Some(play));
    });
    let play = styles(&mut page, MediaControl::Play, 0);
    assert_eq!(play.opacity, 1.0);
    let hovered = play.resolve(&play.background_color);
    assert_eq!(hovered, Color::rgba(32, 33, 36, 15));
    // Both sliders are drawn as CSS says, not as the platform does, though
    // the rules for any range are as specific.
    for control in [MediaControl::Timeline, MediaControl::Volume] {
        let style = styles(&mut page, control, 0);
        assert_eq!(style.box_data.width, px(0.0), "{control:?}");
        assert_eq!(style.effective_appearance, EffectiveAppearance::None);
        let [track, thumb] = slider(&mut page, control);
        assert_eq!(track.box_data.height, px(4.0));
        assert_eq!(track.backgrounds.background_image.len(), 2);
        assert_eq!(thumb.effective_appearance, EffectiveAppearance::None);
        assert_eq!(
            (thumb.box_data.width.clone(), thumb.box_data.height.clone()),
            (px(12.0), px(12.0))
        );
        assert_eq!(thumb.opacity, 0.0);
    }
    // The volume's is there once the pointer is on it or on its button.
    page.with("a", |cx, audio| {
        let mute = cx.media_control_of(audio, MediaControl::Mute).unwrap();
        cx.set_hover_element(cx.document_of(audio), Some(mute));
    });
    let volume = styles(&mut page, MediaControl::Volume, 0);
    assert_eq!(
        (volume.box_data.width.clone(), volume.opacity),
        (px(52.0), 1.0)
    );
    // What is hidden has no box, whatever the parts' own `display`.
    page.with("a", |cx, audio| {
        cx.set_media_controls_size(audio, 60.0, 54.0)
    });
    assert_eq!(
        styles(&mut page, MediaControl::Volume, 1).display,
        Display::None
    );
}

/// A `<video>`'s controls are white on what is darker than its pictures, larger on a large
/// one, and what turns while it waits does so as the UA stylesheet's `@keyframes` say, not
/// the page's of that name.
#[test]
fn a_videos_controls_have_their_own_look() {
    let mut page = Page::new(
        "<!doctype html><style id=s>
           @keyframes -internal-media-controls-spin { from { opacity: 1 } to { opacity: 0 } }
           @keyframes page { from { opacity: 1 } to { opacity: 0 } }
         </style><video id=v controls src=a.mp4></video><p id=p></p>",
    );
    page.with("v", |cx, video| cx.ensure_shadow_tree(video));
    fn styles(page: &mut Page, control: MediaControl, up: usize) -> std::sync::Arc<ComputedStyle> {
        page.recalc();
        let token = &page.token;
        let document = &page.document;
        page.dom.read(|cx| {
            let video = crate::by_id(cx, document.get(cx.gc), "v").unwrap();
            let control = cx.media_control_of(video, control).unwrap();
            let node = std::iter::successors(Some(control), |&node| cx.parent(node)).nth(up);
            cx.computed_style(node.unwrap(), token)
                .expect("styled")
                .clone()
        })
    }
    let px = |px: f32| Size::Px(px);
    let sizes = |style: &ComputedStyle| {
        (
            style.box_data.width.clone(),
            style.box_data.height.clone(),
            style.surround.margin.left.clone(),
        )
    };
    let margin = |px: f32| LengthPercentageOrAuto::LengthPercentage(LengthPercentage::Px(px));
    let play = styles(&mut page, MediaControl::Play, 0);
    assert_eq!(sizes(&play), (px(48.0), px(48.0), margin(-16.0)));
    let menu = styles(&mut page, MediaControl::Menu, 0);
    assert_eq!(sizes(&menu), (px(48.0), px(48.0), margin(0.0)));
    // It is there, but there are no pictures.
    let fullscreen = styles(&mut page, MediaControl::Fullscreen, 0);
    assert_eq!(sizes(&fullscreen), (px(48.0), px(48.0), margin(0.0)));
    assert_eq!(fullscreen.opacity, 0.3);
    assert!(fullscreen.border == play.border);
    assert_eq!(fullscreen.background_color, play.background_color);
    assert_eq!(fullscreen.transitions.duration, play.transitions.duration);
    // The popup's text is as dark as any menu's.
    assert_eq!(menu.color, Color::rgb(0, 0, 0));
    let row = styles(&mut page, MediaControl::Play, 1);
    assert_eq!(row.color, Color::WHITE);
    assert_eq!(row.box_data.height, px(48.0));
    let panel = styles(&mut page, MediaControl::Play, 2);
    assert_eq!(panel.backgrounds.background_image.len(), 1);
    let padding = |style: &ComputedStyle| style.surround.padding.bottom.clone();
    let timeline = styles(&mut page, MediaControl::Timeline, 0);
    assert_eq!(padding(&timeline), LengthPercentage::Px(20.0));
    // Nothing is behind them, as long as there are no pictures.
    let controls = styles(&mut page, MediaControl::Play, 4);
    assert_eq!(
        controls.resolve(&controls.background_color),
        Color::rgb(0x33, 0x33, 0x33)
    );

    // As large as a large screen.
    page.with("v", |cx, video| {
        cx.set_media_controls_size(video, 1441.0, 900.0);
    });
    let play = styles(&mut page, MediaControl::Play, 0);
    assert_eq!(sizes(&play), (px(64.0), px(64.0), margin(-16.0)));
    let menu = styles(&mut page, MediaControl::Menu, 0);
    assert_eq!(sizes(&menu), (px(64.0), px(64.0), margin(0.0)));
    let fullscreen = styles(&mut page, MediaControl::Fullscreen, 0);
    assert_eq!(sizes(&fullscreen), (px(64.0), px(64.0), margin(0.0)));
    let row = styles(&mut page, MediaControl::Play, 1);
    assert_eq!(row.box_data.height, px(64.0));

    // Rules of one name: whose each finds, and that it is what turns.
    page.recalc();
    let animation = page.dom.read(|cx| {
        let video = crate::by_id(cx, page.document.get(cx.gc), "v").unwrap();
        let controls = cx.first_child(cx.user_agent_shadow_root(video).unwrap());
        let loading = cx.last_child(controls.unwrap()).unwrap();
        let spinner = cx.first_child(loading).unwrap();
        let style = cx.computed_style(spinner, &page.token).expect("styled");
        style.rare.animations.name.to_vec()
    });
    let turns = "-internal-media-controls-spin";
    assert_eq!(format!("{animation:?}"), format!("[Name({turns:?})]"));
    let found = |page: &Page, name: &str| -> Vec<Option<usize>> {
        page.dom.read(|cx| {
            let document = page.document.get(cx.gc);
            let paragraph = crate::by_id(cx, document, "p").unwrap();
            let video = crate::by_id(cx, document, "v").unwrap();
            let controls = cx.first_child(cx.user_agent_shadow_root(video).unwrap());
            let loading = cx.last_child(controls.unwrap()).unwrap();
            let spinner = cx.first_child(loading).unwrap();
            [spinner, paragraph]
                .map(|element| {
                    let rule = page.engine.keyframes_rule(cx, element, name)?;
                    Some(rule.keyframes().count())
                })
                .to_vec()
        })
    };
    assert_eq!(found(&page, turns), [Some(1), Some(2)]);
    // A page has its own name for what it does with these.
    assert_eq!(found(&page, "page"), [Some(2), Some(2)]);
    page.with("s", |cx, style| cx.remove(style));
    page.recalc();
    assert_eq!(found(&page, turns), [Some(1), None]);
}

/// While they aren't to be seen a `<video>`'s controls go slowly, and the cursor with them,
/// and are there again at once.
#[test]
fn a_videos_controls_out_of_sight() {
    let mut page = Page::new("<!doctype html><video id=a controls></video><video id=b controls>");
    for id in ["a", "b"] {
        page.with(id, |cx, video| {
            cx.ensure_shadow_tree(video);
            let controls = cx.first_child(cx.user_agent_shadow_root(video).unwrap());
            let class = if id == "a" { "transparent" } else { "" };
            cx.set_attribute(controls.unwrap(), "class", class);
        });
    }
    page.recalc();
    let look = |id: &str| {
        page.dom.read(|cx| {
            let video = crate::by_id(cx, page.document.get(cx.gc), id).unwrap();
            let controls = cx.first_child(cx.user_agent_shadow_root(video).unwrap());
            let style = |node| cx.computed_style(node, &page.token).expect("styled");
            let around = style(cx.first_child(controls.unwrap()).unwrap());
            (
                style(controls.unwrap()).rare_inherited.cursor.keyword,
                around.opacity,
                around.visibility,
                around.transitions.duration.to_vec(),
                around.transitions.delay.to_vec(),
            )
        })
    };
    let hidden = (
        CursorKeyword::None,
        0.0,
        Visibility::Hidden,
        vec![1.0, 0.0],
        vec![0.0, 1.0],
    );
    assert_eq!(look("a"), hidden);
    let there = (
        CursorKeyword::Auto,
        1.0,
        Visibility::Visible,
        vec![0.25],
        vec![0.0],
    );
    assert_eq!(look("b"), there);
}

/// Of the `<details>` whose `id` is `id`: its content's slot, or its own
/// summary.
fn details_part<'gc>(
    cx: &dom::Cx<'_, 'gc>,
    document: dom::NodeRef<'gc>,
    id: &str,
    content: bool,
) -> dom::NodeRef<'gc> {
    let details = crate::by_id(cx, document, id).expect("the details");
    if content {
        return cx.details_content(details).expect("its content's slot");
    }
    let root = cx.user_agent_shadow_root(details).expect("its tree");
    let slot = cx.first_child(root).expect("its summary's slot");
    cx.first_child(slot).expect("its own summary")
}

/// The style of a part of a `<details>` (`details_part`).
fn details_style(page: &mut Page, id: &str, content: bool) -> std::sync::Arc<ComputedStyle> {
    page.recalc();
    let token = &page.token;
    let document = &page.document;
    page.dom.read(|cx| {
        let part = details_part(cx, document.get(cx.gc), id, content);
        cx.computed_style(part, token).expect("styled").clone()
    })
}

/// The style of the part `depth` below the UA shadow root of the element
/// whose `id` is `id`, each the first child of the one before.
fn gauge_part(page: &mut Page, id: &str, depth: usize) -> Option<std::sync::Arc<ComputedStyle>> {
    page.with(id, |cx, gauge| cx.ensure_shadow_tree(gauge));
    page.recalc();
    let token = &page.token;
    let document = &page.document;
    page.dom.read(|cx| {
        let gauge = crate::by_id(cx, document.get(cx.gc), id).expect("the gauge");
        let mut at = cx.user_agent_shadow_root(gauge).expect("its tree");
        for _ in 0..depth {
            at = cx.first_child(at).expect("a part");
        }
        cx.computed_style(at, token).cloned()
    })
}

/// The UA stylesheet draws a `<meter>`'s native look, which is another than
/// the one it has without it, and a `<progress>` has no parts with its. Its
/// host's look changing styles them again; a page's rules don't lose to them.
#[test]
fn a_gauges_parts_go_by_their_hosts_native_look() {
    let mut page = Page::new(
        "<!doctype html><style>.plain { appearance: none } .border { border: 1px solid }\
         #own::-webkit-meter-bar { background: rgb(1, 2, 3) }</style>\
         <meter id=m value=1></meter><progress id=p value=1></progress>\
         <meter id=own></meter>",
    );
    let bar = |page: &mut Page, id| gauge_part(page, id, 2).unwrap().background_color.clone();
    let rgb = |r, g, b| StyleColor::Rgba(Color::rgb(r, g, b));
    let native = rgb(0xef, 0xef, 0xef);
    let plain = StyleColor::Rgba(Color::rgba(0, 0, 0, 0));
    let gray = rgb(128, 128, 128);
    let hidden = |page: &mut Page| {
        gauge_part(page, "p", 1).is_none_or(|style| style.display == Display::None)
    };
    assert_eq!(bar(&mut page, "m"), native);
    let value = gauge_part(&mut page, "m", 3).unwrap();
    assert_eq!(value.background_color, rgb(0x10, 0x7c, 0x10));
    assert!(hidden(&mut page));
    for class in ["plain", "border"] {
        for id in ["m", "p"] {
            page.with(id, |cx, gauge| cx.set_attribute(gauge, "class", class));
        }
        assert_eq!(bar(&mut page, "m"), plain, "{class}");
        assert!(!hidden(&mut page), "{class}");
        assert_eq!(bar(&mut page, "p"), gray, "{class}");
        for id in ["m", "p"] {
            page.with(id, |cx, gauge| cx.set_attribute(gauge, "class", ""));
        }
        assert_eq!(bar(&mut page, "m"), native, "{class} no longer");
        assert!(hidden(&mut page), "{class} no longer");
    }
    assert_eq!(bar(&mut page, "own"), rgb(1, 2, 3));
}

fn marker(style: &ComputedStyle) -> (Display, ListStyleType) {
    (style.display, style.rare_inherited.list_style_type.clone())
}

#[test]
fn a_details_summary_is_a_list_item() {
    let closed = (Display::ListItem, ListStyleType::DisclosureClosed);
    let open = (Display::ListItem, ListStyleType::DisclosureOpen);
    let mut page = Page::new(
        "<!doctype html><details id=a><summary id=s>s</summary><summary id=other>o</summary></details>\
         <details id=b>r</details><summary id=alone>x</summary>",
    );
    let trees = |page: &mut Page| {
        for id in ["a", "b"] {
            page.with(id, |cx, details| cx.ensure_shadow_tree(details));
        }
    };
    trees(&mut page);
    page.recalc();
    assert_eq!(marker(&page.style("s")), closed);
    assert_eq!(marker(&details_style(&mut page, "b", false)), closed);
    for id in ["other", "alone"] {
        assert_eq!(page.style(id).display, Display::Block, "{id}");
    }
    for id in ["a", "b"] {
        page.with(id, |cx, details| cx.toggle_details(details));
    }
    page.recalc();
    assert_eq!(marker(&page.style("s")), open);
    assert_eq!(marker(&details_style(&mut page, "b", false)), open);
    // Another is the main one: each styled again, neither having changed.
    page.with("s", |cx, summary| {
        let details = cx.parent(summary).unwrap();
        cx.insert(details, summary, None);
    });
    page.recalc();
    assert_eq!(page.style("s").display, Display::Block);
    assert_eq!(marker(&page.style("other")), open);
}

#[test]
fn a_details_content_is_the_authors_to_style() {
    let mut page = Page::new(
        "<!doctype html><style>details::details-content { color: rgb(1, 2, 3) }\
         .other::details-content { color: rgb(9, 9, 9) }\
         ::details-content::before { content: 'b'; color: rgb(4, 5, 6) }\
         details::details-content:hover { opacity: 0.5 }\
         [open]::details-content { display: grid }</style>\
         <details id=a>r</details>",
    );
    page.with("a", |cx, details| cx.ensure_shadow_tree(details));
    let style = details_style(&mut page, "a", true);
    assert_eq!(style.display, Display::Block);
    assert_eq!(style.color, Color::rgb(1, 2, 3));
    assert_eq!(style.opacity, 1.0);
    let before = |page: &Page| {
        let token = &page.token;
        page.dom.read(|cx| {
            let part = details_part(cx, page.document.get(cx.gc), "a", true);
            let pseudo = cx.element_style(part, token)?.pseudo.as_ref()?;
            Some(pseudo.get(computed_style::PseudoId::Before)?.color.clone())
        })
    };
    assert!(before(&page).is_some_and(|color| color == Color::rgb(4, 5, 6)));
    // Its own state, and its host's attributes.
    page.with("a", |cx, details| {
        cx.set_hover_element(cx.document_of(details), cx.details_content(details));
        cx.toggle_details(details);
    });
    let style = details_style(&mut page, "a", true);
    assert_eq!(style.opacity, 0.5);
    assert_eq!(style.display, Display::Grid);
}

/// What the parts of `#i`, an `<img>` that shows its text instead of its
/// image, are styled as: whether in a frame, whether that is seen, and whether
/// with an icon.
fn broken_look(page: &mut Page) -> (bool, bool, bool) {
    let frame = gauge_part(page, "i", 1).expect("what it shows");
    let icon = gauge_part(page, "i", 2).expect("its icon");
    let framed = frame.display == Display::FlowRoot;
    assert!(framed || frame.display == Display::Inline);
    let border = frame.border.width.top > 0.0;
    (framed, border, icon.display != Display::None)
}

const TEXT: (bool, bool, bool) = (false, false, true);
const NOTHING: (bool, bool, bool) = (false, false, false);
const FRAME: (bool, bool, bool) = (true, true, true);
const SMALL: (bool, bool, bool) = (true, false, false);

fn set(page: &mut Page, name: &str, value: Option<&str>) {
    page.with("i", |cx, img| match value {
        Some(value) => cx.set_attribute(img, name, value),
        None => drop(cx.remove_attribute(img, name)),
    });
}

/// The look of an `<img>` without its image follows its attributes: nothing
/// where it stands for nothing, else an icon and its text.
#[test]
fn a_broken_images_look_without_a_size() {
    let mut page = Page::new("<!doctype html><img id=i src=''>");
    assert_eq!(broken_look(&mut page), NOTHING);
    set(&mut page, "src", Some("a.png"));
    // It isn't fetched here, so is still one without.
    page.with("i", |cx, _| {
        for element in cx.take_image_updates() {
            cx.run_image_update(element, None);
        }
    });
    assert_eq!(broken_look(&mut page), TEXT);
    for (name, value, expected) in [
        ("alt", Some(""), NOTHING),
        ("title", Some("T"), NOTHING),
        ("alt", None, TEXT),
        ("title", Some(""), NOTHING),
        ("title", None, TEXT),
        ("alt", Some("A"), TEXT),
    ] {
        set(&mut page, name, value);
        assert_eq!(broken_look(&mut page), expected, "{name}={value:?}");
    }
}

/// With both sizes, or one that the other follows, it is in a frame that big,
/// if it has no `alt`; too small a one is just that big. In quirks mode one of
/// them is enough, and its `alt` is no matter.
fn broken_looks_with_a_size(quirks: bool) {
    let doctype = if quirks { "" } else { "<!doctype html>" };
    let mut page = Page::new(&format!(
        "{doctype}<style>.size {{ width: 40px; height: 30px }} .flat {{ width: 40px; height: 17.5px }}\
         .narrow {{ width: 17px; height: 40px }} .room {{ width: 18px; height: 18px }}\
         .wide {{ width: 40px }} .high {{ height: 40px }}\
         .ratio {{ width: 40px; aspect-ratio: 2 }}\
         .high-ratio {{ height: 40px; aspect-ratio: auto 2 }}\
         .share {{ width: 5%; height: 2em }} .only-ratio {{ aspect-ratio: 2 }}\
         </style><img id=i src=''>"
    ));
    for (class, sized, sized_in_quirks) in [
        ("size", Some(FRAME), Some(FRAME)),
        ("flat", Some(SMALL), Some(SMALL)),
        ("narrow", Some(SMALL), Some(SMALL)),
        ("room", Some(FRAME), Some(FRAME)),
        ("ratio", Some(FRAME), Some(FRAME)),
        ("high-ratio", Some(FRAME), Some(FRAME)),
        ("share", Some(FRAME), Some(FRAME)),
        ("wide", None, Some(FRAME)),
        ("high", None, Some(FRAME)),
        ("only-ratio", None, None),
    ] {
        set(&mut page, "class", Some(class));
        for (alt, title, unsized_look) in [
            (None, None, NOTHING),
            (Some(""), None, NOTHING),
            (Some(""), Some("T"), NOTHING),
            (None, Some("T"), TEXT),
            (Some("A"), None, TEXT),
        ] {
            set(&mut page, "alt", alt);
            set(&mut page, "title", title);
            let expected = if quirks {
                sized_in_quirks
            } else {
                sized.filter(|_| alt != Some("A"))
            };
            assert_eq!(
                broken_look(&mut page),
                expected.unwrap_or(unsized_look),
                "{class} {alt:?} {title:?}"
            );
        }
    }
}

#[test]
fn a_broken_images_look_with_a_size() {
    broken_looks_with_a_size(false);
}

#[test]
fn a_broken_images_look_with_a_size_in_quirks_mode() {
    broken_looks_with_a_size(true);
}
