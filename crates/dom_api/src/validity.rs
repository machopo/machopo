//! HTML's constraint validation API
//! (https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#the-constraint-validation-api;
//! Blink's `ValidityState` and `ListedElement` / `HTMLFormElement` validation
//! bindings).

use dom::{EventFlags, NodeRef, NodeRoot, TargetRoot, ValidityState, names};
use elise::{Gc, Persistent};

use crate::typed::ScriptHost;
use crate::{ApiCx, ApiError, DomStr, dispatch};

/// `element.willValidate`: whether `element` is a candidate for constraint
/// validation.
pub(crate) fn will_validate<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
) -> Result<bool, ApiError> {
    Ok(cx.will_validate(this))
}

/// `element.validity`: the element's live `ValidityState` (`[SameObject]`).
pub(crate) fn validity<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
) -> Result<Gc<'gc, ValidityState>, ApiError> {
    Ok(cx.validity_state(this))
}

/// `element.validationMessage`: empty when not a candidate for constraint
/// validation or when valid; otherwise the custom message or Chrome's English
/// wording.
pub(crate) fn validation_message<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
) -> Result<DomStr<'gc>, ApiError> {
    Ok(DomStr::Owned(dom::DomString::from(
        cx.validation_message(this),
    )))
}

/// `HTMLInputElement.prototype.validationMessage`: evaluates any pending
/// `pattern` check through the script host when the input is a candidate for
/// constraint validation.
pub(crate) fn input_validation_message<H: ScriptHost>(
    host: &mut H,
    this: NodeRoot,
) -> Result<DomStr<'static>, ApiError> {
    if !host.read(|cx| cx.will_validate(this.get(cx.gc))) {
        return Ok(DomStr::Owned(dom::DomString::new("")));
    }
    ensure_pattern_evaluated(host, &this);
    let message = host.read(|cx| cx.validation_message(this.get(cx.gc)));
    Ok(DomStr::Owned(dom::DomString::from(message)))
}

/// Evaluates queued `<input pattern>` controls through `host`. When
/// `only_styled` is `true`, disconnected controls and controls in styled
/// documents without validity selectors stay queued lazily.
pub fn flush_pending_validity_patterns<H: ScriptHost>(host: &mut H, only_styled: bool) {
    let pending = host.read(|cx| {
        cx.take_pending_pattern_controls(only_styled)
            .into_iter()
            .map(|node| Persistent::new(cx.gc, node))
            .collect::<Vec<_>>()
    });
    for control in &pending {
        ensure_pattern_evaluated(host, control);
    }
}

fn ensure_pattern_evaluated<H: ScriptHost>(host: &mut H, control: &NodeRoot) {
    let pending = host.read(|cx| cx.pending_pattern_check(control.get(cx.gc)));
    let Some(pending) = pending else {
        return;
    };
    let outcome = host.match_validity_pattern(control, &pending);
    host.mutate(|cx| {
        let node = control.get(cx.gc);
        match outcome {
            dom::PatternOutcome::Matched => cx.set_pattern_result(node, false),
            dom::PatternOutcome::Mismatched => cx.set_pattern_result(node, true),
            dom::PatternOutcome::InvalidPattern(error) => {
                cx.store_invalid_pattern(node, &pending.pattern, &error);
            }
        }
    });
}

/// `element.setCustomValidity(error)`.
pub(crate) fn set_custom_validity<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
    error: &str,
) -> Result<(), ApiError> {
    cx.set_custom_validity(this, error);
    Ok(())
}

/// `element.checkValidity()`: returns `true` unless `this` is a candidate for
/// constraint validation that fails its constraints, in which case it fires a
/// cancelable, non-bubbling `invalid` event at `this` and returns `false`.
pub(crate) fn check_validity<H: ScriptHost>(
    host: &mut H,
    this: NodeRoot,
) -> Result<bool, ApiError> {
    if !host.read(|cx| cx.will_validate(this.get(cx.gc))) {
        return Ok(true);
    }
    ensure_pattern_evaluated(host, &this);
    let invalid = host.read(|cx| !cx.validity_valid(this.get(cx.gc)));
    if !invalid {
        return Ok(true);
    }
    fire_invalid_event(host, &this);
    Ok(false)
}

