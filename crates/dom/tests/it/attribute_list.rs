//! An element's attributes as one list of slots: their order as the list
//! is outgrown and as one is removed, a borrowed value staying where it
//! was whatever becomes of the list, how many slots a list is made with
//! and where they are (in the object up to eight), and `Attr` nodes, which
//! read their element's attribute while they are one of its and keep the
//! value it had once they aren't.

use dom::{Cx, Dom, DomError, NodeRef, QualName};
use elise::{Gc, HeapOptions};

fn element<'gc>(cx: &Cx<'_, 'gc>) -> NodeRef<'gc> {
    let document = cx.create_document(true);
    cx.create_element(document, QualName::html("div"))
}

/// The element's attributes in order, as `name=value`.
fn attributes<'gc>(cx: &Cx<'_, 'gc>, element: NodeRef<'gc>) -> Vec<String> {
    let listed: Vec<String> = (0..cx.attribute_count(element))
        .map(|index| {
            let attribute = cx.attribute_at(element, index).unwrap();
            format!(
                "{}={}",
                dom::names::get(attribute.name.local),
                attribute.value
            )
        })
        .collect();
    // Each is where its index says, by name and by value too.
    for (index, attribute) in listed.iter().enumerate() {
        let (name, value) = attribute.split_once('=').unwrap();
        assert_eq!(
            dom::names::get(cx.attribute_name_at(element, index).unwrap().local()).to_string(),
            name
        );
        assert_eq!(
            cx.attribute_value_at(element, index)
                .unwrap()
                .to_owned()
                .to_string(),
            value
        );
        assert_eq!(cx.get_attribute(element, name).unwrap().to_string(), value);
    }
    assert!(cx.attribute_at(element, listed.len()).is_none());
    assert!(cx.attribute_name_at(element, listed.len()).is_none());
    assert!(cx.attribute_value_at(element, listed.len()).is_none());
    assert_eq!(cx.has_any_attribute_fast(element), !listed.is_empty());
    listed
}

/// Attributes added one by one stay in the order they came, each with its
/// value, past every size the list has had.
#[test]
fn attributes_keep_their_order_as_the_list_is_outgrown() {
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        let element = element(cx);
        assert_eq!(attributes(cx, element), [] as [&str; 0]);
        let mut expected = Vec::new();
        for index in 0..19 {
            cx.set_attribute(element, &format!("a{index}"), &format!("v{index}"));
            expected.push(format!("a{index}=v{index}"));
            assert_eq!(attributes(cx, element), expected);
        }
        // One set again changes where it is.
        cx.set_attribute(element, "a3", "changed");
        expected[3] = "a3=changed".to_owned();
        assert_eq!(attributes(cx, element), expected);
    });
}

/// One removed leaves the others in order, wherever it was; the last one
/// removed leaves none, and attributes can be added again.
#[test]
fn a_removed_attribute_leaves_the_others_in_order() {
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        let element = element(cx);
        for name in ["a", "b", "c", "d", "e"] {
            cx.set_attribute(element, name, &name.to_uppercase());
        }
        assert_eq!(cx.remove_attribute(element, "c").unwrap().to_string(), "C");
        assert_eq!(attributes(cx, element), ["a=A", "b=B", "d=D", "e=E"]);
        assert_eq!(cx.remove_attribute(element, "a").unwrap().to_string(), "A");
        assert_eq!(attributes(cx, element), ["b=B", "d=D", "e=E"]);
        assert_eq!(cx.remove_attribute(element, "e").unwrap().to_string(), "E");
        assert_eq!(attributes(cx, element), ["b=B", "d=D"]);
        assert!(cx.remove_attribute(element, "e").is_none());
        // One put back is last.
        cx.set_attribute(element, "a", "again");
        assert_eq!(attributes(cx, element), ["b=B", "d=D", "a=again"]);
        for name in ["b", "d", "a"] {
            cx.remove_attribute(element, name).unwrap();
        }
        assert_eq!(attributes(cx, element), [] as [&str; 0]);
        cx.set_attribute(element, "z", "1");
        cx.set_attribute(element, "y", "2");
        cx.set_attribute(element, "x", "3");
        assert_eq!(attributes(cx, element), ["z=1", "y=2", "x=3"]);
    });
}

