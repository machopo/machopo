//! A listed element's form owner and a form's elements
//! (https://html.spec.whatwg.org/#form-owner): `form` of the listed
//! elements, a form's `elements`, `length`, indexed and named getters, and
//! `HTMLFormControlsCollection`'s `namedItem` (`dom`'s `form`: the
//! owner is reset in the DOM's operations, a form keeps its elements); a
//! fieldset's `elements` and `type`, a legend's `form`, a label's `control` and `form`
//! and a labelable element's `labels`; an input's `type`, `value`,
//! `checked` and `indeterminate`, a button's `type`, a form's `reset()`,
//! `RadioNodeList`'s `value`.

use dom::{
    Event, EventFlags, FormItem, FormPostData, HtmlCollection, InputKind, NodeKind, NodeList,
    NodeRef, NodeRoot, PlannedFormNavigation, PlannedFormTarget, TargetRoot, names,
};
use elise::{Gc, Persistent};
use encoding_rs::Encoding;
use protocol::sandbox::SandboxFlags;
use url::Url;

use crate::interfaces::SubmitEventInit;
use crate::typed::{OpFront, ScriptHost};
use crate::{ApiCx, ApiError, DomException, DomStr, ExceptionName, dispatch};

/// A listed element's `form`: its form owner.
pub(crate) fn form<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
) -> Result<Option<NodeRef<'gc>>, ApiError> {
    Ok(cx.form_owner(this))
}

/// `document.forms`: the same each time.
pub(crate) fn document_forms<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
) -> Result<Gc<'gc, HtmlCollection>, ApiError> {
    Ok(cx.document_forms(this))
}

/// A form's `elements`: the same each time.
pub(crate) fn elements<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
) -> Result<Gc<'gc, HtmlCollection>, ApiError> {
    Ok(cx.form_elements(this))
}

/// A form's `length`: its `elements`' (WebIDL `unsigned long`).
pub(crate) fn length<'gc>(cx: &ApiCx<'_, 'gc>, this: NodeRef<'gc>) -> Result<u32, ApiError> {
    Ok(cx.collection_length(cx.form_elements(this)))
}

/// `form[index]`: its `elements`' at `index`, null past the last.
pub(crate) fn item<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
    index: u32,
) -> Result<Option<NodeRef<'gc>>, ApiError> {
    Ok(cx.collection_item(cx.form_elements(this), index))
}

/// `form[name]`: its elements named so, or the one its past names map
/// keeps.
pub(crate) fn named_item<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
    name: &str,
) -> Result<Option<FormItem<'gc>>, ApiError> {
    Ok(cx.form_named_item(this, name))
}

/// `elements.namedItem(name)` (and `elements[name]`): the one element
/// whose `id` or `name` it is, a `RadioNodeList` of several, or null.
pub(crate) fn controls_named_item<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, HtmlCollection>,
    name: &str,
) -> Result<Option<FormItem<'gc>>, ApiError> {
    Ok(cx.form_controls_named_item(this, name))
}

/// A fieldset's `elements`: the same each time.
pub(crate) fn fieldset_elements<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
) -> Result<Gc<'gc, HtmlCollection>, ApiError> {
    Ok(cx.fieldset_elements(this))
}

/// A fieldset's `type`: `"fieldset"`.
pub(crate) fn fieldset_type<'gc>(
    _: &ApiCx<'_, 'gc>,
    _: NodeRef<'gc>,
) -> Result<DomStr<'gc>, ApiError> {
    Ok(DomStr::Name(dom::names::local::FIELDSET))
}

/// A legend's `form`: its fieldset's form owner.
pub(crate) fn legend_form<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
) -> Result<Option<NodeRef<'gc>>, ApiError> {
    Ok(cx.legend_form(this))
}

/// A label's `control`: its labeled control.
pub(crate) fn control<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
) -> Result<Option<NodeRef<'gc>>, ApiError> {
    Ok(cx.label_control(this))
}

/// A label's `form`: its labeled control's form owner.
pub(crate) fn label_form<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
) -> Result<Option<NodeRef<'gc>>, ApiError> {
    Ok(cx.label_form(this))
}

/// `labels` of an element always labelable (not an `<input>`): the same
/// each time.
pub(crate) fn labels<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
) -> Result<Gc<'gc, NodeList>, ApiError> {
    Ok(cx
        .labels(this)
        .expect("an element labelable whatever its attributes"))
}

/// An `<input>`'s `labels`: null for a hidden one, which isn't labelable.
pub(crate) fn input_labels<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
) -> Result<Option<Gc<'gc, NodeList>>, ApiError> {
    Ok(cx.labels(this))
}