/// `HTMLFormElement.prototype.checkValidity()`: HTML's "statically validate the
/// constraints" (ignores `novalidate`, snapshots failing candidate controls in
/// tree order before firing `invalid` on each).
pub(crate) fn form_check_validity<H: ScriptHost>(
    host: &mut H,
    this: NodeRoot,
) -> Result<bool, ApiError> {
    let pending_controls = host.read(|cx| {
        cx.form_controls_needing_pattern(this.get(cx.gc))
            .into_iter()
            .map(|node| Persistent::new(cx.gc, node))
            .collect::<Vec<_>>()
    });
    for control in &pending_controls {
        ensure_pattern_evaluated(host, control);
    }
    let invalid_controls = host.read(|cx| {
        cx.form_invalid_controls(this.get(cx.gc))
            .into_iter()
            .map(|node| Persistent::new(cx.gc, node))
            .collect::<Vec<_>>()
    });
    if invalid_controls.is_empty() {
        return Ok(true);
    }
    for control in &invalid_controls {
        fire_invalid_event(host, control);
    }
    Ok(false)
}

fn fire_invalid_event<H: ScriptHost>(host: &mut H, control: &NodeRoot) {
    let target = TargetRoot::Node(control.clone());
    let event = host.mutate(|cx| {
        let node = control.get(cx.gc);
        let window = cx.target_window(dom::TargetRef::Node(node));
        let event = cx.create_event(
            names::event::INVALID,
            EventFlags {
                bubbles: false,
                cancelable: true,
                composed: false,
                trusted: true,
            },
            window.map(|w| cx.window_context(w)),
        );
        Persistent::new(cx.gc, event)
    });
    dispatch(host, &target, &event);
}

pub(crate) fn value_missing<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, ValidityState>,
) -> Result<bool, ApiError> {
    Ok(cx
        .validity_flags(cx.validity_state_element(this))
        .value_missing)
}

pub(crate) fn type_mismatch<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, ValidityState>,
) -> Result<bool, ApiError> {
    Ok(cx
        .validity_flags(cx.validity_state_element(this))
        .type_mismatch)
}

pub(crate) fn pattern_mismatch<H: ScriptHost>(
    host: &mut H,
    this: Persistent<ValidityState>,
) -> Result<bool, ApiError> {
    let element =
        host.read(|cx| Persistent::new(cx.gc, cx.validity_state_element(this.get(cx.gc))));
    ensure_pattern_evaluated(host, &element);
    Ok(host.read(|cx| cx.validity_flags(element.get(cx.gc)).pattern_mismatch))
}

pub(crate) fn too_long<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, ValidityState>,
) -> Result<bool, ApiError> {
    Ok(cx.validity_flags(cx.validity_state_element(this)).too_long)
}

pub(crate) fn too_short<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, ValidityState>,
) -> Result<bool, ApiError> {
    Ok(cx.validity_flags(cx.validity_state_element(this)).too_short)
}

pub(crate) fn range_underflow<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, ValidityState>,
) -> Result<bool, ApiError> {
    Ok(cx
        .validity_flags(cx.validity_state_element(this))
        .range_underflow)
}

pub(crate) fn range_overflow<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, ValidityState>,
) -> Result<bool, ApiError> {
    Ok(cx
        .validity_flags(cx.validity_state_element(this))
        .range_overflow)
}

pub(crate) fn step_mismatch<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, ValidityState>,
) -> Result<bool, ApiError> {
    Ok(cx
        .validity_flags(cx.validity_state_element(this))
        .step_mismatch)
}

pub(crate) fn bad_input<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, ValidityState>,
) -> Result<bool, ApiError> {
    Ok(cx.validity_flags(cx.validity_state_element(this)).bad_input)
}

pub(crate) fn custom_error<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, ValidityState>,
) -> Result<bool, ApiError> {
    Ok(cx
        .validity_flags(cx.validity_state_element(this))
        .custom_error)
}

pub(crate) fn valid<H: ScriptHost>(
    host: &mut H,
    this: Persistent<ValidityState>,
) -> Result<bool, ApiError> {
    let element =
        host.read(|cx| Persistent::new(cx.gc, cx.validity_state_element(this.get(cx.gc))));
    ensure_pattern_evaluated(host, &element);
    Ok(host.read(|cx| cx.validity_valid(element.get(cx.gc))))
}
