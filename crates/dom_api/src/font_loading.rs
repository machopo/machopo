//! CSS Font Loading Level 3 engine-independent API operations (`FontFace`,
//! `FontFaceSet`, `FontFaceSetLoadEvent`, and `Document.fonts`; Blink's
//! `core/css/font_face.cc`, `font_face_set_document.cc`, and
//! `font_face_set_load_event.cc`).

use std::sync::Arc;

use dom::{
    CssRule, Dom, DomString, Event, EventFlags, EventTargetImpl, FontFace, FontFaceAddOutcome,
    FontFaceDescriptorsInput, FontFaceLoadStatus, FontFaceSourceInput, NodeRef, NodeRoot,
    TargetRef, TargetRoot, Window, names,
};
use elise::{Gc, Persistent};

use crate::exception::ExceptionName;
use crate::interfaces::{FontFaceDescriptors, FontFaceSetLoadEventInit};
use crate::layout::{FontLoadingUpdates, FontMatchQuery};
use crate::typed::{FontFaceSourceValue, OpFront, ScriptHost};
use crate::{ApiCx, ApiError, dispatch};

fn document_url_context<'gc>(
    cx: &ApiCx<'_, 'gc>,
    document: NodeRef<'gc>,
) -> Option<css::UrlContext> {
    let href = cx.document_url(document)?;
    let base = cx.document_base_url(document)?;
    Some(css::UrlContext::new(base, &href.to_str()))
}

fn ensure_synced<'gc>(cx: &ApiCx<'_, 'gc>, set: Gc<'gc, EventTargetImpl>, flush_layout: bool) {
    let document = cx.font_face_set_document(set);
    let doc_id = cx.node_id(document);
    let already_synced = cx.font_face_set_is_synced(set);
    let synced = cx.lend_document_layout(doc_id, |layout| {
        layout.font_loading()?;
        if flush_layout {
            layout.update_style_and_layout_for_selected(cx);
        } else {
            layout.update_style(cx);
        }
        let host = layout.font_loading()?;
        let entries = (!already_synced || host.has_css_rules_update(doc_id))
            .then(|| host.sync_css_connected(doc_id));
        let loading = if flush_layout {
            host.take_loading_status_changes(doc_id)
        } else {
            Vec::new()
        };
        Some((entries, loading))
    });
    if let Some(Some((entries, loading))) = synced {
        if let Some(entries) = entries {
            let _ = cx.sync_css_connected_font_faces(set, &entries);
        }
        for change in loading {
            let _ = cx.apply_font_face_status_change(
                document,
                change.runtime_id,
                change.status,
                change.rejection,
            );
        }
    }
}

fn start_face_load<'gc>(
    cx: &ApiCx<'_, 'gc>,
    face: Gc<'gc, FontFace>,
    calling_set: Option<Gc<'gc, EventTargetImpl>>,
) {
    if cx.font_face_status(face) != FontFaceLoadStatus::Unloaded {
        return;
    }
    let owner_doc = cx.font_face_document(face);
    let owner_doc_id = cx.node_id(owner_doc);
    let runtime_id = cx.font_face_runtime_id(face);
    if runtime_id == 0 {
        let _ = cx.begin_font_face_load(face);
        return;
    }
    let outcome = cx
        .lend_document_layout(owner_doc_id, |layout| {
            layout
                .font_loading()
                .map(|host| host.load_face(cx, owner_doc_id, runtime_id))
        })
        .flatten();
    let Some((new_status, rejection)) = outcome else {
        let _ = cx.begin_font_face_load(face);
        return;
    };
    cx.set_font_face_status(face, new_status, rejection);
    match new_status {
        FontFaceLoadStatus::Loading => {
            cx.add_active_loading_font_face(owner_doc, face);
        }
        FontFaceLoadStatus::Loaded | FontFaceLoadStatus::Error | FontFaceLoadStatus::Unloaded => {
            cx.remove_active_loading_font_face(owner_doc, face);
        }
    }
    let notify_set = |set: Gc<'gc, EventTargetImpl>| {
        if !cx.font_face_set_has(set, face) {
            return;
        }
        match new_status {
            FontFaceLoadStatus::Loading => {
                let _ = cx.note_font_face_started_loading(set, face);
            }
            FontFaceLoadStatus::Loaded => {
                let _ = cx.note_font_face_started_loading(set, face);
                cx.note_font_face_settled(set, face, true);
            }
            FontFaceLoadStatus::Error => {
                let _ = cx.note_font_face_started_loading(set, face);
                cx.note_font_face_settled(set, face, false);
            }
            FontFaceLoadStatus::Unloaded => {}
        }
    };
    let owner_set = cx.existing_document_font_face_set(owner_doc);
    if let Some(set) = owner_set {
        notify_set(set);
    }
    if let Some(set) = calling_set
        && owner_set.is_none_or(|owner| !Gc::ptr_eq(owner, set))
    {
        notify_set(set);
    }
}