/// A value borrowed is the attribute's as it was when other attributes
/// come (the list outgrown) and go, and when its own is removed; set
/// again, it is the new value (the slot's).
#[test]
fn a_borrowed_value_stays_where_it_was() {
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        let element = element(cx);
        cx.set_attribute(element, "a", "first");
        cx.set_attribute(element, "b", "second");
        let a = cx.attribute_value(element, "a").unwrap();
        let b = cx.attribute_value(element, "b").unwrap();
        for index in 0..9 {
            cx.set_attribute(element, &format!("more{index}"), "x");
        }
        assert_eq!(a.to_owned().to_string(), "first");
        assert_eq!(b.to_owned().to_string(), "second");
        // Another removed before it: the list's attributes move down, the
        // borrowed value doesn't.
        cx.remove_attribute(element, "a").unwrap();
        assert_eq!(b.to_owned().to_string(), "second");
        assert_eq!(a.to_owned().to_string(), "first");
        // Its own removed, and one put where it was.
        cx.remove_attribute(element, "b").unwrap();
        cx.set_attribute(element, "c", "third");
        assert_eq!(b.to_owned().to_string(), "second");
        // One added in the list's room, then set: its value where it is.
        let c = cx.attribute_value(element, "c").unwrap();
        cx.set_attribute(element, "c", "fourth");
        assert_eq!(c.to_owned().to_string(), "fourth");
        assert_eq!(
            cx.get_attribute(element, "c").unwrap().to_string(),
            "fourth"
        );
    });
}

/// How many lists `f` made.
fn lists_made(f: impl FnOnce()) -> u64 {
    let before = dom::attribute_lists_for_testing().expect("a debug build");
    f();
    dom::attribute_lists_for_testing().unwrap() - before
}

/// The lists made are few: one of two slots for the first attribute, one
/// of twice the slots each time it is outgrown; one put back after one
/// was removed fills the room that left; the parser's element and a copy
/// get one list made for all of their attributes.
#[test]
fn few_lists_are_made() {
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        let document = cx.create_document(true);
        let element = cx.create_element(document, QualName::html("div"));
        let set = |name: &str| cx.set_attribute(element, name, "v");
        assert_eq!(lists_made(|| set("a")), 1);
        assert_eq!(lists_made(|| set("b")), 0);
        assert_eq!(lists_made(|| set("c")), 1);
        assert_eq!(lists_made(|| set("d")), 0);
        assert_eq!(lists_made(|| set("e")), 1);
        assert_eq!(lists_made(|| ["f", "g", "h"].into_iter().for_each(set)), 0);
        // A value changed: where it is.
        assert_eq!(lists_made(|| set("a")), 0);
        // One removed, one put back, again and again.
        for _ in 0..3 {
            assert_eq!(lists_made(|| drop(cx.remove_attribute(element, "h"))), 1);
            assert_eq!(lists_made(|| set("h")), 0);
        }
        // The same of a list with fewer slots (one fewer would be another
        // kind of list).
        let two = cx.create_element(document, QualName::html("p"));
        cx.set_attribute(two, "a", "v");
        cx.set_attribute(two, "b", "v");
        for _ in 0..3 {
            assert_eq!(lists_made(|| drop(cx.remove_attribute(two, "b"))), 1);
            assert_eq!(lists_made(|| cx.set_attribute(two, "b", "v")), 0);
        }
        // The last one removed leaves no list.
        let one = cx.create_element(document, QualName::html("p"));
        cx.set_attribute(one, "a", "v");
        assert_eq!(lists_made(|| drop(cx.remove_attribute(one, "a"))), 0);
        assert!(!cx.has_any_attribute_fast(one));
        // The parser's element and a copy of it: one list each, of the
        // least slots a list has that hold their attributes (one, two,
        // four or eight in the list; as many as the attributes past that).
        let names: Vec<_> = (0..12)
            .map(|index| dom::names::intern(&format!("data-{index}")))
            .collect();
        for (count, slots) in [
            (1, 1),
            (2, 2),
            (3, 4),
            (4, 4),
            (5, 8),
            (8, 8),
            (9, 9),
            (12, 12),
        ] {
            let given: Vec<_> = names[..count].iter().map(|&name| (name, "v")).collect();
            let mut made = None;
            assert_eq!(
                lists_made(|| {
                    made = Some(cx.create_html_element_with_attributes(
                        document,
                        dom::names::local::DIV,
                        &given,
                    ));
                }),
                1,
                "{count} attributes"
            );
            let made = made.unwrap();
            assert_eq!(cx.attribute_count(made), count);
            let mut copy = None;
            assert_eq!(
                lists_made(|| copy = Some(cx.clone_node(made, None, false))),
                1
            );
            let copy = copy.unwrap();
            assert_eq!(attributes(cx, copy), attributes(cx, made));
            // As many more as its slots hold go into them; one more makes a
            // list of twice the slots.
            for element in [made, copy] {
                for more in count..slots {
                    let add = || cx.set_attribute(element, &format!("more-{more}"), "v");
                    assert_eq!(lists_made(add), 0, "{count} attributes, the {more}th");
                }
                let outgrow = || cx.set_attribute(element, "outgrown", "v");
                assert_eq!(lists_made(outgrow), 1, "{count} attributes");
                for more in slots.saturating_add(1)..slots.saturating_mul(2) {
                    let add = || cx.set_attribute(element, &format!("more-{more}"), "v");
                    assert_eq!(lists_made(add), 0, "{count} attributes, the {more}th");
                }
                assert_eq!(cx.attribute_count(element), slots.saturating_mul(2));
                let outgrow = || cx.set_attribute(element, "outgrown-again", "v");
                assert_eq!(lists_made(outgrow), 1, "{count} attributes");
            }
        }
        // An element with no attributes: no list for it, nor for its copy.
        let bare = cx.create_element(document, QualName::html("span"));
        assert_eq!(
            lists_made(|| {
                cx.clone_node(bare, None, false);
            }),
            0
        );
    });
}

