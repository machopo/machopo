//! WHATWG XMLHttpRequest's `FormData` (https://xhr.spec.whatwg.org/#interface-formdata),
//! HTML's `FormDataEvent` and entry-list construction
//! (https://html.spec.whatwg.org/#constructing-the-form-data-set), and form
//! serializers / Fetch `formData()` parsers (Blink's `core/html/forms/form_data.cc`,
//! `form_data_event.cc`, `platform/network/form_data_encoder.cc`, and
//! `core/fetch/form_data_bytes_consumer.cc`).

use std::borrow::Cow;

use computed_style::Direction;
use dom::{
    Blob, BlobData, DomString, Event, EventFlags, FileInfo, FormData, FormDataValue, InputKind,
    NodeRef, NodeRoot, QualifiedName, TargetRoot, names,
};
use elise::{Gc, Persistent};
use encoding_rs::Encoding;

use crate::interfaces::FormDataEventInit;
use crate::typed::{OpFront, ScriptHost};
use crate::{ApiCx, ApiError, DomException, ExceptionName};

/// 64-character ASCII alphanumeric lookup table matching Blink's
/// `FormDataEncoder::GenerateUniqueBoundaryString`.
const BOUNDARY_ALPHABET: &[u8; 64] =
    b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyzAB";
const BOUNDARY_PREFIX: &str = "----WebKitFormBoundary";
const BOUNDARY_RANDOM_LEN: usize = 16;

/// Uppercase hexadecimal digits for percent-encoding.
const HEX_UPPER: &[u8; 16] = b"0123456789ABCDEF";

/// One detached entry used by the pure Rust serializers and multipart parser.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SerializedValue {
    String(String),
    File {
        name: String,
        content_type: String,
        bytes: Vec<u8>,
    },
}

/// `new FormData(form?, submitter?)` (XHR's `FormData` constructor).
///
/// Runs outside any DOM operation (`#[calls_script]`) because constructing the
/// entry list synchronously dispatches the `formdata` event on `form`.
pub(crate) fn construct<H: ScriptHost>(
    host: &mut H,
    form: Option<NodeRoot>,
    submitter: Option<NodeRoot>,
) -> Result<Persistent<FormData>, ApiError> {
    let Some(form) = form else {
        return Ok(host.mutate(|cx| Persistent::new(cx.gc, cx.create_form_data())));
    };
    if let Some(submitter) = submitter.as_ref() {
        host.read(|cx| {
            let sub = submitter.get(cx.gc);
            if !cx.is_submit_button(sub) {
                return Err(ApiError::type_error(
                    "Failed to construct 'FormData': The specified element is not a submit button.",
                ));
            }
            if !cx
                .form_owner(sub)
                .is_some_and(|owner| Gc::ptr_eq(owner, form.get(cx.gc)))
            {
                return Err(ApiError::Dom(DomException {
                    name: ExceptionName::NotFound,
                    message: "Failed to construct 'FormData': The specified element is not owned by this form element.".to_owned(),
                }));
            }
            Ok(())
        })?;
    }
    construct_entry_list(host, &form, submitter.as_ref(), encoding_rs::UTF_8).ok_or_else(|| {
        ApiError::Dom(DomException {
            name: ExceptionName::InvalidState,
            message:
                "Failed to construct 'FormData': FormData is already being constructed for this form."
                    .to_owned(),
        })
    })
}

/// HTML's "construct the entry list" (Blink's `HTMLFormElement::ConstructEntryList`).
///
/// Returns `None` if `form`'s `constructing entry list` flag is already set.
/// Otherwise populates a temporary `FormData`, fires a trusted, bubbling,
/// non-cancelable `formdata` event on `form`, resets the flag, and returns a
/// cloned `FormData` (sharing immutable `FormDataEntry` nodes so `File` wrapper
/// identity is preserved while mutating `event.formData` later cannot affect
/// the returned object).
pub(crate) fn construct_entry_list<H: ScriptHost>(
    host: &mut H,
    form: &NodeRoot,
    submitter: Option<&NodeRoot>,
    encoding: &'static Encoding,
) -> Option<Persistent<FormData>> {
    let out_encoding = dom::encoding::output_encoding(encoding);
    let already_constructing = host.read(|cx| cx.form_constructing_entry_list(form.get(cx.gc)));
    if already_constructing {
        return None;
    }

    let (temp, event) = host.mutate(|cx| {
        let form_node = form.get(cx.gc);
        cx.set_form_constructing_entry_list(form_node, true);
        let temp = cx.create_form_data();
        let sub_node = submitter.map(|s| s.get(cx.gc));
        populate_entry_list(cx, form_node, sub_node, out_encoding, temp);

        let window = cx.target_window(dom::TargetRef::Node(form_node));
        let event = cx.create_event(
            names::intern("formdata"),
            EventFlags {
                bubbles: true,
                cancelable: false,
                composed: false,
                trusted: true,
            },
            window.map(|w| cx.window_context(w)),
        );
        cx.set_form_data_event_data(event, temp);
        (Persistent::new(cx.gc, temp), Persistent::new(cx.gc, event))
    });

    let target = TargetRoot::Node(form.clone());
    crate::event_target::dispatch(host, &target, &event);

    let result = host.mutate(|cx| {
        cx.set_form_constructing_entry_list(form.get(cx.gc), false);
        let result = cx.create_form_data();
        cx.copy_form_data_entries(temp.get(cx.gc), result);
        Persistent::new(cx.gc, result)
    });
    Some(result)
}

fn is_html_element<'gc>(cx: &ApiCx<'_, 'gc>, node: NodeRef<'gc>, local: dom::NameId) -> bool {
    cx.qualified_name(node) == Some(QualifiedName::html(local))
}

fn has_datalist_ancestor<'gc>(cx: &ApiCx<'_, 'gc>, node: NodeRef<'gc>) -> bool {
    let mut current = cx.parent(node);
    while let Some(parent) = current {
        if is_html_element(cx, parent, names::local::DATALIST) {
            return true;
        }
        current = cx.parent(parent);
    }
    false
}

/// HTML's "append an entry" used during entry-list construction: preserves
/// `\r`/`\n` verbatim (newline normalization to `\r\n` happens only during
/// serialization).
fn append_control_string<'gc>(
    cx: &ApiCx<'_, 'gc>,
    form_data: Gc<'gc, FormData>,
    name: &str,
    value: &str,
) {
    cx.form_data_append(
        form_data,
        name,
        FormDataValue::String(DomString::new(value)),
    );
}