/// Synchronizes a `CSSFontFaceRule` mutation made through CSSOM into the
/// matching CSS-connected `dom::FontFace` (when `src` stayed unchanged and the
/// rule remains valid) and updates the renderer store in place.
pub(crate) fn notify_css_font_face_rule_edited<'gc>(
    cx: &ApiCx<'_, 'gc>,
    rule: Gc<'gc, CssRule>,
    old: &Arc<css::FontFaceRule>,
    new: &Arc<css::FontFaceRule>,
) {
    if Arc::ptr_eq(old, new) || !new.is_valid() || old.src != new.src {
        return;
    }
    let Some(document) = cx.css_rule_document(rule) else {
        return;
    };
    let Some(set) = cx.existing_document_font_face_set(document) else {
        return;
    };
    let Some(runtime_id) = cx.replace_connected_font_face_rule(set, old, new) else {
        return;
    };
    if runtime_id == 0 {
        return;
    }
    let doc_id = cx.node_id(document);
    let updated = Arc::clone(new);
    cx.lend_document_layout(doc_id, |layout| {
        if let Some(host) = layout.font_loading() {
            host.update_face_descriptors(doc_id, runtime_id, updated);
        }
    });
}

/// Applies batched renderer `WebFontStore` updates to active documents and
/// returns `(document, face)` pairs for faces in a settled state whose cached
/// `loaded` promise should be resolved or rejected in JS.
pub fn apply_font_loading_updates(
    dom: &mut Dom,
    updates: FontLoadingUpdates,
) -> Vec<(NodeRoot, Persistent<FontFace>)> {
    if updates.is_empty() {
        return Vec::new();
    }
    let mut to_settle = Vec::new();
    dom.mutate(|cx| {
        for (doc_id, entries) in updates.rules_synced {
            let Some(doc) = cx.node_by_id(doc_id) else {
                continue;
            };
            let Some(set) = cx.existing_document_font_face_set(doc) else {
                continue;
            };
            if !cx.font_face_set_is_synced(set) {
                continue;
            }
            let doc_root = Persistent::new(cx.gc, doc);
            for face in cx.sync_css_connected_font_faces(set, &entries) {
                to_settle.push((doc_root.clone(), Persistent::new(cx.gc, face)));
            }
        }
        let mut transitioned = std::collections::HashMap::new();
        for change in updates.status_changes {
            let Some(doc) = cx.node_by_id(change.document) else {
                continue;
            };
            let Some(set) = cx.existing_document_font_face_set(doc) else {
                continue;
            };
            let Some(face) = cx.find_font_face_by_runtime_id(set, change.runtime_id) else {
                continue;
            };
            let previous = cx.font_face_status(face);
            let is_owner = Gc::ptr_eq(cx.font_face_document(face), doc);
            let mut face_to_settle = cx.apply_font_face_status_change(
                doc,
                change.runtime_id,
                change.status,
                change.rejection,
            );
            if previous != change.status {
                transitioned.entry(change.runtime_id).or_insert(previous);
            } else if !is_owner
                && let Some(&origin_prev) = transitioned.get(&change.runtime_id)
                && cx.font_face_set_has(set, face)
            {
                match change.status {
                    FontFaceLoadStatus::Loading => {
                        cx.note_font_face_started_loading(set, face);
                    }
                    FontFaceLoadStatus::Loaded => {
                        if origin_prev == FontFaceLoadStatus::Unloaded {
                            cx.note_font_face_started_loading(set, face);
                        }
                        cx.note_font_face_settled(set, face, true);
                    }
                    FontFaceLoadStatus::Error => {
                        if origin_prev == FontFaceLoadStatus::Unloaded {
                            cx.note_font_face_started_loading(set, face);
                        }
                        cx.note_font_face_settled(set, face, false);
                    }
                    FontFaceLoadStatus::Unloaded => {}
                }
            }
            // If `ensure_synced` already copied the new status onto `dom::FontFace`,
            // still return the face on its owning document when settled so any
            // pending JS `loaded` promise resolver is flushed promptly.
            if face_to_settle.is_none()
                && is_owner
                && matches!(
                    change.status,
                    FontFaceLoadStatus::Loaded | FontFaceLoadStatus::Error
                )
            {
                face_to_settle = Some(face);
            }
            if let Some(face) = face_to_settle {
                to_settle.push((Persistent::new(cx.gc, doc), Persistent::new(cx.gc, face)));
            }
        }
    });
    to_settle
}