/// The bytes the heap counts after `f`, less those before: what the JS
/// engine is told the DOM grew by.
fn heap_grew(dom: &mut Dom, f: impl FnOnce(&Cx<'_, '_>)) -> usize {
    let before = dom.used_bytes();
    dom.mutate(|cx| f(cx));
    dom.used_bytes() - before
}

/// A list of up to eight slots has them in its object: the heap counts
/// their bytes, a list's of each number of slots more than the one's
/// before. A longer list's slots are outside the heap, which counts only
/// the object.
#[test]
fn a_short_lists_slots_are_the_heaps() {
    // Nothing is collected meanwhile: every byte allocated is counted.
    let mut dom = Dom::with_options(HeapOptions {
        nursery_bytes: 0,
        ..HeapOptions::default()
    });
    let document = dom.mutate(|cx| cx.root(cx.create_document(true)));
    let names: Vec<_> = (0..9)
        .map(|index| dom::names::intern(&format!("data-{index}")))
        .collect();
    // An element with `count` attributes, by the parser's way (one list,
    // made for them), less an element with none.
    let mut list_bytes = |count: usize| {
        let mut made = |count: usize| {
            heap_grew(&mut dom, |cx| {
                let document = document.get(cx.gc);
                let given: Vec<_> = names[..count].iter().map(|&name| (name, "")).collect();
                cx.create_html_element_with_attributes(document, dom::names::local::DIV, &given);
            })
        };
        made(count) - made(0)
    };
    let slot = std::mem::size_of::<usize>() * 4;
    let (one, two, four, eight) = (list_bytes(1), list_bytes(2), list_bytes(4), list_bytes(8));
    assert!(one >= slot, "{one}");
    assert!(two >= one + slot, "{two} after {one}");
    assert!(four >= two + 2 * slot, "{four} after {two}");
    assert!(eight >= four + 4 * slot, "{eight} after {four}");
    // Three attributes are in a list of four slots, five in one of eight.
    assert_eq!(list_bytes(3), four);
    assert_eq!(list_bytes(5), eight);
    // Nine are outside the heap: the object is a length and where they are.
    assert!(list_bytes(9) < one, "{} against {one}", list_bytes(9));
}