/// An input's `type`: its type's keyword (HTML's limited to only known
/// values, `text` for none).
pub(crate) fn input_type<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
) -> Result<DomStr<'gc>, ApiError> {
    let kind = cx.input_kind(this).expect("an input has its type");
    Ok(DomStr::Name(dom::names::intern(kind.keyword())))
}

/// An input's `checked`: its checkedness.
pub(crate) fn checked<'gc>(cx: &ApiCx<'_, 'gc>, this: NodeRef<'gc>) -> Result<bool, ApiError> {
    Ok(cx.checkedness(this))
}

/// Setting `checked`: the checkedness, dirty now (a radio button checked
/// unchecks its group).
pub(crate) fn set_checked<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
    checked: bool,
) -> Result<(), ApiError> {
    cx.set_checked(this, checked);
    Ok(())
}

pub(crate) fn indeterminate<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
) -> Result<bool, ApiError> {
    Ok(cx.indeterminate(this))
}

pub(crate) fn set_indeterminate<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
    indeterminate: bool,
) -> Result<(), ApiError> {
    cx.set_indeterminate(this, indeterminate);
    Ok(())
}

/// An input's `value`, by its value mode.
pub(crate) fn input_value<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
) -> Result<DomStr<'gc>, ApiError> {
    Ok(DomStr::Owned(cx.input_value(this)))
}

/// Setting an input's `value`: a file input's to anything but the empty
/// string is an `InvalidStateError`.
pub(crate) fn set_input_value<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
    value: &str,
) -> Result<(), ApiError> {
    cx.set_input_value(this, value)
        .map_err(|()| ApiError::dom(ExceptionName::InvalidState))
}

/// A button's `type` (HTML's limited to only known values, a submit
/// button's for none or another).
pub(crate) fn button_type<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
) -> Result<DomStr<'gc>, ApiError> {
    Ok(DomStr::Name(dom::names::intern(cx.button_type(this))))
}

/// `RadioNodeList`'s `value`.
pub(crate) fn radio_value<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, NodeList>,
) -> Result<DomStr<'gc>, ApiError> {
    Ok(DomStr::Owned(cx.radio_list_value(this)))
}

pub(crate) fn set_radio_value<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, NodeList>,
    value: &str,
) -> Result<(), ApiError> {
    cx.set_radio_list_value(this, value);
    Ok(())
}

/// A form's `reset()`: unless it is resetting already, it is reset.
pub(crate) fn reset<H: ScriptHost>(host: &mut H, this: NodeRoot) -> Result<(), ApiError> {
    if host.read(|cx| cx.form_locked_for_reset(this.get(cx.gc))) {
        return Ok(());
    }
    host.mutate(|cx| cx.set_form_locked_for_reset(this.get(cx.gc), true));
    reset_form(host, &this);
    host.mutate(|cx| cx.set_form_locked_for_reset(this.get(cx.gc), false));
    Ok(())
}

/// HTML's reset of `form`: its `reset` event (trusted, bubbling,
/// cancelable), and if no listener canceled it, its controls reset.
pub(crate) fn reset_form<H: ScriptHost>(host: &mut H, form: &NodeRoot) {
    let target = TargetRoot::Node(form.clone());
    let event = host.mutate(|cx| {
        let window = cx.target_window(target.get(cx.gc));
        let flags = EventFlags {
            bubbles: true,
            cancelable: true,
            composed: false,
            trusted: true,
        };
        Persistent::new(
            cx.gc,
            cx.create_event(
                dom::names::event::RESET,
                flags,
                window.map(|window| cx.window_context(window)),
            ),
        )
    });
    if dispatch(host, &target, &event) {
        host.mutate(|cx| cx.reset_form_controls(form.get(cx.gc)));
    }
}

/// A form's `method` and `formMethod`'s keywords.
const METHODS: &[&str] = &["get", "post", "dialog"];
/// `enctype`'s and `formEnctype`'s.
const ENCTYPES: &[&str] = &[
    "application/x-www-form-urlencoded",
    "multipart/form-data",
    "text/plain",
];
const ON_OFF: &[&str] = &["on", "off"];

macro_rules! enumerated {
    ($get:ident, $local:ident, $keywords:expr, $missing:expr, $invalid:expr) => {
        pub(crate) fn $get<'gc>(
            cx: &ApiCx<'_, 'gc>,
            this: NodeRef<'gc>,
        ) -> Result<DomStr<'gc>, ApiError> {
            Ok(crate::reflect::enumerated(
                cx,
                this,
                dom::names::local::$local,
                $keywords,
                $missing,
                $invalid,
            ))
        }
    };
}