fn append_control_file<'gc>(
    cx: &ApiCx<'_, 'gc>,
    form_data: Gc<'gc, FormData>,
    name: &str,
    file: Gc<'gc, Blob>,
) {
    cx.form_data_append(form_data, name, FormDataValue::File(file));
}

fn attr_string<'gc>(
    cx: &ApiCx<'_, 'gc>,
    element: NodeRef<'gc>,
    local: dom::NameId,
) -> Option<String> {
    cx.attribute_value_by_id(element, local)
        .map(|s| s.to_owned().to_str().into_owned())
}

fn input_supports_dirname(kind: InputKind) -> bool {
    matches!(
        kind,
        InputKind::Hidden
            | InputKind::Text
            | InputKind::Search
            | InputKind::Tel
            | InputKind::Url
            | InputKind::Email
            | InputKind::Password
            | InputKind::Submit
            | InputKind::Reset
            | InputKind::Button
    )
}

fn populate_entry_list<'gc>(
    cx: &ApiCx<'_, 'gc>,
    form: NodeRef<'gc>,
    submitter: Option<NodeRef<'gc>>,
    out_encoding: &'static Encoding,
    form_data: Gc<'gc, FormData>,
) {
    let controls = cx.form_listed_element_nodes(form);
    for field in controls {
        // Non-submittable listed elements (`fieldset`, `output`) and `object`
        // (no plugin value) contribute no entries.
        if is_html_element(cx, field, names::local::FIELDSET)
            || is_html_element(cx, field, names::local::OUTPUT)
            || is_html_element(cx, field, names::local::OBJECT)
        {
            continue;
        }
        if has_datalist_ancestor(cx, field) || cx.is_disabled_form_control(field) {
            continue;
        }

        let is_button_el = is_html_element(cx, field, names::local::BUTTON);
        let input_kind = cx.input_kind(field);
        let is_button = is_button_el
            || matches!(
                input_kind,
                Some(InputKind::Submit | InputKind::Reset | InputKind::Button | InputKind::Image)
            );
        if is_button && !submitter.is_some_and(|sub| Gc::ptr_eq(sub, field)) {
            continue;
        }

        if let Some(kind) = input_kind {
            if matches!(kind, InputKind::Checkbox | InputKind::Radio) && !cx.checkedness(field) {
                continue;
            }
            if kind == InputKind::Image {
                let prefix = attr_string(cx, field, names::local::NAME)
                    .filter(|s| !s.is_empty())
                    .map(|s| format!("{s}."))
                    .unwrap_or_default();
                let (x, y) = cx.input_selected_coordinate(field);
                append_control_string(cx, form_data, &format!("{prefix}x"), &x.to_string());
                append_control_string(cx, form_data, &format!("{prefix}y"), &y.to_string());
                continue;
            }
        }

        let Some(name) = attr_string(cx, field, names::local::NAME).filter(|s| !s.is_empty())
        else {
            continue;
        };

        if cx.is_select(field) {
            cx.for_each_option(field, |option| {
                if cx.option_selectedness(option) && !cx.option_disabled(option) {
                    let value = cx.option_value(option);
                    append_control_string(cx, form_data, &name, &value);
                }
                true
            });
            continue;
        }

        if let Some(kind) = input_kind {
            match kind {
                InputKind::File => {
                    // Per HTML spec, a file input with no selected files
                    // contributes an empty `File` with empty name and
                    // `application/octet-stream` type.
                    let data = BlobData::new(Vec::new(), "application/octet-stream".to_owned())
                        .with_file(FileInfo {
                            name: String::new(),
                            last_modified: crate::file_reader::now_blink_time(),
                        });
                    let file = cx.create_blob(data);
                    append_control_file(cx, form_data, &name, file);
                }
                InputKind::Hidden if name.eq_ignore_ascii_case("_charset_") => {
                    append_control_string(cx, form_data, &name, out_encoding.name());
                }
                _ => {
                    let value = cx.input_value(field);
                    append_control_string(cx, form_data, &name, &value.to_str());
                }
            }
            if input_supports_dirname(kind) {
                append_dirname_if_present(cx, field, form_data);
            }
        } else if cx.is_textarea(field) {
            let value = cx.textarea_value(field);
            append_control_string(cx, form_data, &name, &value.to_str());
            append_dirname_if_present(cx, field, form_data);
        } else if is_button_el {
            let value = attr_string(cx, field, names::local::VALUE).unwrap_or_default();
            append_control_string(cx, form_data, &name, &value);
        }
    }
}

fn append_dirname_if_present<'gc>(
    cx: &ApiCx<'_, 'gc>,
    field: NodeRef<'gc>,
    form_data: Gc<'gc, FormData>,
) {
    let Some(dirname) = attr_string(cx, field, names::local::DIRNAME).filter(|s| !s.is_empty())
    else {
        return;
    };
    let dir = match cx.directionality(field) {
        Direction::Ltr => "ltr",
        Direction::Rtl => "rtl",
    };
    append_control_string(cx, form_data, &dirname, dir);
}

/// `new FormDataEvent(type, eventInitDict)`.
pub(crate) fn construct_event<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    event_type: &str,
    init: &FormDataEventInit<O::Node>,
) -> Result<Gc<'gc, Event>, ApiError> {
    let Some(ref handle) = init.formData else {
        return Err(ApiError::type_error(
            "Failed to construct 'FormDataEvent': Failed to read the 'formData' property from 'FormDataEventInit': Required member is undefined.",
        ));
    };
    let form_data = op.object::<FormData>(cx, &handle.0);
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
    cx.set_form_data_event_data(event, form_data);
    Ok(event)
}

/// `FormDataEvent.prototype.formData`.
pub(crate) fn event_form_data<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Event>,
) -> Result<Gc<'gc, FormData>, ApiError> {
    cx.form_data_event_data(this)
        .ok_or_else(|| ApiError::type_error("Illegal invocation"))
}

/// HTML / XHR's "create an entry" for a `Blob` or `File` value:
/// - non-`File` `Blob` -> new `File` named `filename.unwrap_or("blob")`,
///   preserving `type`, `lastModified = now`;
/// - `File` without `filename` -> the exact same `Gc<Blob>` (`===`);
/// - `File` with `filename` -> new `File` (`!==`) with `name = filename`,
///   preserving original `type` and `lastModified`.
fn create_file_entry<'gc>(
    cx: &ApiCx<'_, 'gc>,
    blob: Gc<'gc, Blob>,
    filename: Option<&str>,
) -> Gc<'gc, Blob> {
    let data = cx.blob_data(blob);
    match (data.file(), filename) {
        (Some(_), None) => blob,
        (Some(info), Some(name)) => {
            let cloned = data.clone().with_file(FileInfo {
                name: name.to_owned(),
                last_modified: info.last_modified,
            });
            cx.create_blob(cloned)
        }
        (None, name) => {
            let cloned = data.clone().with_file(FileInfo {
                name: name.unwrap_or("blob").to_owned(),
                last_modified: crate::file_reader::now_blink_time(),
            });
            cx.create_blob(cloned)
        }
    }
}