/// An `Attr` of an element reads and writes its element's attribute, and
/// is the same node each time, whatever becomes of the list meanwhile.
#[test]
fn an_attr_follows_its_elements_attribute() {
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        let element = element(cx);
        cx.set_attribute(element, "a", "1");
        cx.set_attribute(element, "b", "2");
        let b = cx.attr_node(element, "b").unwrap();
        assert!(
            cx.attr_owner(b)
                .is_some_and(|owner| Gc::ptr_eq(owner, element))
        );
        assert_eq!(cx.attr_value_string(b).to_string(), "2");
        cx.set_attribute(element, "b", "3");
        assert_eq!(cx.attr_value(b).to_owned().to_string(), "3");
        // The list outgrown, and one before it removed: still its.
        for index in 0..5 {
            cx.set_attribute(element, &format!("more{index}"), "x");
        }
        cx.remove_attribute(element, "a").unwrap();
        assert!(Gc::ptr_eq(cx.attr_node(element, "b").unwrap(), b));
        assert!(Gc::ptr_eq(cx.attr_node_at(element, 0).unwrap(), b));
        cx.set_attr_value(b, "4");
        assert_eq!(cx.get_attribute(element, "b").unwrap().to_string(), "4");
        assert_eq!(cx.attr_value_string(b).to_string(), "4");
        assert_eq!(dom::names::get(cx.attr_name(b).local).to_string(), "b");
        // Another attribute's `Attr` is another node.
        let other = cx.attr_node(element, "more0").unwrap();
        assert!(!Gc::ptr_eq(other, b));
        assert_eq!(cx.attr_value_string(other).to_string(), "x");
    });
}

/// An `Attr` whose attribute was removed has the value it had then, of no
/// element; what its element's attributes become is nothing to it, and an
/// attribute of its name put back has another `Attr`.
#[test]
fn an_attr_taken_off_keeps_the_value_it_had() {
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        let element = element(cx);
        cx.set_attribute(element, "a", "1");
        cx.set_attribute(element, "b", "2");
        let a = cx.attr_node(element, "a").unwrap();
        cx.set_attribute(element, "a", "changed");
        cx.remove_attribute(element, "a").unwrap();
        assert!(cx.attr_owner(a).is_none());
        assert_eq!(cx.attr_value_string(a).to_string(), "changed");
        cx.set_attribute(element, "a", "new");
        assert_eq!(cx.attr_value_string(a).to_string(), "changed");
        let again = cx.attr_node(element, "a").unwrap();
        assert!(!Gc::ptr_eq(again, a));
        assert_eq!(cx.attr_value_string(again).to_string(), "new");
        // Its own value now: setting it leaves the element's alone.
        cx.set_attr_value(a, "mine");
        assert_eq!(cx.attr_value(a).to_owned().to_string(), "mine");
        assert_eq!(cx.get_attribute(element, "a").unwrap().to_string(), "new");
        // `removeAttributeNode`: only of its element.
        assert_eq!(
            cx.remove_attribute_node(element, a).err(),
            Some(DomError::NotFound)
        );
        assert!(Gc::ptr_eq(
            cx.remove_attribute_node(element, again).unwrap(),
            again
        ));
        assert!(cx.attr_owner(again).is_none());
        assert_eq!(cx.attr_value_string(again).to_string(), "new");
        assert_eq!(attributes(cx, element), ["b=2"]);
    });
}