enumerated!(method, METHOD, METHODS, Some("get"), "get");
// `enctype` and `encoding` both.
enumerated!(enctype, ENCTYPE, ENCTYPES, Some(ENCTYPES[0]), ENCTYPES[0]);
enumerated!(form_autocomplete, AUTOCOMPLETE, ON_OFF, Some("on"), "on");
// A submitter's overrides have no missing value default: the form's
// applies.
enumerated!(form_method, FORMMETHOD, METHODS, None, "get");
enumerated!(form_enctype, FORMENCTYPE, ENCTYPES, None, ENCTYPES[0]);

/// `valueAsNumber`: a number's or a range's value as a number, `NaN` for
/// none or for a type it doesn't apply to.
pub(crate) fn value_as_number<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
) -> Result<f64, ApiError> {
    Ok(cx.input_value_as_number(this))
}

/// Setting `valueAsNumber`: an infinite number is a `TypeError`; a type it
/// doesn't apply to an `InvalidStateError`; `NaN` empties the value (a
/// range's is then its default); another number is the value.
pub(crate) fn set_value_as_number<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
    value: f64,
) -> Result<(), ApiError> {
    if value.is_infinite() {
        return Err(ApiError::type_error("The value provided is infinite."));
    }
    if !cx.steps(this) {
        return Err(ApiError::Dom(crate::exception::DomException {
            name: ExceptionName::InvalidState,
            message: "This input element does not support Number values.".to_owned(),
        }));
    }
    let value = if value.is_nan() {
        String::new()
    } else {
        dom::number_to_string(value)
    };
    set_input_value(cx, this, &value)
}

/// `stepUp(n)` and `stepDown(n)` (HTML's, as Blink's `InputType::StepUp`):
/// from the value, 0 for none, `count` steps; an `InvalidStateError` for a
/// type the steps don't apply to, or with no allowed value step.
fn step<'gc>(cx: &ApiCx<'_, 'gc>, this: NodeRef<'gc>, count: f64) -> Result<(), ApiError> {
    let error = |message: &str| {
        ApiError::Dom(crate::exception::DomException {
            name: ExceptionName::InvalidState,
            message: message.to_owned(),
        })
    };
    match cx.step_for_script(this, count) {
        Ok(Some(value)) => set_input_value(cx, this, &value),
        Ok(None) => Ok(()),
        Err(dom::StepError::NotSteppable) => Err(error("This form element is not steppable.")),
        Err(dom::StepError::NoAllowedStep) => Err(error(
            "This form element does not have an allowed value step.",
        )),
    }
}

pub(crate) fn step_up<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
    n: i32,
) -> Result<(), ApiError> {
    step(cx, this, f64::from(n))
}

pub(crate) fn step_down<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
    n: i32,
) -> Result<(), ApiError> {
    step(cx, this, -f64::from(n))
}

/// `new SubmitEvent(type, eventInitDict?)`
/// (https://html.spec.whatwg.org/#the-submitevent-interface).
pub(crate) fn construct_submit_event<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    event_type: &str,
    init: &SubmitEventInit<O::Node>,
) -> Result<Gc<'gc, Event>, ApiError> {
    let submitter = match init.submitter {
        Some(ref handle) => {
            let node = op.object::<dom::Node>(cx, &handle.0);
            let is_html = cx.kind(node) == NodeKind::Element
                && cx
                    .qualified_name(node)
                    .is_some_and(|name| name.namespace() == names::HTML_NAMESPACE);
            if !is_html {
                return Err(ApiError::type_error(
                    "Failed to construct 'SubmitEvent': Failed to read the 'submitter' property from 'SubmitEventInit': Failed to convert value to 'HTMLElement'.",
                ));
            }
            Some(node)
        }
        None => None,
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
    cx.set_submit_event_data(event, submitter);
    Ok(event)
}

/// `SubmitEvent.prototype.submitter`.
pub(crate) fn submit_event_submitter<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Event>,
) -> Result<Option<NodeRef<'gc>>, ApiError> {
    cx.submit_event_data(this)
        .ok_or_else(|| ApiError::type_error("Illegal invocation"))
}

/// `HTMLFormElement.prototype.submit()`: submits `form` bypassing the `submit`
/// event and `firing submission events` re-entrancy lock (still runs
/// `construct the entry list` and fires `formdata`).
pub(crate) fn submit<H: ScriptHost>(host: &mut H, this: NodeRoot) -> Result<(), ApiError> {
    submit_form(host, &this, None, true, false);
    Ok(())
}

