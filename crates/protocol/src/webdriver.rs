//! WebDriver's work in a renderer: running script, its values
//! as JSON, element references, finding elements and reading them. The
//! browser hands it over as `RendererMsg::WebDriver` and gets
//! `RendererHostMsg::WebDriverReply` back. Chromium's chromedriver does
//! this work in JS it injects into the page (`call_function.js`, through
//! `Runtime.callFunctionOn`); machopo's renderer does it natively, as
//! Ladybird's WebContent does.
//!
//! Values cross in JSON's shape, with what WebDriver's JSON has references
//! for kept apart: an element as its reference's id, and a child frame's
//! window as its frame's, which only the renderer reads; the tab's window
//! as just that, since the renderer doesn't know its tab, and the browser,
//! which does, gives its handle.
//!
//! The work is done in a frame of the tab: the top-level one, or a child
//! frame by its id. The driver's id of a frame is the browser's (its
//! `DevToolsFrameToken`, Chromium's frame id), which stays the frame's as
//! it navigates, into another renderer too: the browser finds the renderer
//! the frame's document is in now and hands the work to it. What goes
//! between the browser and that renderer names frames as the renderer
//! does: the frame its documents hang from (its local root) by no id, one
//! below by its `LocalFrameToken`, and a child whose document is in
//! another renderer by its proxy's `RemoteFrameToken`
//! ([`WebDriverValue::RemoteFrame`]); the browser changes each for the
//! frame's id on the way.

use base::numerics::saturated_cast;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::MaxWireLen;

/// The key of a web element reference (WebDriver's "web element
/// identifier").
pub const ELEMENT_KEY: &str = "element-6066-11e4-a52e-4f735466cecf";
/// The key of a shadow root reference.
pub const SHADOW_ROOT_KEY: &str = "shadow-6066-11e4-a52e-4f735466cecf";
/// The key of a web window reference.
pub const WINDOW_KEY: &str = "window-fcc6-11e5-b4f8-330a88ab9d7f";
/// The key of a web frame reference.
pub const FRAME_KEY: &str = "frame-075b-4da1-b6ba-e579c2d3230a";

/// Maximum container nesting depth of a [`WebDriverValue`].
///
/// Each nested [`WebDriverValue::Object`] consumes 3 levels in `ipc::codec`
/// (`enum` + `Vec` + 2-tuple `(String, WebDriverValue)`), plus 4–5 levels for
/// the outer IPC message envelope (`Routed` + message + reply/args), so 32
/// nested containers stay at `<= 101` codec depth (leaving 27 levels of margin
/// below `ipc::codec::MAX_DEPTH = 128`).
pub const MAX_WEBDRIVER_VALUE_DEPTH: usize = 32;