/// `FormData.prototype.append(name, value)`.
pub(crate) fn append_string<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, FormData>,
    name: &str,
    value: &str,
) -> Result<(), ApiError> {
    cx.form_data_append(this, name, FormDataValue::String(DomString::new(value)));
    Ok(())
}

/// `FormData.prototype.append(name, blobValue, filename?)`.
pub(crate) fn append_blob<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, FormData>,
    name: &str,
    blob: Gc<'gc, Blob>,
    filename: Option<&str>,
) -> Result<(), ApiError> {
    let file = create_file_entry(cx, blob, filename);
    cx.form_data_append(this, name, FormDataValue::File(file));
    Ok(())
}

/// `FormData.prototype.delete(name)`.
pub(crate) fn delete<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, FormData>,
    name: &str,
) -> Result<(), ApiError> {
    cx.form_data_delete(this, name);
    Ok(())
}

/// `FormData.prototype.get(name)`.
pub(crate) fn get<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, FormData>,
    name: &str,
) -> Result<Option<FormDataValue<'gc>>, ApiError> {
    Ok(cx.form_data_get(this, name))
}

/// `FormData.prototype.getAll(name)`.
pub(crate) fn get_all<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, FormData>,
    name: &str,
) -> Result<Vec<FormDataValue<'gc>>, ApiError> {
    Ok(cx.form_data_get_all(this, name))
}

/// `FormData.prototype.has(name)`.
pub(crate) fn has<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, FormData>,
    name: &str,
) -> Result<bool, ApiError> {
    Ok(cx.form_data_has(this, name))
}

/// `FormData.prototype.set(name, value)`.
pub(crate) fn set_string<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, FormData>,
    name: &str,
    value: &str,
) -> Result<(), ApiError> {
    cx.form_data_set(this, name, FormDataValue::String(DomString::new(value)));
    Ok(())
}

/// `FormData.prototype.set(name, blobValue, filename?)`.
pub(crate) fn set_blob<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, FormData>,
    name: &str,
    blob: Gc<'gc, Blob>,
    filename: Option<&str>,
) -> Result<(), ApiError> {
    let file = create_file_entry(cx, blob, filename);
    cx.form_data_set(this, name, FormDataValue::File(file));
    Ok(())
}

/// Pair iteration step (`#[pairs]`): returns `[name, value]` or `[]` past end.
pub(crate) fn pair<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, FormData>,
    index: u32,
) -> Result<Vec<FormDataValue<'gc>>, ApiError> {
    let Ok(index) = usize::try_from(index) else {
        return Ok(Vec::new());
    };
    Ok(match cx.form_data_entry_at(this, index) {
        Some((name, value)) => vec![FormDataValue::String(name), value],
        None => Vec::new(),
    })
}

/// One detached entry retaining [`BlobData`] handles without copying remote bytes.
#[derive(Debug, Clone)]
pub(crate) enum SnapshotValue {
    String(String),
    File {
        name: String,
        content_type: String,
        data: BlobData,
    },
}

/// Snapshots a `dom::FormData` into detached `(name, SnapshotValue)` pairs
/// without reading bytes from browser-managed remote blobs.
pub(crate) fn snapshot_entries_with_blobs<'gc>(
    cx: &ApiCx<'_, 'gc>,
    form_data: Gc<'gc, FormData>,
) -> Vec<(String, SnapshotValue)> {
    cx.form_data_entries(form_data)
        .into_iter()
        .map(|(name, value)| {
            let val = match value {
                FormDataValue::String(s) => SnapshotValue::String(s.to_str().into_owned()),
                FormDataValue::File(blob) => {
                    let data = cx.blob_data(blob);
                    let file_name = data.file().map_or("", |info| info.name.as_str()).to_owned();
                    SnapshotValue::File {
                        name: file_name,
                        content_type: data.type_().to_owned(),
                        data: data.clone(),
                    }
                }
            };
            (name.to_str().into_owned(), val)
        })
        .collect()
}

/// Projects `entries` for encoders (`GET`, `application/x-www-form-urlencoded`,
/// `text/plain`) that inspect only a file entry's filename and never its bytes.
pub(crate) fn metadata_only_entries(
    entries: &[(String, SnapshotValue)],
) -> Vec<(String, SerializedValue)> {
    entries
        .iter()
        .map(|(name, value)| {
            let projected = match value {
                SnapshotValue::String(s) => SerializedValue::String(s.clone()),
                SnapshotValue::File {
                    name, content_type, ..
                } => SerializedValue::File {
                    name: name.clone(),
                    content_type: content_type.clone(),
                    bytes: Vec::new(),
                },
            };
            (name.clone(), projected)
        })
        .collect()
}

/// Replaces every `\r` not followed by `\n`, and every `\n` not preceded by
/// `\r`, with `\r\n` (Infra / HTML "normalize newlines" to CRLF).
pub(crate) fn normalize_newlines_crlf(input: &str) -> Cow<'_, str> {
    let bytes = input.as_bytes();
    let mut needs_work = false;
    let mut i = 0usize;
    while let Some(&b) = bytes.get(i) {
        if b == b'\r' {
            if bytes.get(i.saturating_add(1)) == Some(&b'\n') {
                i = i.saturating_add(2);
                continue;
            }
            needs_work = true;
            break;
        }
        if b == b'\n' {
            needs_work = true;
            break;
        }
        i = i.saturating_add(1);
    }
    if !needs_work {
        return Cow::Borrowed(input);
    }
    let mut out = String::with_capacity(input.len().saturating_add(8));
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                let _ = chars.next_if_eq(&'\n');
                out.push_str("\r\n");
            }
            '\n' => out.push_str("\r\n"),
            c => out.push(c),
        }
    }
    Cow::Owned(out)
}

/// Generates a `multipart/form-data` boundary matching Blink's
/// `FormDataEncoder::GenerateUniqueBoundaryString`:
/// `----WebKitFormBoundary` + 16 random ASCII alphanumeric characters.
pub(crate) fn generate_boundary() -> String {
    let random = crate::crypto::random_bytes(BOUNDARY_RANDOM_LEN);
    let mut out = String::with_capacity(BOUNDARY_PREFIX.len().saturating_add(BOUNDARY_RANDOM_LEN));
    out.push_str(BOUNDARY_PREFIX);
    for byte in random {
        let index = usize::from(byte & 0x3F);
        out.push(char::from(BOUNDARY_ALPHABET[index]));
    }
    out
}

