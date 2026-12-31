//! `dom`'s integration tests, one binary.

#![allow(
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    reason = "tests"
)]

mod attribute_list;
mod attributes;
mod bloom;
mod collection;
mod csp;
mod custom_elements;
mod details;
mod directionality;
mod editing;
mod encoding;
mod events;
mod frame_tree;
mod frames;
mod gauge;
mod gc;
mod ids;
mod images;
mod imports;
mod initiators;
mod intersection;
mod kinds;
mod language;
mod link_sheets;
mod loaded_sheets;
mod media;
mod media_controls;
mod media_source;
mod message_ports;
mod mutation;
mod names;
mod new_fragment;
mod page;
mod probes;
mod resize;
mod run;
mod scripts;
mod shadow;
mod sheets;
mod slot;
mod storage;
mod strings;
mod style;
mod svg_use;
mod tasks;
mod text;
mod tree;
mod ua_shadow;
mod unwanted_loads;
mod validity;
mod window;
mod worker;
mod worker_global;

use dom::{Cx, NodeRef};

/// More children than any test makes: walking past it means the links
/// loop (a broken tree), which must fail, not grow without end.
const MAX_CHILDREN: usize = 10_000;

/// The children of `node`, as their names (`#text` for a text).
pub fn children<'gc>(cx: &Cx<'_, 'gc>, node: NodeRef<'gc>) -> Vec<String> {
    let mut names = Vec::new();
    let mut child = cx.first_child(node);
    while let Some(node) = child {
        assert!(names.len() < MAX_CHILDREN, "the siblings' links loop");
        names.push(cx.node_name(node).to_string());
        child = cx.next_sibling(node);
    }
    names
}

/// The children of `node`, walked back from its last: the same as
/// `children`, if the links agree.
pub fn children_backwards<'gc>(cx: &Cx<'_, 'gc>, node: NodeRef<'gc>) -> Vec<String> {
    let mut names = Vec::new();
    let mut child = cx.last_child(node);
    while let Some(node) = child {
        assert!(names.len() < MAX_CHILDREN, "the siblings' back links loop");
        names.push(cx.node_name(node).to_string());
        child = cx.previous_sibling(node);
    }
    names.reverse();
    names
}

/// Has pages told that the user reads `language`, as they begin.
fn user_reads(dom: &mut dom::Dom, language: &str) {
    let languages = dom::AcceptLanguages::of([language.parse().unwrap()]);
    dom.set_accept_languages(languages);
}

/// The English words in `text`, which is said in another language: a word the
/// browser puts into a page without asking `l10n` for it.
fn english_in(text: &str) -> Vec<&str> {
    let words = text.split(|c: char| !c.is_ascii_alphabetic());
    words.filter(|word| !word.is_empty()).collect()
}