/// A value in JSON's shape, with references apart.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, MaxWireLen)]
pub enum WebDriverValue {
    Null,
    Bool(bool),
    Number(f64),
    String(#[wire_len(legacy_unbounded)] String),
    Array(#[wire_len(legacy_unbounded)] Vec<WebDriverValue>),
    /// An object's properties, in order.
    Object(#[wire_len(legacy_unbounded)] Vec<(String, WebDriverValue)>),
    /// A web element reference: its id.
    Element(#[wire_len(legacy_unbounded)] String),
    /// The tab's top-level window.
    Window,
    /// A child frame's window (a web frame reference): its frame's id.
    Frame(#[wire_len(legacy_unbounded)] String),
    /// From a renderer only: a child frame whose document is in another
    /// renderer, by the token its proxy has in the one that says so. The
    /// browser makes a [`WebDriverValue::Frame`] of it.
    RemoteFrame(#[wire_len(legacy_unbounded)] String),
}

/// What the renderer does for WebDriver, in a frame of the tab.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, MaxWireLen)]
#[wire_len(check_message_limit)]
pub enum WebDriverCommand {
    /// Execute Script (`is_async`: Execute Async Script): `body` as a
    /// function body, called with `args`; its result once it settles.
    /// @boundary size=legacy-unbounded; reply=RendererHostMsg::WebDriverReply; auth=browser->renderer
    ExecuteScript {
        #[wire_len(legacy_unbounded)]
        body: String,
        #[wire_len(legacy_unbounded)]
        args: Vec<WebDriverValue>,
        is_async: bool,
    },
    /// Find Element(s): the elements `value` picks, in tree order, among
    /// the document's descendants or `from`'s.
    /// @boundary size=legacy-unbounded; reply=RendererHostMsg::WebDriverReply; auth=browser->renderer
    FindElements {
        using: Locator,
        #[wire_len(legacy_unbounded)]
        value: String,
        #[wire_len(legacy_unbounded)]
        from: Option<String>,
    },
    /// Get Element Rect: `{x, y, width, height}`.
    /// @boundary size=legacy-unbounded; reply=RendererHostMsg::WebDriverReply; auth=browser->renderer
    ElementRect {
        #[wire_len(legacy_unbounded)]
        element: String,
    },
    /// Get Element Tag Name.
    /// @boundary size=legacy-unbounded; reply=RendererHostMsg::WebDriverReply; auth=browser->renderer
    ElementTagName {
        #[wire_len(legacy_unbounded)]
        element: String,
    },
    /// Get Element Attribute: a string, or null.
    /// @boundary size=legacy-unbounded; reply=RendererHostMsg::WebDriverReply; auth=browser->renderer
    ElementAttribute {
        #[wire_len(legacy_unbounded)]
        element: String,
        #[wire_len(legacy_unbounded)]
        name: String,
    },
    /// Get Element Property.
    /// @boundary size=legacy-unbounded; reply=RendererHostMsg::WebDriverReply; auth=browser->renderer
    ElementProperty {
        #[wire_len(legacy_unbounded)]
        element: String,
        #[wire_len(legacy_unbounded)]
        name: String,
    },
    /// Switch To Frame: the child frame `window[index]` is, or the iframe
    /// `element`'s, as a [`WebDriverValue::Frame`] (or `RemoteFrame`); with
    /// neither, the frame itself (`Window` for the renderer's top one), for
    /// checking it is still there.
    /// @boundary size=legacy-unbounded; reply=RendererHostMsg::WebDriverReply; auth=browser->renderer
    SwitchToFrame {
        index: Option<u16>,
        #[wire_len(legacy_unbounded)]
        element: Option<String>,
    },
    /// Element Click's work before the click: scrolls the element into
    /// view; `{x, y}`, its in-view center point in the top-level
    /// viewport's CSS px, where the pointer goes. With
    /// `in_view_center_only`, Perform Actions' element origin: WebDriver's
    /// in-view center point, in the CSS px of the viewport of the
    /// element's frame (outside it if the element is), the page not
    /// scrolled and what else would get a click not checked; "move target
    /// out of bounds" if the element has no box.
    /// @boundary size=legacy-unbounded; reply=RendererHostMsg::WebDriverReply; auth=browser->renderer
    ElementClickPoint {
        #[wire_len(legacy_unbounded)]
        element: String,
        in_view_center_only: bool,
    },
    /// Take Element Screenshot's: scrolls the element into view;
    /// `{x, y, width, height}`, the part of it in the top-level viewport,
    /// in its CSS px.
    /// @boundary size=legacy-unbounded; reply=RendererHostMsg::WebDriverReply; auth=browser->renderer
    ElementScreenshotRect {
        #[wire_len(legacy_unbounded)]
        element: String,
    },
    /// Perform Actions' viewport: `{x, y, width, height}`, the frame's
    /// viewport, where it is in the top-level one (CSS px) and its size.
    FrameViewport,
    /// Element Send Keys' work in the page: the element scrolled into view,
    /// "element not interactable" unless it is keyboard-interactable; the
    /// focus taken if it hasn't it (a text control's cursor then after its
    /// value). `true` if the driver types `text`'s keys; `false` if the
    /// page took it (a non-typeable control's value set to it); "unsupported
    /// operation" for a file input (machopo has no files).
    /// @boundary size=legacy-unbounded; reply=RendererHostMsg::WebDriverReply; auth=browser->renderer
    ElementSendKeys {
        #[wire_len(legacy_unbounded)]
        element: String,
        #[wire_len(legacy_unbounded)]
        text: String,
    },
    /// An automated check's (a scenario's; DevTools' `DOM.querySelector`
    /// and `DOM.getBoxModel`): the frame's document's first element
    /// matching `selector`, as `{text}` (its `textContent`) with `{x, y,
    /// width, height}`, the union of its border boxes in the top-level
    /// viewport (CSS px), if it has a box; `null` for none, or a selector
    /// that doesn't parse. Runs no script of the page's.
    /// @boundary size=legacy-unbounded; reply=RendererHostMsg::WebDriverReply; auth=browser->renderer
    Probe {
        #[wire_len(legacy_unbounded)]
        selector: String,
    },
    /// An automated check's: if the first element matching `selector` has
    /// a box whose center is out of the viewport, or out of an iframe
    /// around it, it is scrolled into view at the next main frame, as a
    /// link to `#fragment` does (DevTools' `DOM.scrollIntoViewIfNeeded`):
    /// in its frame, then each iframe around it in the frame around that,
    /// out to its renderer's top one. `null`: a `RequestVisualState` after
    /// it is answered once the frame showing the scroll has gone to Viz.
    /// @boundary size=legacy-unbounded; reply=RendererHostMsg::WebDriverReply; auth=browser->renderer
    ScrollIntoViewIfNeeded {
        #[wire_len(legacy_unbounded)]
        selector: String,
    },
    /// The browser's own, of the renderer a frame of another's is embedded
    /// in: `{x, y, width, height}`, where the viewport of the frame its
    /// proxy `remote` stands for is in this renderer's top one (CSS px),
    /// laid out now. "Element not interactable" for one with no box. A
    /// place a frame's renderer gives is in its own viewport; the browser
    /// moves it by each frame's around it (chromedriver adds up the frames'
    /// offsets likewise).
    /// @boundary size=legacy-unbounded; reply=RendererHostMsg::WebDriverReply; auth=browser->renderer
    RemoteFrameViewport {
        #[wire_len(legacy_unbounded)]
        remote: String,
    },
    /// Element Clear: "invalid element state" unless the element is
    /// editable; scrolled into view, "element not interactable" unless its
    /// box is in the viewport then; emptied as WebDriver's "clear a
    /// resettable element" says (focus, `input`, `change`, blur).
    /// @boundary size=legacy-unbounded; reply=RendererHostMsg::WebDriverReply; auth=browser->renderer
    ElementClear {
        #[wire_len(legacy_unbounded)]
        element: String,
    },
}

/// A location strategy machopo has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub enum Locator {
    /// `css selector`.
    Css,
    /// `tag name`: as `getElementsByTagName`.
    TagName,
    /// `xpath`: as `document.evaluate()`.
    XPath,
}

impl Locator {
    /// The strategy WebDriver names `using`: `None` for one it has that machopo
    /// doesn't (`link text`, `partial link text`), an error for one it
    /// doesn't have.
    pub fn from_name(using: &str) -> Result<Option<Locator>, WebDriverError> {
        match using {
            "css selector" => Ok(Some(Locator::Css)),
            "tag name" => Ok(Some(Locator::TagName)),
            "xpath" => Ok(Some(Locator::XPath)),
            "link text" | "partial link text" => Ok(None),
            other => Err(WebDriverError::new(
                ErrorKind::InvalidArgument,
                format!("no location strategy {other:?}"),
            )),
        }
    }
}

/// A WebDriver error, as the renderer or the browser answers it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct WebDriverError {
    pub kind: ErrorKind,
    #[wire_len(legacy_unbounded)]
    pub message: String,
}

impl WebDriverError {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }
}

/// The WebDriver errors machopo's work answers with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub enum ErrorKind {
    InvalidArgument,
    InvalidSelector,
    ElementClickIntercepted,
    ElementNotInteractable,
    JavascriptError,
    NoSuchElement,
    NoSuchFrame,
    NoSuchShadowRoot,
    NoSuchWindow,
    StaleElementReference,
    UnableToCaptureScreen,
    UnsupportedOperation,
    MoveTargetOutOfBounds,
    InvalidElementState,
}

impl ErrorKind {
    /// WebDriver's error code.
    pub fn code(self) -> &'static str {
        match self {
            ErrorKind::InvalidArgument => "invalid argument",
            ErrorKind::InvalidSelector => "invalid selector",
            ErrorKind::ElementClickIntercepted => "element click intercepted",
            ErrorKind::ElementNotInteractable => "element not interactable",
            ErrorKind::JavascriptError => "javascript error",
            ErrorKind::NoSuchElement => "no such element",
            ErrorKind::NoSuchFrame => "no such frame",
            ErrorKind::NoSuchShadowRoot => "no such shadow root",
            ErrorKind::NoSuchWindow => "no such window",
            ErrorKind::StaleElementReference => "stale element reference",
            ErrorKind::UnableToCaptureScreen => "unable to capture screen",
            ErrorKind::UnsupportedOperation => "unsupported operation",
            ErrorKind::MoveTargetOutOfBounds => "move target out of bounds",
            ErrorKind::InvalidElementState => "invalid element state",
        }
    }

    /// The kind with WebDriver's error `code`.
    pub fn from_code(code: &str) -> Option<ErrorKind> {
        [
            ErrorKind::InvalidArgument,
            ErrorKind::InvalidSelector,
            ErrorKind::ElementClickIntercepted,
            ErrorKind::ElementNotInteractable,
            ErrorKind::JavascriptError,
            ErrorKind::NoSuchElement,
            ErrorKind::NoSuchFrame,
            ErrorKind::NoSuchShadowRoot,
            ErrorKind::NoSuchWindow,
            ErrorKind::StaleElementReference,
            ErrorKind::UnableToCaptureScreen,
            ErrorKind::UnsupportedOperation,
            ErrorKind::MoveTargetOutOfBounds,
            ErrorKind::InvalidElementState,
        ]
        .into_iter()
        .find(|kind| kind.code() == code)
    }
}

/// The one key of a reference object, and its id.
fn reference(object: &Map<String, Value>) -> Option<(&str, &Value)> {
    [ELEMENT_KEY, SHADOW_ROOT_KEY, WINDOW_KEY, FRAME_KEY]
        .into_iter()
        .find_map(|key| object.get(key).map(|id| (key, id)))
}

impl WebDriverValue {
    /// As WebDriver's JSON, the tab's window being `window` (its handle).
    pub fn to_json(&self, window: &str) -> Value {
        match self {
            WebDriverValue::Null => Value::Null,
            WebDriverValue::Bool(b) => Value::Bool(*b),
            // A number JSON can't have (NaN, ±Infinity) is null, as
            // `JSON.stringify` makes it.
            WebDriverValue::Number(n) => {
                if n.fract() == 0.0 && n.abs() < 9_007_199_254_740_992.0 {
                    // Integral: an integer, as JSON from JS prints it
                    // (exactly: an `i64` holds every integer under 2^53).
                    Value::from(saturated_cast::<i64, _>(*n))
                } else {
                    serde_json::Number::from_f64(*n).map_or(Value::Null, Value::Number)
                }
            }
            WebDriverValue::String(s) => Value::String(s.clone()),
            WebDriverValue::Array(items) => {
                Value::Array(items.iter().map(|item| item.to_json(window)).collect())
            }
            WebDriverValue::Object(properties) => Value::Object(
                properties
                    .iter()
                    .map(|(name, value)| (name.clone(), value.to_json(window)))
                    .collect(),
            ),
            WebDriverValue::Element(id) => {
                let mut object = Map::new();
                object.insert(ELEMENT_KEY.into(), Value::String(id.clone()));
                Value::Object(object)
            }
            WebDriverValue::Window => {
                let mut object = Map::new();
                object.insert(WINDOW_KEY.into(), Value::String(window.to_owned()));
                Value::Object(object)
            }
            // A proxy's token is no id of the driver's; the browser has
            // changed each before a value gets here.
            WebDriverValue::Frame(id) | WebDriverValue::RemoteFrame(id) => {
                let mut object = Map::new();
                object.insert(FRAME_KEY.into(), Value::String(id.clone()));
                Value::Object(object)
            }
        }
    }