fn fire_font_load_event<H: ScriptHost>(
    host: &mut H,
    set: &Persistent<EventTargetImpl>,
    event_type: names::NameId,
    faces: &[Persistent<FontFace>],
) {
    let event = host.mutate(|cx| {
        let target_ref = TargetRef::EventTarget(set.get(cx.gc));
        let face_refs: Vec<Gc<'_, FontFace>> = faces.iter().map(|f| f.get(cx.gc)).collect();
        let event = cx.create_event(
            event_type,
            EventFlags {
                bubbles: false,
                cancelable: false,
                composed: false,
                trusted: true,
            },
            cx.target_context(target_ref),
        );
        cx.set_font_face_set_load_event_data(event, &face_refs);
        Persistent::new(cx.gc, event)
    });
    dispatch(host, &TargetRoot::EventTarget(set.clone()), &event);
}

/// Runs the coalesced `ElementTaskKind::FontLoading` task (Blink's
/// `FontFaceSet::HandlePendingEventsAndPromises`): dispatches `loading`, then
/// if no attached face is still loading switches `status` to `"loaded"`, fires
/// `loadingdone` (and `loadingerror` when non-empty), and resolves `ready`.
pub(crate) fn run_font_face_set_task<H: ScriptHost>(
    host: &mut H,
    set: &Persistent<EventTargetImpl>,
) {
    let loading = host.mutate(|cx| {
        cx.take_font_face_set_loading_batch(set.get(cx.gc))
            .map(|faces| {
                faces
                    .into_iter()
                    .map(|face| Persistent::new(cx.gc, face))
                    .collect::<Vec<_>>()
            })
    });
    if let Some(faces) = loading {
        fire_font_load_event(host, set, names::event::LOADING, &faces);
    }
    let done = host.mutate(|cx| {
        cx.take_font_face_set_done_batch(set.get(cx.gc))
            .map(|batch| {
                (
                    batch
                        .loaded
                        .into_iter()
                        .map(|face| Persistent::new(cx.gc, face))
                        .collect::<Vec<_>>(),
                    batch
                        .failed
                        .into_iter()
                        .map(|face| Persistent::new(cx.gc, face))
                        .collect::<Vec<_>>(),
                )
            })
    });
    if let Some((loaded, failed)) = done {
        fire_font_load_event(host, set, names::event::LOADINGDONE, &loaded);
        if !failed.is_empty() {
            fire_font_load_event(host, set, names::event::LOADINGERROR, &failed);
        }
        host.settle_font_face_set_ready(set);
    }
}

/// `document.fonts` (`[SameObject]`, lazily allocated).
pub(crate) fn document_fonts<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
) -> Result<Gc<'gc, EventTargetImpl>, ApiError> {
    let set = cx.document_font_face_set(this);
    ensure_synced(cx, set, false);
    Ok(set)
}