/// `HTMLFormElement.prototype.requestSubmit(submitter?)`: validates `submitter`
/// before checking whether `form` can navigate, then submits with `submit`
/// event dispatch.
pub(crate) fn request_submit<H: ScriptHost>(
    host: &mut H,
    this: NodeRoot,
    submitter: Option<NodeRoot>,
) -> Result<(), ApiError> {
    if let Some(sub) = submitter.as_ref() {
        host.read(|cx| {
            let sub_node = sub.get(cx.gc);
            if !cx.is_submit_button(sub_node) {
                return Err(ApiError::type_error(
                    "Failed to execute 'requestSubmit' on 'HTMLFormElement': The specified element is not a submit button.",
                ));
            }
            if !cx
                .form_owner(sub_node)
                .is_some_and(|owner| Gc::ptr_eq(owner, this.get(cx.gc)))
            {
                return Err(ApiError::Dom(DomException {
                    name: ExceptionName::NotFound,
                    message: "Failed to execute 'requestSubmit' on 'HTMLFormElement': The specified element is not owned by this form element.".to_owned(),
                }));
            }
            Ok(())
        })?;
    }
    submit_form(host, &this, submitter.as_ref(), false, false);
    Ok(())
}

/// HTML's "cannot navigate" check plus the `allow-forms` sandbox flag.
fn form_can_submit<'gc>(cx: &ApiCx<'_, 'gc>, form: NodeRef<'gc>) -> bool {
    if !cx.is_connected(form) {
        return false;
    }
    let document = cx.document_of(form);
    if !crate::history::is_fully_active(cx, document) {
        return false;
    }
    !SandboxFlags::from_bits(cx.sandbox_flags(document)).contains(SandboxFlags::FORMS)
}

/// HTML's "pick an encoding for a form": first valid label in `accept-charset`
/// (split on ASCII whitespace), else `document_encoding`, mapped through
/// `output_encoding` (so UTF-16 and replacement map to UTF-8).
fn pick_encoding_for_form(
    accept_charset: Option<&str>,
    document_encoding: &'static Encoding,
) -> &'static Encoding {
    if let Some(raw) = accept_charset {
        for token in raw.split_ascii_whitespace() {
            if let Some(enc) = Encoding::for_label(token.as_bytes()) {
                return dom::encoding::output_encoding(enc);
            }
        }
    }
    dom::encoding::output_encoding(document_encoding)
}

fn enumerated_keyword<'gc>(
    cx: &ApiCx<'_, 'gc>,
    element: NodeRef<'gc>,
    local: dom::NameId,
    keywords: &[&'static str],
    invalid: &'static str,
) -> Option<&'static str> {
    let raw = cx.attribute_value_by_id(element, local)?;
    let text = raw.borrow().to_str().into_owned();
    Some(
        keywords
            .iter()
            .find(|kw| kw.eq_ignore_ascii_case(&text))
            .copied()
            .unwrap_or(invalid),
    )
}

fn resolve_form_action<'gc>(
    cx: &ApiCx<'_, 'gc>,
    form: NodeRef<'gc>,
    submitter: Option<NodeRef<'gc>>,
    document: NodeRef<'gc>,
) -> Option<Url> {
    // HTML §4.10.21.4 & §4.10.21.6: a present `formaction=""` on the submitter
    // overrides the form's `action` and resolves to the document's URL rather
    // than falling back to `form[action]`.
    let raw_action = submitter
        .and_then(|sub| cx.attribute_value_by_id(sub, names::local::FORMACTION))
        .or_else(|| cx.attribute_value_by_id(form, names::local::ACTION))
        .map(|s| s.borrow().to_str().into_owned())
        .filter(|s| !s.is_empty());
    match raw_action {
        Some(action) => cx.resolve_url(document, &action),
        None => crate::history::document_url(cx, document),
    }
}

/// HTML's "mutate action URL": replaces `url`'s query with the
/// `application/x-www-form-urlencoded` serialization of `entries` using
/// `encoding`, preserving any fragment.
fn mutate_action_url(
    url: &mut Url,
    entries: &[(String, crate::form_data::SerializedValue)],
    encoding: &'static Encoding,
) {
    let query = crate::form_data::serialize_urlencoded(entries, encoding);
    url.set_query(Some(&query));
}