/// Appends `bytes` with `0x0D`, `0x0A`, and `0x22` (`"`) percent-encoded as
/// uppercase `%0D`, `%0A`, `%22` (HTML's `multipart/form-data` field name and
/// filename escaping).
fn push_multipart_escaped(out: &mut Vec<u8>, bytes: &[u8]) {
    for &b in bytes {
        match b {
            b'\r' => out.extend_from_slice(b"%0D"),
            b'\n' => out.extend_from_slice(b"%0A"),
            b'"' => out.extend_from_slice(b"%22"),
            _ => out.push(b),
        }
    }
}

/// HTML's `multipart/form-data` encoding algorithm
/// (https://html.spec.whatwg.org/#multipart-form-data).
#[cfg(test)]
pub(crate) fn serialize_multipart(
    entries: &[(String, SerializedValue)],
    encoding: &'static Encoding,
    boundary: &str,
) -> Vec<u8> {
    let out_encoding = dom::encoding::output_encoding(encoding);
    let mut out = Vec::new();
    for (name, value) in entries {
        out.extend_from_slice(b"--");
        out.extend_from_slice(boundary.as_bytes());
        out.extend_from_slice(b"\r\nContent-Disposition: form-data; name=\"");
        let norm_name = normalize_newlines_crlf(name);
        let enc_name = dom::encoding::encode_html(out_encoding, &norm_name);
        push_multipart_escaped(&mut out, &enc_name);
        out.push(b'"');

        match value {
            SerializedValue::String(text) => {
                out.extend_from_slice(b"\r\n\r\n");
                let norm_val = normalize_newlines_crlf(text);
                let enc_val = dom::encoding::encode_html(out_encoding, &norm_val);
                out.extend_from_slice(&enc_val);
                out.extend_from_slice(b"\r\n");
            }
            SerializedValue::File {
                name: filename,
                content_type,
                bytes,
            } => {
                // Filenames do NOT undergo newline normalization before
                // encoding and `%0D`/`%0A`/`%22` escaping.
                out.extend_from_slice(b"; filename=\"");
                let enc_filename = dom::encoding::encode_html(out_encoding, filename);
                push_multipart_escaped(&mut out, &enc_filename);
                out.extend_from_slice(b"\"\r\nContent-Type: ");
                if content_type.is_empty() {
                    out.extend_from_slice(b"application/octet-stream");
                } else {
                    out.extend_from_slice(content_type.as_bytes());
                }
                out.extend_from_slice(b"\r\n\r\n");
                out.extend_from_slice(bytes);
                out.extend_from_slice(b"\r\n");
            }
        }
    }
    out.extend_from_slice(b"--");
    out.extend_from_slice(boundary.as_bytes());
    out.extend_from_slice(b"--\r\n");
    out
}

/// Structured variant of HTML's `multipart/form-data` encoder preserving
/// browser-managed [`dom::RemoteBlob`] entries as separate [`dom::BodyPart`]s.
pub(crate) fn serialize_multipart_body(
    entries: &[(String, SnapshotValue)],
    encoding: &'static Encoding,
    boundary: &str,
) -> dom::BodyData {
    let out_encoding = dom::encoding::output_encoding(encoding);
    let mut parts: Vec<dom::BodyPart> = Vec::new();
    let mut out = Vec::new();
    for (name, value) in entries {
        out.extend_from_slice(b"--");
        out.extend_from_slice(boundary.as_bytes());
        out.extend_from_slice(b"\r\nContent-Disposition: form-data; name=\"");
        let norm_name = normalize_newlines_crlf(name);
        let enc_name = dom::encoding::encode_html(out_encoding, &norm_name);
        push_multipart_escaped(&mut out, &enc_name);
        out.push(b'"');

        match value {
            SnapshotValue::String(text) => {
                out.extend_from_slice(b"\r\n\r\n");
                let norm_val = normalize_newlines_crlf(text);
                let enc_val = dom::encoding::encode_html(out_encoding, &norm_val);
                out.extend_from_slice(&enc_val);
                out.extend_from_slice(b"\r\n");
            }
            SnapshotValue::File {
                name: filename,
                content_type,
                data,
            } => {
                out.extend_from_slice(b"; filename=\"");
                let enc_filename = dom::encoding::encode_html(out_encoding, filename);
                push_multipart_escaped(&mut out, &enc_filename);
                out.extend_from_slice(b"\"\r\nContent-Type: ");
                if content_type.is_empty() {
                    out.extend_from_slice(b"application/octet-stream");
                } else {
                    out.extend_from_slice(content_type.as_bytes());
                }
                out.extend_from_slice(b"\r\n\r\n");
                match data.backing() {
                    dom::BlobBacking::InMemory { bytes, range } => {
                        out.extend_from_slice(&bytes[range.clone()]);
                    }
                    dom::BlobBacking::Remote { handle, range } => {
                        if !out.is_empty() {
                            parts.push(dom::BodyPart::Bytes(std::mem::take(&mut out).into()));
                        }
                        parts.push(dom::BodyPart::Remote {
                            handle: handle.clone(),
                            range: range.clone(),
                        });
                    }
                    dom::BlobBacking::Broken => return dom::BodyData::Broken,
                }
                out.extend_from_slice(b"\r\n");
            }
        }
    }
    out.extend_from_slice(b"--");
    out.extend_from_slice(boundary.as_bytes());
    out.extend_from_slice(b"--\r\n");
    if parts.is_empty() {
        return dom::BodyData::from_bytes(out.into());
    }
    parts.push(dom::BodyPart::Bytes(out.into()));
    dom::BodyData::from_parts(parts)
}

/// Serializes `form_data` as UTF-8 `multipart/form-data` for Fetch's body
/// extraction (`BodyArg::FormData`), returning `(body, content_type)`.
pub(crate) fn serialize_for_fetch<'gc>(
    cx: &ApiCx<'_, 'gc>,
    form_data: Gc<'gc, FormData>,
) -> (dom::BodyData, String) {
    let boundary = generate_boundary();
    let entries = snapshot_entries_with_blobs(cx, form_data);
    let body = serialize_multipart_body(&entries, encoding_rs::UTF_8, &boundary);
    (body, format!("multipart/form-data; boundary={boundary}"))
}