/// `new FontFace(family, source, descriptors?)`.
pub(crate) fn construct_font_face<'gc>(
    cx: &ApiCx<'_, 'gc>,
    window: Option<Gc<'gc, Window>>,
    family: &str,
    source: FontFaceSourceValue,
    descriptors: &FontFaceDescriptors,
) -> Result<Gc<'gc, FontFace>, ApiError> {
    let window = window.ok_or_else(|| ApiError::type_error("Illegal constructor"))?;
    let document = cx.window_document(window);
    let source_input = match source {
        FontFaceSourceValue::Text(ref text) => FontFaceSourceInput::CssString(text),
        FontFaceSourceValue::Buffer(bytes) => FontFaceSourceInput::Binary(bytes),
    };
    let descriptor_input = FontFaceDescriptorsInput {
        style: &descriptors.style,
        weight: &descriptors.weight,
        stretch: &descriptors.stretch,
        unicode_range: &descriptors.unicodeRange,
        display: &descriptors.display,
    };
    let face = cx.create_font_face(document, family, source_input, descriptor_input, || {
        document_url_context(cx, document)
    });
    if cx.font_face_status(face) != FontFaceLoadStatus::Error {
        let doc_id = cx.node_id(document);
        let runtime_id = cx
            .lend_document_layout(doc_id, |layout| {
                let host = layout.font_loading()?;
                let binary = cx.take_font_face_pending_binary(face);
                Some(host.register_script_face(doc_id, cx.font_face_rule(face), binary))
            })
            .flatten();
        if let Some(runtime_id) = runtime_id {
            cx.set_font_face_runtime_id(face, runtime_id);
            if cx.font_face_status(face) == FontFaceLoadStatus::Loading {
                cx.add_active_loading_font_face(document, face);
            }
        }
    }
    Ok(face)
}

fn get_descriptor<'gc>(cx: &ApiCx<'_, 'gc>, this: Gc<'gc, FontFace>, name: &str) -> DomString {
    DomString::new(&cx.font_face_descriptor(this, name))
}

fn set_descriptor<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, FontFace>,
    name: &str,
    value: &str,
) -> Result<(), ApiError> {
    let Some(changed) = cx.set_font_face_descriptor(this, name, value) else {
        return Err(ApiError::dom(ExceptionName::Syntax));
    };
    if !changed {
        return Ok(());
    }
    let owner_doc = cx.font_face_document(this);
    let new_rule = Arc::new(cx.font_face_rule(this));
    if cx.font_face_is_css_connected(this)
        && let Some(old_rule) = cx.font_face_connected_rule(this)
    {
        let _ = cx.replace_document_font_face_rule(owner_doc, &old_rule, &new_rule);
        cx.set_font_face_connected_rule(this, Some(Arc::clone(&new_rule)));
    }
    let runtime_id = cx.font_face_runtime_id(this);
    if runtime_id != 0 {
        let doc_id = cx.node_id(owner_doc);
        cx.lend_document_layout(doc_id, |layout| {
            if let Some(host) = layout.font_loading() {
                host.update_face_descriptors(doc_id, runtime_id, new_rule);
            }
        });
    }
    Ok(())
}

pub(crate) fn family<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, FontFace>,
) -> Result<DomString, ApiError> {
    Ok(get_descriptor(cx, this, "font-family"))
}

pub(crate) fn set_family<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, FontFace>,
    value: &str,
) -> Result<(), ApiError> {
    set_descriptor(cx, this, "font-family", value)
}

pub(crate) fn style<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, FontFace>,
) -> Result<DomString, ApiError> {
    Ok(get_descriptor(cx, this, "font-style"))
}

pub(crate) fn set_style<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, FontFace>,
    value: &str,
) -> Result<(), ApiError> {
    set_descriptor(cx, this, "font-style", value)
}

pub(crate) fn weight<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, FontFace>,
) -> Result<DomString, ApiError> {
    Ok(get_descriptor(cx, this, "font-weight"))
}

pub(crate) fn set_weight<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, FontFace>,
    value: &str,
) -> Result<(), ApiError> {
    set_descriptor(cx, this, "font-weight", value)
}

pub(crate) fn stretch<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, FontFace>,
) -> Result<DomString, ApiError> {
    Ok(get_descriptor(cx, this, "font-stretch"))
}

pub(crate) fn set_stretch<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, FontFace>,
    value: &str,
) -> Result<(), ApiError> {
    set_descriptor(cx, this, "font-stretch", value)
}

pub(crate) fn unicode_range<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, FontFace>,
) -> Result<DomString, ApiError> {
    Ok(get_descriptor(cx, this, "unicode-range"))
}