/// HTML's form submission algorithm
/// (https://html.spec.whatwg.org/#form-submission-algorithm; Blink's
/// `HTMLFormElement::PrepareForSubmission` / `Submit`).
///
/// Supports `GET` and `POST` submission with planned navigation (superseding
/// any earlier pending submission on the same `<form>` via a monotonic
/// generation counter).
pub(crate) fn submit_form<H: ScriptHost>(
    host: &mut H,
    form: &NodeRoot,
    submitter: Option<&NodeRoot>,
    submitted_from_submit_method: bool,
    trusted: bool,
) {
    let can_start = host.read(|cx| {
        let form_node = form.get(cx.gc);
        if !form_can_submit(cx, form_node) {
            return false;
        }
        submitted_from_submit_method || !cx.form_firing_submission_events(form_node)
    });
    if !can_start {
        return;
    }

    if !submitted_from_submit_method {
        let should_validate = host.mutate(|cx| {
            let form_node = form.get(cx.gc);
            cx.set_form_firing_submission_events(form_node, true);
            cx.attribute_value_by_id(form_node, names::local::NOVALIDATE)
                .is_none()
                && !submitter.is_some_and(|sub| {
                    cx.attribute_value_by_id(sub.get(cx.gc), names::local::FORMNOVALIDATE)
                        .is_some()
                })
        });
        if should_validate {
            host.mutate(|cx| cx.mark_form_controls_user_valid(form.get(cx.gc)));
            let valid = crate::validity::interactively_validate_form(host, form);
            let can_continue = host.mutate(|cx| {
                let form_node = form.get(cx.gc);
                if valid && form_can_submit(cx, form_node) {
                    true
                } else {
                    cx.set_form_firing_submission_events(form_node, false);
                    false
                }
            });
            if !can_continue {
                return;
            }
        }
        let target = TargetRoot::Node(form.clone());
        let event = host.mutate(|cx| {
            let form_node = form.get(cx.gc);
            let window = cx.target_window(dom::TargetRef::Node(form_node));
            let event = cx.create_event(
                names::event::SUBMIT,
                EventFlags {
                    bubbles: true,
                    cancelable: true,
                    composed: true,
                    trusted: true,
                },
                window.map(|w| cx.window_context(w)),
            );
            cx.set_submit_event_data(event, submitter.map(|s| s.get(cx.gc)));
            Persistent::new(cx.gc, event)
        });
        let not_canceled = dispatch(host, &target, &event);
        let still_ok = host.mutate(|cx| {
            let form_node = form.get(cx.gc);
            cx.set_form_firing_submission_events(form_node, false);
            not_canceled && form_can_submit(cx, form_node)
        });
        if !still_ok {
            return;
        }
    }

    let encoding = host.read(|cx| {
        let form_node = form.get(cx.gc);
        let document = cx.document_of(form_node);
        let accept = cx
            .attribute_value_by_id(form_node, names::local::ACCEPT_CHARSET)
            .map(|s| s.borrow().to_str().into_owned());
        pick_encoding_for_form(accept.as_deref(), cx.document_encoding(document))
    });

    let Some(entry_list) = crate::form_data::construct_entry_list(host, form, submitter, encoding)
    else {
        return;
    };

    let document = host.read(|cx| cx.root(cx.document_of(form.get(cx.gc))));

    // HTML §4.10.21.3: `<form method="dialog">` closes its nearest same-tree
    // ancestor `<dialog>` synchronously without triggering navigation.
    let dialog_submit = host.read(|cx| {
        let form_node = form.get(cx.gc);
        if !form_can_submit(cx, form_node) {
            return None;
        }
        let sub_node = submitter.map(|s| s.get(cx.gc));
        let method = sub_node
            .and_then(|sub| enumerated_keyword(cx, sub, names::local::FORMMETHOD, METHODS, "get"))
            .or_else(|| enumerated_keyword(cx, form_node, names::local::METHOD, METHODS, "get"))
            .unwrap_or("get");
        if method != "dialog" {
            return None;
        }
        let dialog = crate::dialog::ancestor_dialog_for_form(cx, form_node).map(|d| cx.root(d));
        let result = crate::dialog::form_dialog_return_value(cx, sub_node);
        Some((dialog, result))
    });
    if let Some((dialog, result)) = dialog_submit {
        if let Some(dialog) = dialog {
            crate::dialog::close_dialog(host, &dialog, result, None);
        }
        return;
    }

    let related = host.related_top_documents(&document);
    let related_remote = host.related_remote_windows(&document);

    host.mutate(|cx| {
        let form_node = form.get(cx.gc);
        if !form_can_submit(cx, form_node) {
            return;
        }
        let document = document.get(cx.gc);
        let sub_node = submitter.map(|s| s.get(cx.gc));

        let method = sub_node
            .and_then(|sub| enumerated_keyword(cx, sub, names::local::FORMMETHOD, METHODS, "get"))
            .or_else(|| enumerated_keyword(cx, form_node, names::local::METHOD, METHODS, "get"))
            .unwrap_or("get");
        if method == "dialog" {
            return;
        }
        let enctype = sub_node
            .and_then(|sub| {
                enumerated_keyword(cx, sub, names::local::FORMENCTYPE, ENCTYPES, ENCTYPES[0])
            })
            .or_else(|| {
                enumerated_keyword(cx, form_node, names::local::ENCTYPE, ENCTYPES, ENCTYPES[0])
            })
            .unwrap_or(ENCTYPES[0]);

        let Some(mut action_url) = resolve_form_action(cx, form_node, sub_node, document) else {
            return;
        };

        let entries = crate::form_data::snapshot_entries_with_blobs(cx, entry_list.get(cx.gc));
        let post_data = match (action_url.scheme(), method) {
            ("http" | "https", "get") => {
                let meta = crate::form_data::metadata_only_entries(&entries);
                mutate_action_url(&mut action_url, &meta, encoding);
                None
            }
            ("http" | "https", "post") => {
                let (content_type, body) = match enctype {
                    "multipart/form-data" => {
                        let boundary = crate::form_data::generate_boundary();
                        let body = crate::form_data::serialize_multipart_body(
                            &entries, encoding, &boundary,
                        );
                        (format!("multipart/form-data; boundary={boundary}"), body)
                    }
                    "text/plain" => {
                        let meta = crate::form_data::metadata_only_entries(&entries);
                        (
                            "text/plain".to_owned(),
                            dom::BodyData::from_bytes(
                                crate::form_data::serialize_text_plain(&meta, encoding).into(),
                            ),
                        )
                    }
                    _ => {
                        let meta = crate::form_data::metadata_only_entries(&entries);
                        (
                            "application/x-www-form-urlencoded".to_owned(),
                            dom::BodyData::from_bytes(
                                crate::form_data::serialize_urlencoded(&meta, encoding)
                                    .into_bytes()
                                    .into(),
                            ),
                        )
                    }
                };
                if body.part_count() > protocol::blob::MAX_BLOB_ITEMS
                    || body
                        .inline_bytes_len()
                        .is_none_or(|len| len > protocol::network::MAX_FORM_POST_BODY_BYTES)
                {
                    return;
                }
                Some(FormPostData { content_type, body })
            }
            ("data" | "file" | "about" | "blob" | "javascript" | "ftp", "get" | "post") => None,
            _ => return,
        };

        let target_attr = sub_node
            .and_then(|sub| cx.attribute_value_by_id(sub, names::local::FORMTARGET))
            .map(|s| s.borrow().to_str().trim().to_owned())
            .or_else(|| {
                cx.attribute_value_by_id(form_node, names::local::TARGET)
                    .map(|s| s.borrow().to_str().trim().to_owned())
            })
            .or_else(|| {
                crate::hyperlink::base_target(cx, document).map(|s| s.to_str().trim().to_owned())
            })
            .unwrap_or_default();

        let noreferrer = crate::hyperlink::link_noreferrer(cx, form_node);
        let referrer_policy = if noreferrer {
            dom::ReferrerPolicy::NoReferrer
        } else {
            dom::ReferrerPolicy::Default
        };

        let related_docs: Vec<_> = related.iter().map(|top| top.get(cx.gc)).collect();
        let related_remotes: Vec<_> = related_remote.iter().map(|w| w.get(cx.gc)).collect();
        let chosen =
            crate::hyperlink::chosen(cx, document, &target_attr, &related_docs, &related_remotes);

        // HTML §4.10.21.6: auto history handling becomes `replace` if the
        // form's node document is not completely loaded (initial `about:blank`
        // on `chosen_doc` is handled by `history::navigate_with_referrer`).
        let replace_before_load = !trusted && !cx.is_completely_loaded(document);
        let (target_doc, target_remote, replace, target) = match chosen {
            Some(crate::hyperlink::Chosen::Document(chosen_doc)) => (
                Some(chosen_doc),
                None,
                replace_before_load,
                PlannedFormTarget::Document,
            ),
            Some(crate::hyperlink::Chosen::Remote(remote)) => (
                None,
                Some(remote),
                replace_before_load,
                PlannedFormTarget::Remote,
            ),
            None => {
                let blank = target_attr.eq_ignore_ascii_case("_blank");
                let noopener = crate::hyperlink::link_noopener(cx, form_node, blank);
                let name = if blank { String::new() } else { target_attr };
                let user_gesture = cx
                    .window_of(document)
                    .is_some_and(|w| cx.has_transient_activation(w));
                let base_url = cx.document_base_url(document).map(String::from);
                (
                    None,
                    None,
                    false,
                    PlannedFormTarget::NewWindow {
                        name,
                        noopener,
                        user_gesture,
                        base_url,
                    },
                )
            }
        };

        let plan = PlannedFormNavigation {
            url: action_url.into(),
            replace,
            referrer_policy,
            noreferrer,
            post_data,
            target,
        };
        let generation =
            cx.set_form_planned_navigation(form_node, document, target_doc, target_remote, plan);
        cx.queue_form_navigation_task(form_node, document, generation);
    });
}

