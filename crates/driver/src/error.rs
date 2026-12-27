//! A command's failure, as WebDriver answers it: an HTTP status and
//! `{"value": {"error", "message", "stacktrace"}}`. The spec's errors come
//! from the `webdriver` crate's `ErrorStatus`; chromedriver's `tab crashed`
//! and `disconnected`, which the spec doesn't have, are the driver's own:
//! wptrunner records a test as a crash on either.

use std::borrow::Cow;

use hyper::StatusCode;
use serde_json::{Value, json};
use webdriver::error::{ErrorStatus, WebDriverError};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub status: StatusCode,
    pub error: Cow<'static, str>,
    pub message: String,
    /// The spec's "error data dictionary": an unexpected dialog's text.
    pub data: Option<Value>,
    /// A dialog that opened as the command ran keeps it from its end.
    pub dialog_opened: bool,
}

pub type Result<T> = std::result::Result<T, Failure>;

impl Failure {
    pub fn new(error: ErrorStatus, message: impl Into<String>) -> Self {
        // The crate's `http` is the one hyper uses. It has `unable to
        // capture screen` as 400; the spec's is 500.
        let status = match error {
            ErrorStatus::UnableToCaptureScreen => StatusCode::INTERNAL_SERVER_ERROR,
            _ => error.http_status(),
        };
        Self {
            status,
            error: Cow::Borrowed(error.error_code()),
            message: message.into(),
            data: None,
            dialog_opened: false,
        }
    }

    /// A dialog that says `text` is open, which the command isn't about: the
    /// spec's "annotated unexpected alert open error", its message
    /// chromedriver's.
    pub fn unexpected_alert_open(text: &str) -> Self {
        Self {
            data: Some(json!({ "text": text })),
            ..Self::new(
                ErrorStatus::UnexpectedAlertOpen,
                format!("{{Alert text : {text}}}"),
            )
        }
    }

    /// The tab's renderer has gone (the browser stays): chromedriver's.
    pub fn tab_crashed() -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            error: Cow::Borrowed("tab crashed"),
            message: "the tab's renderer has gone".into(),
            data: None,
            dialog_opened: false,
        }
    }

    /// The browser has gone: chromedriver's.
    pub fn disconnected() -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            error: Cow::Borrowed("disconnected"),
            message: "machopo has ended".into(),
            data: None,
            dialog_opened: false,
        }
    }

    /// The answer's body.
    pub fn body(&self) -> String {
        let mut value = json!({
            "error": self.error,
            "message": self.message,
            "stacktrace": "",
        });
        if let Some(data) = &self.data {
            value["data"] = data.clone();
        }
        json!({ "value": value }).to_string()
    }
}

impl From<WebDriverError> for Failure {
    fn from(e: WebDriverError) -> Self {
        Self::new(e.error, e.message.into_owned())
    }
}