pub(crate) fn set_unicode_range<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, FontFace>,
    value: &str,
) -> Result<(), ApiError> {
    set_descriptor(cx, this, "unicode-range", value)
}

pub(crate) fn display<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, FontFace>,
) -> Result<DomString, ApiError> {
    Ok(get_descriptor(cx, this, "font-display"))
}

pub(crate) fn set_display<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, FontFace>,
    value: &str,
) -> Result<(), ApiError> {
    set_descriptor(cx, this, "font-display", value)
}

pub(crate) fn status<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, FontFace>,
) -> Result<DomString, ApiError> {
    Ok(DomString::new(cx.font_face_status(this).as_str()))
}

pub(crate) fn loaded<'gc>(
    _cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, FontFace>,
) -> Result<Gc<'gc, FontFace>, ApiError> {
    Ok(this)
}

/// `FontFace.prototype.load()`: starts loading when `unloaded` and returns the
/// face's cached `[SameObject]` `loaded` promise.
pub(crate) fn load<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, FontFace>,
) -> Result<Gc<'gc, FontFace>, ApiError> {
    start_face_load(cx, this, None);
    Ok(this)
}

pub(crate) fn set_size<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<u32, ApiError> {
    ensure_synced(cx, this, false);
    Ok(cx.font_face_set_size(this))
}

pub(crate) fn set_has<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
    font: Gc<'gc, FontFace>,
) -> Result<bool, ApiError> {
    ensure_synced(cx, this, false);
    Ok(cx.font_face_set_has(this, font))
}

/// Live `#[setlike]` lookup at `index` (CSS-connected entries first, then
/// script-added entries in insertion order).
pub(crate) fn set_item<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
    index: u32,
) -> Result<Option<Gc<'gc, FontFace>>, ApiError> {
    ensure_synced(cx, this, false);
    Ok(cx.font_face_set_item(this, index))
}

pub(crate) fn set_add<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
    font: Gc<'gc, FontFace>,
) -> Result<Gc<'gc, EventTargetImpl>, ApiError> {
    ensure_synced(cx, this, false);
    match cx.font_face_set_add(this, font) {
        FontFaceAddOutcome::Added(_) => {
            let runtime_id = cx.font_face_runtime_id(font);
            if runtime_id != 0 {
                let doc_id = cx.node_id(cx.font_face_set_document(this));
                let owner_doc_id = cx.node_id(cx.font_face_document(font));
                cx.lend_document_layout(doc_id, |layout| {
                    if let Some(host) = layout.font_loading() {
                        host.attach_script_face(doc_id, owner_doc_id, runtime_id);
                    }
                });
            }
            Ok(this)
        }
        FontFaceAddOutcome::AlreadyPresent => Ok(this),
        FontFaceAddOutcome::CrossDocumentCssConnected => {
            Err(ApiError::dom(ExceptionName::InvalidModification))
        }
    }
}

pub(crate) fn set_delete<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
    font: Gc<'gc, FontFace>,
) -> Result<bool, ApiError> {
    ensure_synced(cx, this, false);
    let (removed, _) = cx.font_face_set_delete(this, font);
    if removed {
        let runtime_id = cx.font_face_runtime_id(font);
        if runtime_id != 0 {
            let doc_id = cx.node_id(cx.font_face_set_document(this));
            cx.lend_document_layout(doc_id, |layout| {
                if let Some(host) = layout.font_loading() {
                    host.detach_script_face(doc_id, runtime_id);
                }
            });
        }
    }
    Ok(removed)
}

pub(crate) fn set_clear<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<(), ApiError> {
    ensure_synced(cx, this, false);
    let _ = cx.font_face_set_clear(this);
    let doc_id = cx.node_id(cx.font_face_set_document(this));
    cx.lend_document_layout(doc_id, |layout| {
        if let Some(host) = layout.font_loading() {
            host.clear_script_faces(doc_id);
        }
    });
    Ok(())
}

pub(crate) fn set_status<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<DomString, ApiError> {
    ensure_synced(cx, this, false);
    Ok(DomString::new(cx.font_face_set_status(this).as_str()))
}