/// Executes a `<form>`'s planned navigation task (`ElementTaskKind::FormNavigation`)
/// if `generation` is still the latest submission queued for `form`.
pub(crate) fn run_planned_navigation<H: ScriptHost>(
    host: &mut H,
    form: &NodeRoot,
    generation: u64,
) {
    enum Deferred {
        RemotePost {
            target: [u8; 16],
            source_doc: NodeRoot,
            url: String,
            replace: bool,
            referrer_policy: dom::ReferrerPolicy,
            post: FormPostData,
        },
        NewWindow {
            source_doc: NodeRoot,
            url: Url,
            name: String,
            user_gesture: bool,
            noopener: bool,
            noreferrer: bool,
            referrer_policy: dom::ReferrerPolicy,
            base_url: Option<String>,
            post_data: Option<FormPostData>,
        },
    }
    let deferred = host.mutate(|cx| {
        let (plan, source_doc, target_doc, target_remote) =
            cx.take_form_planned_navigation(form.get(cx.gc), generation)?;
        if !crate::history::is_fully_active(cx, source_doc) {
            return None;
        }
        let Ok(url) = Url::parse(&plan.url) else {
            return None;
        };
        match plan.target {
            PlannedFormTarget::Document => {
                let chosen = target_doc?;
                if !crate::history::is_fully_active(cx, chosen) {
                    return None;
                }
                let by = dom::NavigationInitiator::Document(source_doc);
                match plan.post_data {
                    Some(post) => {
                        if !crate::history::may_navigate(cx, chosen, &url, by)
                            || cx.unloading(chosen)
                        {
                            return None;
                        }
                        // `POST` never takes the same-document fragment shortcut
                        // and does not collapse same-URL submits into `replace`.
                        let replace = plan.replace || cx.is_initial_about_blank(chosen);
                        cx.request_navigation_with_referrer(
                            chosen,
                            by,
                            dom::FrameNavigation::Post {
                                url: url.into(),
                                replace,
                                content_type: post.content_type,
                                body: post.body,
                            },
                            plan.referrer_policy,
                            plan.noreferrer,
                        );
                    }
                    None => {
                        crate::history::navigate_with_referrer(
                            cx,
                            chosen,
                            url,
                            plan.replace,
                            by,
                            plan.referrer_policy,
                            plan.noreferrer,
                        );
                    }
                }
                None
            }
            PlannedFormTarget::Remote => {
                let remote = target_remote?;
                match plan.post_data {
                    Some(post) => {
                        if url.scheme() == "javascript"
                            || cx.remote_window_detached(remote)
                            || !crate::frame::sandbox_allows_remote_navigation(
                                cx, source_doc, remote,
                            )
                        {
                            return None;
                        }
                        let target = cx.remote_window_token(remote)?;
                        Some(Deferred::RemotePost {
                            target,
                            source_doc: cx.root(source_doc),
                            url: url.into(),
                            replace: plan.replace,
                            referrer_policy: plan.referrer_policy,
                            post,
                        })
                    }
                    None => {
                        crate::hyperlink::navigate_chosen_remote_with_referrer(
                            cx,
                            source_doc,
                            remote,
                            url,
                            plan.replace,
                            plan.referrer_policy,
                        );
                        None
                    }
                }
            }
            PlannedFormTarget::NewWindow {
                name,
                noopener,
                user_gesture,
                base_url,
            } => Some(Deferred::NewWindow {
                source_doc: cx.root(source_doc),
                url,
                name,
                user_gesture,
                noopener,
                noreferrer: plan.noreferrer,
                referrer_policy: plan.referrer_policy,
                base_url,
                post_data: plan.post_data,
            }),
        }
    });
    match deferred {
        Some(Deferred::RemotePost {
            target,
            source_doc,
            url,
            replace,
            referrer_policy,
            post,
        }) => {
            host.navigate_remote_post(
                target,
                &source_doc,
                &url,
                replace,
                referrer_policy,
                &post.content_type,
                &post.body,
            );
        }
        Some(Deferred::NewWindow {
            source_doc,
            url,
            name,
            user_gesture,
            noopener,
            noreferrer,
            referrer_policy,
            base_url,
            post_data,
        }) => {
            let _ = crate::frame::open_new_window(
                host,
                &source_doc,
                Some(url),
                &name,
                user_gesture,
                noopener,
                noreferrer,
                referrer_policy,
                base_url.and_then(|raw| Url::parse(&raw).ok()),
                post_data,
            );
        }
        None => {}
    }
}