/// URL Standard §5.2 `application/x-www-form-urlencoded` byte serializer.
fn push_urlencoded_bytes(out: &mut String, bytes: &[u8]) {
    for &b in bytes {
        match b {
            b' ' => out.push('+'),
            b'*' | b'-' | b'.' | b'0'..=b'9' | b'A'..=b'Z' | b'_' | b'a'..=b'z' => {
                out.push(char::from(b));
            }
            _ => {
                out.push('%');
                out.push(char::from(HEX_UPPER[usize::from(b >> 4)]));
                out.push(char::from(HEX_UPPER[usize::from(b & 0x0F)]));
            }
        }
    }
}

/// HTML / URL Standard's `application/x-www-form-urlencoded` serializer using
/// `encoding` (mapped via `output_encoding` with HTML numeric character
/// references for unmappable code points).
pub(crate) fn serialize_urlencoded(
    entries: &[(String, SerializedValue)],
    encoding: &'static Encoding,
) -> String {
    let out_encoding = dom::encoding::output_encoding(encoding);
    let mut out = String::new();
    for (index, (name, value)) in entries.iter().enumerate() {
        if index > 0 {
            out.push('&');
        }
        let norm_name = normalize_newlines_crlf(name);
        let enc_name = dom::encoding::encode_html(out_encoding, &norm_name);
        push_urlencoded_bytes(&mut out, &enc_name);
        out.push('=');
        // HTML "converting an entry list to a list of name-value pairs": replace
        // a `File` with its name and normalize lone CR/LF to CRLF before encoding.
        let raw_val = match value {
            SerializedValue::String(text) => text.as_str(),
            SerializedValue::File { name: filename, .. } => filename.as_str(),
        };
        let norm_val = normalize_newlines_crlf(raw_val);
        let enc_val = dom::encoding::encode_html(out_encoding, &norm_val);
        push_urlencoded_bytes(&mut out, &enc_val);
    }
    out
}

/// HTML's `text/plain` encoding algorithm
/// (https://html.spec.whatwg.org/#text/plain-encoding-algorithm).
pub(crate) fn serialize_text_plain(
    entries: &[(String, SerializedValue)],
    encoding: &'static Encoding,
) -> Vec<u8> {
    let out_encoding = dom::encoding::output_encoding(encoding);
    let mut text = String::new();
    for (name, value) in entries {
        text.push_str(&normalize_newlines_crlf(name));
        text.push('=');
        let raw_val = match value {
            SerializedValue::String(s) => s.as_str(),
            SerializedValue::File { name: filename, .. } => filename.as_str(),
        };
        text.push_str(&normalize_newlines_crlf(raw_val));
        text.push_str("\r\n");
    }
    dom::encoding::encode_html(out_encoding, &text).into_owned()
}

fn is_http_whitespace(b: u8) -> bool {
    matches!(b, b'\t' | b'\n' | b'\r' | b' ')
}

fn trim_http_whitespace(s: &str) -> &str {
    s.trim_matches(['\t', '\n', '\r', ' '])
}

fn trim_ows_bytes(mut bytes: &[u8]) -> &[u8] {
    while let Some(&first) = bytes.first() {
        if first == b' ' || first == b'\t' {
            bytes = &bytes[1..];
        } else {
            break;
        }
    }
    while let Some(&last) = bytes.last() {
        if last == b' ' || last == b'\t' {
            bytes = &bytes[..bytes.len().saturating_sub(1)];
        } else {
            break;
        }
    }
    bytes
}

fn is_http_token_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric()
        || matches!(
            b,
            b'!' | b'#'
                | b'$'
                | b'%'
                | b'&'
                | b'\''
                | b'*'
                | b'+'
                | b'-'
                | b'.'
                | b'^'
                | b'_'
                | b'`'
                | b'|'
                | b'~'
        )
}

fn is_http_token(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(is_http_token_byte)
}

