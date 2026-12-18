//! CSSOM's `CSS` namespace (Blink's `core/css/dom_window_css.cc`):
//! `supports()`, `escape()`, and `registerProperty()`. Chrome's also has
//! Typed OM's unit functions (`CSS.px()`), which machopo doesn't.

use std::sync::Arc;

use css::{PropertyRegistration, PropertyRegistrationError};
use dom::Window;
use elise::Gc;

use crate::exception::{DomException, ExceptionName};
use crate::interfaces::PropertyDefinition;
use crate::typed::DomStr;
use crate::{ApiCx, ApiError};

/// `supports(property, value)`: whether `value` is one of `property`'s.
pub(crate) fn supports_declaration<'gc>(
    _: &ApiCx<'_, 'gc>,
    property: &str,
    value: &str,
) -> Result<bool, ApiError> {
    Ok(css::supports_declaration(property, value))
}

/// `supports(conditionText)`: whether the `@supports` condition holds.
pub(crate) fn supports_condition<'gc>(
    _: &ApiCx<'_, 'gc>,
    condition: &str,
) -> Result<bool, ApiError> {
    Ok(css::supports_condition(condition))
}

/// `escape(ident)`: `ident` serialized as an identifier.
pub(crate) fn escape<'gc>(_: &ApiCx<'_, 'gc>, ident: &str) -> Result<DomStr<'gc>, ApiError> {
    Ok(DomStr::fresh(css::escape_identifier(ident)))
}

/// `CSS.registerProperty(definition)` (CSS Properties and Values API Level 1
/// § 2.3; Blink's `PropertyRegistration::registerProperty`).
pub(crate) fn register_property<'gc>(
    cx: &ApiCx<'_, 'gc>,
    window: Option<Gc<'gc, Window>>,
    definition: &PropertyDefinition,
) -> Result<(), ApiError> {
    let Some(inherits) = definition.inherits else {
        return Err(ApiError::type_error(
            "Failed to read the 'inherits' property from 'PropertyDefinition': Required member is undefined.",
        ));
    };
    let Some(name) = &definition.name else {
        return Err(ApiError::type_error(
            "Failed to read the 'name' property from 'PropertyDefinition': Required member is undefined.",
        ));
    };
    let Some(window) = window else {
        return Ok(());
    };
    let document = cx.window_document(window);
    let url_context = cx
        .document_url(document)
        .zip(cx.document_base_url(document))
        .map(|(href, base)| {
            css::UrlContext::new(base, &href.to_str())
                .with_referrer_policy(cx.document_referrer_policy(document))
        });

    let initial_value = definition.initialValue.as_ref().map(|v| v.0.as_str());
    let registration = PropertyRegistration::new(
        &name.0,
        &definition.syntax,
        inherits,
        initial_value,
        url_context.as_ref(),
    )
    .map_err(|error| {
        let message = match error {
            PropertyRegistrationError::InvalidName => {
                "Failed to execute 'registerProperty' on 'CSS': Custom property names must start with '--'."
            }
            PropertyRegistrationError::InvalidSyntax => {
                "Failed to execute 'registerProperty' on 'CSS': The syntax provided is not a valid syntax string."
            }
            PropertyRegistrationError::MissingInitialValue => {
                "Failed to execute 'registerProperty' on 'CSS': An initial value must be provided for non-universal syntax."
            }
            PropertyRegistrationError::InvalidInitialValue => {
                "Failed to execute 'registerProperty' on 'CSS': The initial value provided does not parse for the given syntax."
            }
        };
        ApiError::Dom(DomException {
            name: ExceptionName::Syntax,
            message: message.to_owned(),
        })
    })?;

    if !cx.register_custom_property(document, Arc::new(registration)) {
        return Err(ApiError::Dom(DomException {
            name: ExceptionName::InvalidModification,
            message: format!(
                "Failed to execute 'registerProperty' on 'CSS': The name '{}' has already been registered.",
                name.0
            ),
        }));
    }
    Ok(())
}