pub(crate) fn set_ready<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<Gc<'gc, EventTargetImpl>, ApiError> {
    ensure_synced(cx, this, true);
    Ok(this)
}

fn find_matching_font_faces<'gc>(
    cx: &ApiCx<'_, 'gc>,
    set: Gc<'gc, EventTargetImpl>,
    font_shorthand: &str,
    text: &str,
) -> Result<Vec<Gc<'gc, FontFace>>, ApiError> {
    let document = cx.font_face_set_document(set);
    let Some(parsed) = cx.parse_canvas_font(document, font_shorthand) else {
        return Err(ApiError::dom(ExceptionName::Syntax));
    };
    ensure_synced(cx, set, false);
    let doc_id = cx.node_id(document);
    let root = std::iter::successors(cx.first_child(document), |&node| cx.next_sibling(node))
        .find(|&node| cx.kind(node) == dom::NodeKind::Element);
    let matched_ids = cx
        .lend_document_layout(doc_id, |layout| {
            let root_style = root.and_then(|node| layout.computed_style(cx, node));
            let host = layout.font_loading()?;
            let parent = root_style
                .as_deref()
                .cloned()
                .unwrap_or_else(css::canvas_font_parent);
            let root_size = root_style.map_or(
                computed_style::ComputedStyle::initial().font.size,
                |style| style.font.size,
            );
            let computed = parsed.compute(&parent, root_size);
            let families: Vec<&str> = computed
                .family
                .iter()
                .filter_map(|family| match family {
                    computed_style::FontFamily::Named(name) => Some(name.as_ref()),
                    computed_style::FontFamily::Generic(_) => None,
                })
                .collect();
            Some(host.match_attached_faces(
                doc_id,
                FontMatchQuery {
                    families: &families,
                    weight: computed.weight,
                    style: computed.style,
                    stretch: computed.stretch,
                    text,
                },
            ))
        })
        .flatten()
        .unwrap_or_default();
    let mut faces = Vec::with_capacity(matched_ids.len());
    for id in matched_ids {
        if let Some(face) = cx.find_font_face_by_runtime_id(set, id) {
            faces.push(face);
        }
    }
    Ok(faces)
}

/// `FontFaceSet.prototype.load(font, text = " ")` (CSS Font Loading 3 § 4.3).
pub(crate) fn set_load<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
    font: &str,
    text: Option<&str>,
) -> Result<Vec<Gc<'gc, FontFace>>, ApiError> {
    let faces = find_matching_font_faces(cx, this, font, text.unwrap_or(" "))?;
    for &face in &faces {
        start_face_load(cx, face, Some(this));
    }
    Ok(faces)
}

/// `FontFaceSet.prototype.check(font, text = " ")` (CSS Font Loading 3 § 4.3).
pub(crate) fn set_check<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
    font: &str,
    text: Option<&str>,
) -> Result<bool, ApiError> {
    let faces = find_matching_font_faces(cx, this, font, text.unwrap_or(" "))?;
    Ok(faces
        .into_iter()
        .all(|face| cx.font_face_status(face) == FontFaceLoadStatus::Loaded))
}

/// `new FontFaceSetLoadEvent(type, eventInitDict?)`.
pub(crate) fn construct_event<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    event_type: &str,
    init: &FontFaceSetLoadEventInit<O::Node>,
) -> Result<Gc<'gc, Event>, ApiError> {
    let faces: Vec<Gc<'gc, FontFace>> = match init.fontfaces {
        Some(ref list) => list
            .0
            .iter()
            .map(|handle| op.object::<FontFace>(cx, handle))
            .collect(),
        None => Vec::new(),
    };
    let event = cx.create_event(
        names::intern(event_type),
        EventFlags {
            bubbles: init.bubbles,
            cancelable: init.cancelable,
            composed: init.composed,
            trusted: false,
        },
        op.current_context(cx),
    );
    cx.set_font_face_set_load_event_data(event, &faces);
    Ok(event)
}

/// `FontFaceSetLoadEvent.prototype.fontfaces`.
pub(crate) fn event_fontfaces<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Event>,
) -> Result<Vec<Gc<'gc, FontFace>>, ApiError> {
    cx.font_face_set_load_event_faces(this)
        .ok_or_else(|| ApiError::type_error("Illegal invocation"))
}