    /// WebDriver's "JSON deserialize" up to the references: `json` with an
    /// element's and a frame's kept as their ids, for the renderer to find,
    /// and the tab's window (handle `window`) as itself. Another window's
    /// handle is "no such window" (its window is another renderer's); a
    /// reference whose id isn't a string, "invalid argument". Machopo has no
    /// shadow roots.
    pub fn from_json(json: &Value, window: &str) -> Result<WebDriverValue, WebDriverError> {
        Self::from_json_at(json, window, 0)
    }

    fn from_json_at(
        json: &Value,
        window: &str,
        depth: usize,
    ) -> Result<WebDriverValue, WebDriverError> {
        Ok(match json {
            Value::Null => WebDriverValue::Null,
            Value::Bool(b) => WebDriverValue::Bool(*b),
            Value::Number(n) => WebDriverValue::Number(n.as_f64().unwrap_or(f64::NAN)),
            Value::String(s) => WebDriverValue::String(s.clone()),
            Value::Array(items) => {
                if depth >= MAX_WEBDRIVER_VALUE_DEPTH {
                    return Err(WebDriverError::new(
                        ErrorKind::InvalidArgument,
                        "the value is nested too deeply",
                    ));
                }
                let next_depth = depth.saturating_add(1);
                WebDriverValue::Array(
                    items
                        .iter()
                        .map(|item| Self::from_json_at(item, window, next_depth))
                        .collect::<Result<_, _>>()?,
                )
            }
            Value::Object(object) => match reference(object) {
                Some((key, id)) => {
                    let Value::String(id) = id else {
                        return Err(WebDriverError::new(
                            ErrorKind::InvalidArgument,
                            format!("a reference's id is a string, not {id}"),
                        ));
                    };
                    match key {
                        ELEMENT_KEY => WebDriverValue::Element(id.clone()),
                        WINDOW_KEY if id == window => WebDriverValue::Window,
                        WINDOW_KEY => {
                            return Err(WebDriverError::new(
                                ErrorKind::NoSuchWindow,
                                format!("no window {id:?}"),
                            ));
                        }
                        FRAME_KEY => WebDriverValue::Frame(id.clone()),
                        _ => {
                            return Err(WebDriverError::new(
                                ErrorKind::NoSuchShadowRoot,
                                format!("no shadow root {id:?}"),
                            ));
                        }
                    }
                }
                None => {
                    if depth >= MAX_WEBDRIVER_VALUE_DEPTH {
                        return Err(WebDriverError::new(
                            ErrorKind::InvalidArgument,
                            "the value is nested too deeply",
                        ));
                    }
                    let next_depth = depth.saturating_add(1);
                    WebDriverValue::Object(
                        object
                            .iter()
                            .map(|(name, value)| {
                                Ok((name.clone(), Self::from_json_at(value, window, next_depth)?))
                            })
                            .collect::<Result<_, WebDriverError>>()?,
                    )
                }
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nested_json_object(depth: usize) -> Value {
        let mut current = Value::Null;
        for _ in 0..depth {
            let mut map = Map::new();
            map.insert("a".to_owned(), current);
            current = Value::Object(map);
        }
        current
    }

    fn nested_json_array(depth: usize) -> Value {
        let mut current = Value::Bool(true);
        for _ in 0..depth {
            current = Value::Array(vec![current]);
        }
        current
    }

    #[test]
    fn from_json_enforces_max_depth_and_fits_ipc_codec() {
        let ok_obj = WebDriverValue::from_json(&nested_json_object(MAX_WEBDRIVER_VALUE_DEPTH), "w")
            .expect("MAX_WEBDRIVER_VALUE_DEPTH nested objects fit");
        let ok_arr = WebDriverValue::from_json(&nested_json_array(MAX_WEBDRIVER_VALUE_DEPTH), "w")
            .expect("MAX_WEBDRIVER_VALUE_DEPTH nested arrays fit");

        // Verify the maximum-depth Object (3x codec depth per level) fits
        // well below `ipc::codec::MAX_DEPTH` inside both directions' envelopes.
        let reply = crate::renderer::Routed {
            local_root: None,
            msg: crate::renderer::RendererHostMsg::WebDriverReply {
                request_id: 1,
                result: Ok(ok_obj.clone()),
            },
        };
        let mut encoded_reply = Vec::new();
        ipc::codec::encode(&reply, &mut ipc::codec::NoRegions, &mut encoded_reply)
            .expect("encode reply at max depth");
        let _decoded_reply: crate::renderer::Routed<crate::renderer::RendererHostMsg> =
            ipc::codec::decode(&encoded_reply, &mut ipc::codec::NoRegions)
                .expect("decode reply at max depth");

        let cmd = crate::renderer::Routed {
            local_root: None,
            msg: crate::renderer::RendererMsg::WebDriver {
                request_id: 1,
                frame: None,
                command: WebDriverCommand::ExecuteScript {
                    body: "return arguments[0]".to_owned(),
                    args: vec![ok_obj, ok_arr],
                    is_async: false,
                },
            },
        };
        let mut encoded_cmd = Vec::new();
        ipc::codec::encode(&cmd, &mut ipc::codec::NoRegions, &mut encoded_cmd)
            .expect("encode cmd at max depth");
        let _decoded_cmd: crate::renderer::Routed<crate::renderer::RendererMsg> =
            ipc::codec::decode(&encoded_cmd, &mut ipc::codec::NoRegions)
                .expect("decode cmd at max depth");

        let too_deep_obj =
            WebDriverValue::from_json(&nested_json_object(MAX_WEBDRIVER_VALUE_DEPTH + 1), "w")
                .expect_err("depth + 1 objects must fail");
        assert_eq!(too_deep_obj.kind, ErrorKind::InvalidArgument);

        let too_deep_arr =
            WebDriverValue::from_json(&nested_json_array(MAX_WEBDRIVER_VALUE_DEPTH + 1), "w")
                .expect_err("depth + 1 arrays must fail");
        assert_eq!(too_deep_arr.kind, ErrorKind::InvalidArgument);
    }
}