/// `setAttributeNode`: an `Attr` of no element becomes the element's
/// attribute, last or in place of the one of its name, whose `Attr` is
/// given back with the value it had; one of another element's is refused.
#[test]
fn an_attr_put_on_an_element_is_its_attribute() {
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        let element = element(cx);
        let document = cx.document_of(element);
        cx.set_attribute(element, "a", "1");
        cx.set_attribute(element, "b", "2");
        // A new attribute: last.
        let c = cx.create_attr(document, QualName::local("c"), "3");
        assert_eq!(cx.attr_value_string(c).to_string(), "3");
        assert!(cx.set_attribute_node(element, c).unwrap().is_none());
        assert_eq!(attributes(cx, element), ["a=1", "b=2", "c=3"]);
        assert!(Gc::ptr_eq(cx.attr_node(element, "c").unwrap(), c));
        cx.set_attribute(element, "c", "4");
        assert_eq!(cx.attr_value_string(c).to_string(), "4");
        // Itself again: nothing changes.
        assert!(
            cx.set_attribute_node(element, c)
                .unwrap()
                .is_some_and(|attr| Gc::ptr_eq(attr, c))
        );
        // In place of the one of its name, where that one was.
        let old = cx.attr_node(element, "a").unwrap();
        let new = cx.create_attr(document, QualName::local("a"), "5");
        let replaced = cx.set_attribute_node(element, new).unwrap().unwrap();
        assert!(Gc::ptr_eq(replaced, old));
        assert!(cx.attr_owner(old).is_none());
        assert_eq!(cx.attr_value_string(old).to_string(), "1");
        assert_eq!(attributes(cx, element), ["a=5", "b=2", "c=4"]);
        assert!(Gc::ptr_eq(cx.attr_node(element, "a").unwrap(), new));
        cx.set_attr_value(new, "6");
        assert_eq!(cx.get_attribute(element, "a").unwrap().to_string(), "6");
        assert_eq!(cx.attr_value_string(old).to_string(), "1");
        // One with no `Attr` made for it yet is replaced the same way.
        let b = cx.create_attr(document, QualName::local("b"), "7");
        let replaced = cx.set_attribute_node(element, b).unwrap().unwrap();
        assert_eq!(cx.attr_value_string(replaced).to_string(), "2");
        assert!(cx.attr_owner(replaced).is_none());
        assert_eq!(attributes(cx, element), ["a=6", "b=7", "c=4"]);
        // One of another element's.
        let other = cx.create_element(document, QualName::html("p"));
        assert_eq!(
            cx.set_attribute_node(other, b).err(),
            Some(DomError::InUseAttribute)
        );
        // A copy is of no element, with the value now.
        let copy = cx.clone_node(b, None, false);
        assert!(cx.attr_owner(copy).is_none());
        assert_eq!(cx.attr_value_string(copy).to_string(), "7");
        cx.set_attribute(element, "b", "8");
        assert_eq!(cx.attr_value_string(copy).to_string(), "7");
    });
}

/// An `Attr` put in place of an attribute of its namespace and local name
/// brings its own prefix: the attribute's name is the `Attr`'s.
#[test]
fn an_attr_put_in_place_of_another_brings_its_prefix() {
    const XLINK: &str = "http://www.w3.org/1999/xlink";
    let named = |prefix| QualName {
        namespace: Some(XLINK),
        prefix: Some(prefix),
        local: "href",
    };
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        let element = element(cx);
        cx.set_attribute_ns(element, named("x"), "1");
        let old = cx.attr_node_ns(element, Some(XLINK), "href").unwrap();
        let new = cx.create_attr(cx.document_of(element), named("y"), "2");
        let replaced = cx.set_attribute_node(element, new).unwrap().unwrap();
        assert!(Gc::ptr_eq(replaced, old));
        let prefix = |attr| dom::names::get(cx.attr_name(attr).prefix).to_string();
        assert_eq!(prefix(old), "x");
        assert_eq!(cx.attr_value_string(old).to_string(), "1");
        assert_eq!(cx.attribute_count(element), 1);
        let name = cx.attribute_at(element, 0).unwrap().name;
        assert_eq!(dom::names::get(name.prefix).to_string(), "y");
        // By its name as it is now: the element's attribute, and its `Attr`.
        assert_eq!(
            cx.get_attribute(element, "y:href").unwrap().to_string(),
            "2"
        );
        assert!(cx.get_attribute(element, "x:href").is_none());
        assert!(Gc::ptr_eq(
            cx.attr_node_ns(element, Some(XLINK), "href").unwrap(),
            new
        ));
        cx.set_attribute_ns(element, named("z"), "3");
        assert_eq!(cx.attr_value_string(new).to_string(), "3");
        assert_eq!(prefix(new), "y");
    });
}