fn is_http_quoted_string_token_value(s: &str) -> bool {
    s.chars()
        .all(|c| matches!(c, '\t' | '\u{20}'..='\u{7E}' | '\u{80}'..='\u{FF}'))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ParsedMimeType {
    pub(crate) essence: String,
    pub(crate) params: Vec<(String, String)>,
}

impl ParsedMimeType {
    pub(crate) fn param(&self, name: &str) -> Option<&str> {
        self.params
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    pub(crate) fn boundary(&self) -> Option<&str> {
        self.param("boundary")
    }

    pub(crate) fn charset(&self) -> Option<&str> {
        self.param("charset")
    }

    /// MIME Sniffing Standard §4.6 "serialize a MIME type".
    pub(crate) fn serialize(&self) -> String {
        let mut out = self.essence.clone();
        for (name, value) in &self.params {
            out.push(';');
            out.push_str(name);
            out.push('=');
            if value.is_empty() || !is_http_token(value) {
                out.push('"');
                for ch in value.chars() {
                    if ch == '"' || ch == '\\' {
                        out.push('\\');
                    }
                    out.push(ch);
                }
                out.push('"');
            } else {
                out.push_str(value);
            }
        }
        out
    }
}

/// WHATWG XHR §4.5.7 step 4.6: if `raw` parses as a MIME type with a `charset`
/// parameter whose value is not ASCII case-insensitively `"UTF-8"`, replaces
/// that parameter value with `"UTF-8"` and returns the serialized MIME type.
pub(crate) fn replace_mime_charset_utf8(raw: &str) -> Option<String> {
    let mut parsed = parse_mime_type(raw)?;
    let entry = parsed.params.iter_mut().find(|(k, _)| k == "charset")?;
    if entry.1.eq_ignore_ascii_case("utf-8") {
        return None;
    }
    "UTF-8".clone_into(&mut entry.1);
    Some(parsed.serialize())
}

/// MIME Sniffing Standard §4.4 "parse a MIME type".
pub(crate) fn parse_mime_type(input: &str) -> Option<ParsedMimeType> {
    let trimmed = trim_http_whitespace(input);
    let (ty, rest) = trimmed.split_once('/')?;
    if !is_http_token(ty) {
        return None;
    }
    let (subtype_raw, params_raw) = match rest.split_once(';') {
        Some((sub, params)) => (sub, params),
        None => (rest, ""),
    };
    let subtype = subtype_raw.trim_end_matches(['\t', '\n', '\r', ' ']);
    if !is_http_token(subtype) {
        return None;
    }
    let essence = format!(
        "{}/{}",
        ty.to_ascii_lowercase(),
        subtype.to_ascii_lowercase()
    );

    let mut params: Vec<(String, String)> = Vec::new();
    let bytes = params_raw.as_bytes();
    let mut pos = 0usize;
    while pos < bytes.len() {
        while bytes.get(pos).copied().is_some_and(is_http_whitespace) {
            pos = pos.saturating_add(1);
        }
        let name_start = pos;
        while let Some(&b) = bytes.get(pos) {
            if b == b';' || b == b'=' {
                break;
            }
            pos = pos.saturating_add(1);
        }
        let param_name = params_raw[name_start..pos].to_ascii_lowercase();
        match bytes.get(pos).copied() {
            Some(b';') => {
                pos = pos.saturating_add(1);
                continue;
            }
            Some(b'=') => {
                pos = pos.saturating_add(1);
            }
            _ => break,
        }
        if pos >= bytes.len() {
            break;
        }
        let param_value = if bytes.get(pos) == Some(&b'"') {
            pos = pos.saturating_add(1);
            let mut val = String::new();
            while let Some(&b) = bytes.get(pos) {
                if b == b'"' {
                    pos = pos.saturating_add(1);
                    break;
                }
                if b == b'\\' {
                    pos = pos.saturating_add(1);
                    if let Some(ch) = params_raw[pos..].chars().next() {
                        val.push(ch);
                        pos = pos.saturating_add(ch.len_utf8());
                    } else {
                        val.push('\\');
                        break;
                    }
                    continue;
                }
                let ch = params_raw[pos..].chars().next()?;
                val.push(ch);
                pos = pos.saturating_add(ch.len_utf8());
            }
            while let Some(&b) = bytes.get(pos) {
                pos = pos.saturating_add(1);
                if b == b';' {
                    break;
                }
            }
            val
        } else {
            let val_start = pos;
            while let Some(&b) = bytes.get(pos) {
                if b == b';' {
                    break;
                }
                pos = pos.saturating_add(1);
            }
            let raw = &params_raw[val_start..pos];
            if bytes.get(pos) == Some(&b';') {
                pos = pos.saturating_add(1);
            }
            let cleaned = raw.trim_end_matches(['\t', '\n', '\r', ' ']);
            if cleaned.is_empty() {
                continue;
            }
            cleaned.to_owned()
        };
        if is_http_token(&param_name)
            && is_http_quoted_string_token_value(&param_value)
            && !params.iter().any(|(seen, _)| seen == &param_name)
        {
            params.push((param_name, param_value));
        }
    }
    Some(ParsedMimeType { essence, params })
}

/// Fetch Standard §2.2.5 "extract a MIME type" over all `Content-Type` header
/// values in order, preserving the last non-empty `charset` when a subsequent
/// header keeps the same essence (per step 11.4).
pub(crate) fn extract_mime_type(values: &[&str]) -> Option<ParsedMimeType> {
    let mut mime_type: Option<ParsedMimeType> = None;
    let mut charset: Option<String> = None;
    for value in values {
        let Some(mut parsed) = parse_mime_type(value) else {
            continue;
        };
        if parsed.essence == "*/*" {
            continue;
        }
        let same_essence = mime_type
            .as_ref()
            .is_some_and(|prev| prev.essence == parsed.essence);
        if let Some(cs) = parsed.charset() {
            charset = Some(cs.to_owned());
        } else if same_essence && let Some(prev_cs) = charset.as_ref() {
            parsed.params.push(("charset".to_owned(), prev_cs.clone()));
        } else {
            charset = None;
        }
        mime_type = Some(parsed);
    }
    mime_type
}

fn parse_error() -> ApiError {
    ApiError::type_error("Failed to parse body as FormData.")
}

/// Parses a Fetch `Request`/`Response` body into a new `dom::FormData` per
/// Fetch Standard §5.2 ("package data").
pub(crate) fn parse_body_form_data<'gc>(
    cx: &ApiCx<'_, 'gc>,
    content_type_values: &[&str],
    bytes: &[u8],
) -> Result<Gc<'gc, FormData>, ApiError> {
    let mime = extract_mime_type(content_type_values).ok_or_else(parse_error)?;
    match mime.essence.as_str() {
        "application/x-www-form-urlencoded" => {
            let form_data = cx.create_form_data();
            // `url::form_urlencoded::parse` implements URL Standard §5.1
            // (UTF-8 decode without BOM, skipping empty `&`-separated runs).
            for (name, value) in url::form_urlencoded::parse(bytes) {
                cx.form_data_append(
                    form_data,
                    &name,
                    FormDataValue::String(DomString::new(&value)),
                );
            }
            Ok(form_data)
        }
        "multipart/form-data" => {
            let boundary = mime.boundary().ok_or_else(parse_error)?;
            let parsed = parse_multipart(bytes, boundary).ok_or_else(parse_error)?;
            let form_data = cx.create_form_data();
            let now = crate::file_reader::now_blink_time();
            for (name, value) in parsed {
                let entry_val = match value {
                    SerializedValue::String(s) => FormDataValue::String(DomString::new(&s)),
                    SerializedValue::File {
                        name: filename,
                        content_type,
                        bytes: file_bytes,
                    } => {
                        let blob_data =
                            BlobData::new(file_bytes, content_type).with_file(FileInfo {
                                name: filename,
                                last_modified: now,
                            });
                        FormDataValue::File(cx.create_blob(blob_data))
                    }
                };
                cx.form_data_append(form_data, &name, entry_val);
            }
            Ok(form_data)
        }
        _ => Err(parse_error()),
    }
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn skip_transport_padding(bytes: &[u8], mut pos: usize) -> usize {
    while matches!(bytes.get(pos), Some(b' ' | b'\t')) {
        pos = pos.saturating_add(1);
    }
    pos
}

/// Parses a `Content-Disposition` header value inside a `multipart/form-data`
/// part, returning `(name, optional_filename)`.
///
/// Quoted parameter values stop at the next `"` without backslash unescaping
/// (matching Blink's `FormDataBytesConsumer` and HTML's `%22` escaping rule so
/// filenames containing `\` round-trip intact).
fn parse_content_disposition(raw: &[u8]) -> Option<(String, Option<String>)> {
    let (disp_type, rest) = match raw.iter().position(|&b| b == b';') {
        Some(idx) => (&raw[..idx], &raw[idx.saturating_add(1)..]),
        None => (raw, &[][..]),
    };
    if !trim_ows_bytes(disp_type).eq_ignore_ascii_case(b"form-data") {
        return None;
    }

    let mut name: Option<String> = None;
    let mut filename: Option<String> = None;
    let mut pos = 0usize;
    while pos < rest.len() {
        pos = skip_transport_padding(rest, pos);
        if pos >= rest.len() {
            break;
        }
        if rest.get(pos) == Some(&b';') {
            pos = pos.saturating_add(1);
            continue;
        }
        let key_start = pos;
        while let Some(&b) = rest.get(pos) {
            if b == b'=' || b == b';' {
                break;
            }
            pos = pos.saturating_add(1);
        }
        let key = trim_ows_bytes(&rest[key_start..pos]);
        if rest.get(pos) != Some(&b'=') {
            if rest.get(pos) == Some(&b';') {
                pos = pos.saturating_add(1);
            }
            continue;
        }
        pos = skip_transport_padding(rest, pos.saturating_add(1));

        let val_bytes = if rest.get(pos) == Some(&b'"') {
            pos = pos.saturating_add(1);
            let start = pos;
            let close = rest[start..].iter().position(|&b| b == b'"')?;
            let slice = &rest[start..start.saturating_add(close)];
            pos = start.saturating_add(close).saturating_add(1);
            pos = skip_transport_padding(rest, pos);
            if pos < rest.len() {
                if rest.get(pos) != Some(&b';') {
                    return None;
                }
                pos = pos.saturating_add(1);
            }
            slice
        } else {
            let start = pos;
            while let Some(&b) = rest.get(pos) {
                if b == b';' {
                    break;
                }
                pos = pos.saturating_add(1);
            }
            let slice = trim_ows_bytes(&rest[start..pos]);
            if rest.get(pos) == Some(&b';') {
                pos = pos.saturating_add(1);
            }
            slice
        };

        if key.eq_ignore_ascii_case(b"name") && name.is_none() {
            name = Some(String::from_utf8_lossy(val_bytes).into_owned());
        } else if key.eq_ignore_ascii_case(b"filename") && filename.is_none() {
            filename = Some(String::from_utf8_lossy(val_bytes).into_owned());
        }
    }

    Some((name?, filename))
}

/// Strict RFC 7578 / RFC 2046 `multipart/form-data` parser matching Fetch's
/// `formData()` validation rules.
pub(crate) fn parse_multipart(
    bytes: &[u8],
    boundary: &str,
) -> Option<Vec<(String, SerializedValue)>> {
    if boundary.is_empty() {
        return None;
    }
    let mut dash_boundary = Vec::with_capacity(boundary.len().saturating_add(2));
    dash_boundary.extend_from_slice(b"--");
    dash_boundary.extend_from_slice(boundary.as_bytes());

    if !bytes.starts_with(&dash_boundary) {
        return None;
    }

    let mut crlf_dash_boundary = Vec::with_capacity(dash_boundary.len().saturating_add(2));
    crlf_dash_boundary.extend_from_slice(b"\r\n");
    crlf_dash_boundary.extend_from_slice(&dash_boundary);

    let mut pos = dash_boundary.len();
    let mut entries = Vec::new();

    loop {
        if bytes.get(pos..)?.starts_with(b"--") {
            pos = skip_transport_padding(bytes, pos.saturating_add(2));
            if pos == bytes.len() || bytes.get(pos..)?.starts_with(b"\r\n") {
                return Some(entries);
            }
            return None;
        }
        pos = skip_transport_padding(bytes, pos);
        if !bytes.get(pos..)?.starts_with(b"\r\n") {
            return None;
        }
        pos = pos.saturating_add(2);

        let mut disposition: Option<&[u8]> = None;
        let mut part_content_type: Option<&[u8]> = None;
        loop {
            let line_rel = find_subslice(bytes.get(pos..)?, b"\r\n")?;
            let line = &bytes[pos..pos.saturating_add(line_rel)];
            pos = pos.saturating_add(line_rel).saturating_add(2);
            if line.is_empty() {
                break;
            }
            if line.contains(&b'\r') || line.contains(&b'\n') {
                return None;
            }
            let colon = line.iter().position(|&b| b == b':')?;
            let header_name = &line[..colon];
            if header_name.is_empty() || !header_name.iter().copied().all(is_http_token_byte) {
                return None;
            }
            let header_value = trim_ows_bytes(&line[colon.saturating_add(1)..]);
            if header_name.eq_ignore_ascii_case(b"content-disposition") && disposition.is_none() {
                disposition = Some(header_value);
            } else if header_name.eq_ignore_ascii_case(b"content-type")
                && part_content_type.is_none()
            {
                part_content_type = Some(header_value);
            }
        }

        let (name, filename) = parse_content_disposition(disposition?)?;

        let mut search = pos;
        let part_end = loop {
            let rel = find_subslice(bytes.get(search..)?, &crlf_dash_boundary)?;
            let candidate = search.saturating_add(rel);
            let after = candidate.saturating_add(crlf_dash_boundary.len());
            let tail = bytes.get(after..)?;
            let padded = skip_transport_padding(bytes, after);
            if tail.starts_with(b"--") || bytes.get(padded..)?.starts_with(b"\r\n") {
                break candidate;
            }
            search = candidate.saturating_add(1);
        };

        let body = &bytes[pos..part_end];
        pos = part_end.saturating_add(crlf_dash_boundary.len());

        let value = match filename {
            Some(fname) => {
                let content_type = match part_content_type {
                    Some(raw_ct) => crate::blob::normalize_type(&String::from_utf8_lossy(raw_ct)),
                    None => "text/plain".to_owned(),
                };
                SerializedValue::File {
                    name: fname,
                    content_type,
                    bytes: body.to_vec(),
                }
            }
            // Non-file parts are decoded as UTF-8 without stripping a leading
            // BOM, ignoring any part `Content-Type` charset parameter.
            None => SerializedValue::String(String::from_utf8_lossy(body).into_owned()),
        };
        entries.push((name, value));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boundary_matches_blink_format() {
        let b1 = generate_boundary();
        let b2 = generate_boundary();
        assert!(b1.starts_with("----WebKitFormBoundary"));
        assert_eq!(b1.len(), "----WebKitFormBoundary".len() + 16);
        assert!(
            b1["----WebKitFormBoundary".len()..]
                .bytes()
                .all(|b| b.is_ascii_alphanumeric())
        );
        assert_ne!(b1, b2);
    }

    #[test]
    fn normalize_newlines_handles_all_endings() {
        assert!(matches!(
            normalize_newlines_crlf("plain\r\ntext"),
            Cow::Borrowed(_)
        ));
        assert_eq!(
            normalize_newlines_crlf("a\nb\rc\r\nd\r\re\n\n"),
            "a\r\nb\r\nc\r\nd\r\n\r\ne\r\n\r\n"
        );
    }

    #[test]
    fn multipart_escaping_and_empty_serialization() {
        assert_eq!(
            serialize_multipart(&[], encoding_rs::UTF_8, "B"),
            b"--B--\r\n"
        );
        let entries = vec![
            (
                "n\ra\n\"m".to_owned(),
                SerializedValue::String("v\ra\nb\r\nc".to_owned()),
            ),
            (
                "f".to_owned(),
                SerializedValue::File {
                    name: "x\ry\n\"z".to_owned(),
                    content_type: String::new(),
                    bytes: b"bin".to_vec(),
                },
            ),
        ];
        let out = serialize_multipart(&entries, encoding_rs::UTF_8, "B");
        let expected = concat!(
            "--B\r\n",
            "Content-Disposition: form-data; name=\"n%0D%0Aa%0D%0A%22m\"\r\n",
            "\r\n",
            "v\r\na\r\nb\r\nc\r\n",
            "--B\r\n",
            "Content-Disposition: form-data; name=\"f\"; filename=\"x%0Dy%0A%22z\"\r\n",
            "Content-Type: application/octet-stream\r\n",
            "\r\n",
            "bin\r\n",
            "--B--\r\n",
        );
        assert_eq!(out, expected.as_bytes());
    }

    #[test]
    fn urlencoded_and_text_plain_legacy_encodings() {
        let entries = vec![
            (
                "a b*".to_owned(),
                SerializedValue::String("1+2\n3".to_owned()),
            ),
            ("u".to_owned(), SerializedValue::String("é🌟".to_owned())),
        ];
        assert_eq!(
            serialize_urlencoded(&entries, encoding_rs::WINDOWS_1252),
            "a+b*=1%2B2%0D%0A3&u=%E9%26%23127775%3B"
        );
        // UTF-16LE maps to UTF-8 via `output_encoding`.
        assert_eq!(
            serialize_urlencoded(
                &[("k".to_owned(), SerializedValue::String("星".to_owned()))],
                encoding_rs::UTF_16LE
            ),
            "k=%E6%98%9F"
        );
        // ISO-2022-JP returns to ASCII before entities and at EOF.
        let iso = serialize_urlencoded(
            &[("k".to_owned(), SerializedValue::String("あ🌟".to_owned()))],
            encoding_rs::ISO_2022_JP,
        );
        assert_eq!(iso, "k=%1B%24B%24%22%1B%28B%26%23127775%3B");

        let plain = serialize_text_plain(
            &[
                ("k".to_owned(), SerializedValue::String("a\nb".to_owned())),
                (
                    "f".to_owned(),
                    SerializedValue::File {
                        name: "doc\n1\r2\n\r3.txt".to_owned(),
                        content_type: "text/plain".to_owned(),
                        bytes: b"ignored".to_vec(),
                    },
                ),
            ],
            encoding_rs::UTF_8,
        );
        assert_eq!(plain, b"k=a\r\nb\r\nf=doc\r\n1\r\n2\r\n\r\n3.txt\r\n");
        let file_url = serialize_urlencoded(
            &[(
                "a".to_owned(),
                SerializedValue::File {
                    name: "b\nc\rd\n\re".to_owned(),
                    content_type: "text/plain".to_owned(),
                    bytes: b"ignored".to_vec(),
                },
            )],
            encoding_rs::UTF_8,
        );
        assert_eq!(file_url, "a=b%0D%0Ac%0D%0Ad%0D%0A%0D%0Ae");
    }

    #[test]
    fn parse_multipart_valid_and_invalid_cases() {
        let bom_body = b"--b \t\r\nContent-Disposition: form-data; name=\"k\"\r\nContent-Type: text/plain; charset=latin1\r\n\r\n\xEF\xBB\xBFhi\r\n--b\r\nContent-Disposition: form-data; name=\"f\"; filename=\"a\\b.txt\"\r\n\r\nraw\r\n--b--";
        let parsed = parse_multipart(bom_body, "b").expect("valid multipart");
        assert_eq!(
            parsed,
            vec![
                (
                    "k".to_owned(),
                    SerializedValue::String("\u{FEFF}hi".to_owned())
                ),
                (
                    "f".to_owned(),
                    SerializedValue::File {
                        name: "a\\b.txt".to_owned(),
                        content_type: "text/plain".to_owned(),
                        bytes: b"raw".to_vec(),
                    }
                ),
            ]
        );

        assert_eq!(parse_multipart(b"--b--\r\n", "b"), Some(vec![]));
        assert_eq!(parse_multipart(b"--b--", "b"), Some(vec![]));

        for (boundary, body) in [
            ("", b"--\r\n".as_slice()),
            ("b", b"".as_slice()),
            ("b", b"--b--b--\r\n".as_slice()),
            ("b", b"--b\n--b--\r\n".as_slice()),
            ("b", b"--b\r--b--\r\n".as_slice()),
            ("b", b"--b\r\n\r\n\r\n--b--\r\n".as_slice()),
            ("b", b"--b\n_--b--\r\n".as_slice()),
            ("b", b"--b- ---b--\r\n".as_slice()),
            ("b--", b"--b--\r\n".as_slice()),
            (
                "b",
                b"--b\r\nContent-Disposition: attachment; name=\"x\"\r\n\r\nv\r\n--b--".as_slice(),
            ),
            (
                "b",
                b"--b\r\nContent-Disposition: form-data\r\n\r\nv\r\n--b--".as_slice(),
            ),
        ] {
            assert_eq!(
                parse_multipart(body, boundary),
                None,
                "expected reject for {boundary:?} / {body:?}"
            );
        }
    }

    #[test]
    fn parse_mime_type_extracts_quoted_and_unquoted_boundary() {
        let m1 = parse_mime_type("MULTIPART/FORM-DATA; Boundary=abc123").unwrap();
        assert_eq!(m1.essence, "multipart/form-data");
        assert_eq!(m1.boundary(), Some("abc123"));

        let m2 = parse_mime_type("multipart/form-data; boundary=\"a b;c\"").unwrap();
        assert_eq!(m2.boundary(), Some("a b;c"));

        // First parameter wins per MIME Sniffing §4.4.
        let m3 = parse_mime_type("multipart/form-data; boundary=first; boundary=second").unwrap();
        assert_eq!(m3.boundary(), Some("first"));
    }

    #[test]
    fn replace_mime_charset_utf8_rewrites_non_utf8_only() {
        assert_eq!(replace_mime_charset_utf8("text/plain"), None);
        assert_eq!(replace_mime_charset_utf8("text/plain; charset=utf-8"), None);
        assert_eq!(
            replace_mime_charset_utf8("Text/Plain; charset=iso-8859-1; foo=\"a b\"").as_deref(),
            Some("text/plain;charset=UTF-8;foo=\"a b\"")
        );
    }
}
