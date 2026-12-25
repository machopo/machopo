//! Text tracks' members through their typed paths, and their tasks as a host runs them.
//! Which tracks are used, what comes of a `<track>`, and a
//! `TrackEvent` of script's are told in `dom_js`'s tests.

use std::rc::Rc;

use dom::{QualName, TargetRef};

use crate::media::{Page, media_page};
use crate::media_source::{Object, get, listen, method, number, object, set, string};
use crate::{Arg, Ret};

/// The page's media element, or another node, as an object of `interface`.
fn node(page: &mut Page, interface: &'static str, node: &dom::NodeRoot) -> Object {
    let object = page.dom.read(|cx| {
        let target = TargetRef::Node(node.get(cx.gc));
        cx.root_object(target.into())
    });
    (interface, Rc::new(object))
}

fn is_null(ret: Ret) -> bool {
    matches!(ret, Ret::Null)
}

#[test]
fn members() {
    let mut page = media_page();
    let audio = page.audio.clone();
    let media = node(&mut page, "HTMLMediaElement", &audio);
    let list = object("TextTrackList", get(&mut page, &media, "textTracks"));
    for event in ["addtrack", "removetrack", "change"] {
        listen(&mut page, &list, event);
    }
    assert_eq!(number(&mut page, &list, "length"), 0.0);

    let of = [Arg::Str("captions"), Arg::Str("L"), Arg::Str("nan")];
    let track = method(&mut page, &media, "addTextTrack", &of).unwrap();
    let track = object("TextTrack", track);
    let kind = [Arg::Str("forced")];
    assert!(method(&mut page, &media, "addTextTrack", &kind).is_err());
    for (name, is) in [
        ("kind", "captions"),
        ("label", "L"),
        ("language", "nan"),
        ("id", ""),
        ("inBandMetadataTrackDispatchType", ""),
        ("mode", "hidden"),
    ] {
        assert_eq!(string(&mut page, &track, name), is, "{name}");
    }
    assert_eq!(page.run(0.0), ["addtrack at #target"]);

    for name in ["cues", "activeCues"] {
        let cues = object("TextTrackCueList", get(&mut page, &track, name));
        assert_eq!(number(&mut page, &cues, "length"), 0.0);
        let by_id = method(&mut page, &cues, "getCueById", &[Arg::Str("a")]);
        assert!(is_null(by_id.unwrap()));
        // Of no name: `cues[index]`.
        assert!(is_null(
            method(&mut page, &cues, "", &[Arg::Number(0.0)]).unwrap()
        ));
    }
    for (mode, is, events) in [
        ("showing", "showing", &["change at #target"][..]),
        ("none", "showing", &[]),
        ("disabled", "disabled", &["change at #target"]),
    ] {
        set(&mut page, &track, "mode", Arg::Str(mode));
        assert_eq!(string(&mut page, &track, "mode"), is);
        assert_eq!(page.run(0.0), events, "{mode}");
    }
    assert!(is_null(get(&mut page, &track, "cues")));
    assert!(is_null(get(&mut page, &track, "activeCues")));

    let element = page.dom.mutate(|cx| {
        let audio = audio.get(cx.gc);
        let element = cx.create_element(cx.document_of(audio), QualName::html("track"));
        cx.set_attribute(element, "id", "i");
        cx.append_child(audio, element).unwrap();
        cx.root(element)
    });
    let element = node(&mut page, "HTMLTrackElement", &element);
    listen(&mut page, &element, "error");
    for (name, value, is) in [
        ("kind", "chapters", "chapters"),
        ("srclang", "yue", "yue"),
        ("label", "M", "M"),
        ("src", "a.vtt", "https://example.test/dir/a.vtt"),
    ] {
        set(&mut page, &element, name, Arg::Str(value));
        assert_eq!(string(&mut page, &element, name), is, "{name}");
    }
    let is_default = get(&mut page, &element, "default");
    assert!(matches!(is_default, Ret::Bool(false)));
    assert_eq!(number(&mut page, &element, "readyState"), 0.0);
    set(&mut page, &element, "default", Arg::Bool(true));
    assert_eq!(
        page.run(0.0),
        ["addtrack at #target", "change at #target", "error at TRACK"]
    );
    assert_eq!(number(&mut page, &element, "readyState"), 3.0);
    let of_element = object("TextTrack", get(&mut page, &element, "track"));
    assert_eq!(string(&mut page, &of_element, "mode"), "showing");

    assert_eq!(number(&mut page, &list, "length"), 2.0);
    for (index, label) in [(0.0, "M"), (1.0, "L")] {
        let at = method(&mut page, &list, "", &[Arg::Number(index)]).unwrap();
        let at = object("TextTrack", at);
        assert_eq!(string(&mut page, &at, "label"), label);
    }
    assert!(is_null(
        method(&mut page, &list, "", &[Arg::Number(2.0)]).unwrap()
    ));
    let by_id = method(&mut page, &list, "getTrackById", &[Arg::Str("i")]).unwrap();
    let by_id = object("TextTrack", by_id);
    assert_eq!(string(&mut page, &by_id, "label"), "M");
    let by_id = method(&mut page, &list, "getTrackById", &[Arg::Str("j")]);
    assert!(is_null(by_id.unwrap()));
}