/// HTML §4.10.21.2: `<input>` types that block implicit submission when more
/// than one is owned by a `<form>` lacking a default button.
fn blocks_implicit_submission(kind: InputKind) -> bool {
    matches!(
        kind,
        InputKind::Text
            | InputKind::Search
            | InputKind::Url
            | InputKind::Tel
            | InputKind::Email
            | InputKind::Password
            | InputKind::Date
            | InputKind::Month
            | InputKind::Week
            | InputKind::Time
            | InputKind::DatetimeLocal
            | InputKind::Number
    )
}

/// Whether pressing Enter in `node` participates in HTML §4.10.21.2 implicit
/// form submission (covers `email`/`number`/date-time types where
/// `selection_applies` is false as well as plain text controls).
pub(crate) fn can_implicit_submit_on_enter<'gc>(cx: &ApiCx<'_, 'gc>, node: NodeRef<'gc>) -> bool {
    cx.input_kind(node).is_some_and(blocks_implicit_submission)
}

/// HTML §4.10.21.2 implicit form submission on Enter inside `input`.
pub(crate) fn implicit_submit<H: ScriptHost>(host: &mut H, input: &NodeRoot) {
    enum Action {
        None,
        ClickDefault(NodeRoot),
        SubmitForm(NodeRoot),
    }
    let action = host.read(|cx| {
        let node = input.get(cx.gc);
        if !cx.input_kind(node).is_some_and(blocks_implicit_submission) {
            return Action::None;
        }
        let Some(form) = cx.form_owner(node) else {
            return Action::None;
        };
        if let Some(default_button) = cx.default_button(form) {
            if cx.is_disabled_form_control(default_button) {
                return Action::None;
            }
            return Action::ClickDefault(cx.root(default_button));
        }
        let blocking_count = cx
            .form_listed_element_nodes(form)
            .into_iter()
            .filter(|&el| cx.input_kind(el).is_some_and(blocks_implicit_submission))
            .take(2)
            .count();
        if blocking_count == 1 {
            Action::SubmitForm(cx.root(form))
        } else {
            Action::None
        }
    });
    match action {
        Action::None => {}
        Action::ClickDefault(button) => {
            crate::activation::simulated_click(host, &button, true, 0);
        }
        Action::SubmitForm(form) => {
            submit_form(host, &form, None, false, true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::form_data::SerializedValue;

    #[test]
    fn pick_encoding_parses_accept_charset_and_maps_output_encoding() {
        assert_eq!(
            pick_encoding_for_form(Some("bogus  iso-8859-1\tshift_jis"), encoding_rs::UTF_8),
            encoding_rs::WINDOWS_1252
        );
        // Comma is not ASCII whitespace per HTML spec.
        assert_eq!(
            pick_encoding_for_form(Some("iso-8859-1, shift_jis"), encoding_rs::UTF_8),
            encoding_rs::SHIFT_JIS
        );
        // UTF-16 and replacement map to UTF-8 via `output_encoding`.
        assert_eq!(
            pick_encoding_for_form(Some("UTF-16"), encoding_rs::SHIFT_JIS),
            encoding_rs::UTF_8
        );
        assert_eq!(
            pick_encoding_for_form(Some("iso-2022-kr"), encoding_rs::SHIFT_JIS),
            encoding_rs::UTF_8
        );
        assert_eq!(
            pick_encoding_for_form(None, encoding_rs::UTF_16LE),
            encoding_rs::UTF_8
        );
        assert_eq!(
            pick_encoding_for_form(Some("invalid-only"), encoding_rs::EUC_JP),
            encoding_rs::EUC_JP
        );
    }

    #[test]
    fn mutate_action_url_preserves_encoded_bytes_and_fragment() {
        let mut url = Url::parse("https://example.test/search?old=1#sec").unwrap();
        let entries = vec![
            (
                "q".to_owned(),
                SerializedValue::String("あ🌟 'a*b".to_owned()),
            ),
            ("k".to_owned(), SerializedValue::String("v".to_owned())),
        ];
        mutate_action_url(&mut url, &entries, encoding_rs::ISO_2022_JP);
        assert_eq!(
            url.as_str(),
            "https://example.test/search?q=%1B%24B%24%22%1B%28B%26%23127775%3B+%27a*b&k=v#sec"
        );

        let mut empty = Url::parse("https://example.test/path?old=1#frag").unwrap();
        mutate_action_url(&mut empty, &[], encoding_rs::UTF_8);
        assert_eq!(empty.as_str(), "https://example.test/path?#frag");
    }
}
