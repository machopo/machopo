//! WebDriver's user prompt handler: what becomes of a dialog
//! (`alert()`, `confirm()`, `prompt()`) that is open as a command comes
//! that isn't about dialogs, as the session's `unhandledPromptBehavior`
//! says.

use std::collections::HashMap;

use serde_json::Value;

/// The spec's prompt handler configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PromptHandler {
    /// The dialog closes, accepted or not; `None` (`ignore`): it stays.
    pub accept: Option<bool>,
    /// The command fails with `unexpected alert open`.
    pub notify: bool,
}

/// What a session does if it says nothing: `dismiss and notify`.
const DEFAULT: PromptHandler = PromptHandler {
    accept: Some(false),
    notify: true,
};

impl PromptHandler {
    /// One of the spec's known prompt handlers.
    fn from_name(name: &str) -> Option<Self> {
        let (accept, notify) = match name {
            "accept" => (Some(true), false),
            "accept and notify" => (Some(true), true),
            "dismiss" => (Some(false), false),
            "dismiss and notify" => (Some(false), true),
            "ignore" => (None, true),
            _ => return None,
        };
        Some(Self { accept, notify })
    }
}

/// A session's handlers, by the kind of dialog.
#[derive(Debug, Default)]
pub struct UserPromptHandler {
    by_kind: HashMap<String, PromptHandler>,
    /// For the kinds that have none of their own.
    fallback: Option<PromptHandler>,
}

impl UserPromptHandler {
    /// As the capability says: one handler's name for every kind, or an
    /// object of them, by the kind's name or `default`. The `webdriver`
    /// crate has refused any other value.
    pub fn from_capability(value: Option<&Value>) -> Self {
        let handler = |value: &Value| value.as_str().and_then(PromptHandler::from_name);
        match value {
            Some(Value::Object(handlers)) => Self {
                by_kind: handlers
                    .iter()
                    .filter_map(|(kind, name)| Some((kind.clone(), handler(name)?)))
                    .collect(),
                fallback: handlers.get("default").and_then(handler),
            },
            Some(name) => Self {
                by_kind: HashMap::new(),
                fallback: handler(name),
            },
            None => Self::default(),
        }
    }

    /// The spec's "get the prompt handler" with `kind`: `alert`, `confirm`
    /// or `prompt`.
    pub fn of(&self, kind: &str) -> PromptHandler {
        self.by_kind
            .get(kind)
            .copied()
            .or(self.fallback)
            .unwrap_or(DEFAULT)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn of(capability: Value, kind: &str) -> (Option<bool>, bool) {
        let handler = UserPromptHandler::from_capability(Some(&capability)).of(kind);
        (handler.accept, handler.notify)
    }

    #[test]
    fn one_name_is_every_kinds() {
        for kind in ["alert", "confirm", "prompt"] {
            assert_eq!(of(json!("accept"), kind), (Some(true), false));
            assert_eq!(of(json!("accept and notify"), kind), (Some(true), true));
            assert_eq!(of(json!("dismiss"), kind), (Some(false), false));
            assert_eq!(of(json!("dismiss and notify"), kind), (Some(false), true));
            assert_eq!(of(json!("ignore"), kind), (None, true));
            let unsaid = UserPromptHandler::from_capability(None).of(kind);
            assert_eq!((unsaid.accept, unsaid.notify), (Some(false), true));
        }
    }

    #[test]
    fn a_kind_may_have_its_own() {
        let some = json!({ "alert": "accept", "default": "ignore" });
        assert_eq!(of(some.clone(), "alert"), (Some(true), false));
        assert_eq!(of(some, "confirm"), (None, true));
        // With no `default`, what a session that says nothing does.
        let one = json!({ "prompt": "accept" });
        assert_eq!(of(one.clone(), "prompt"), (Some(true), false));
        assert_eq!(of(one, "alert"), (Some(false), true));
    }
}
