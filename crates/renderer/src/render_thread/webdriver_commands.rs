//! WebDriver's work in the renderer for the DOM's document: what each
//! command asks of the document is `dom_api`'s
//! (`ScriptEngine::webdriver_query`), its script and its properties the
//! engine's, in the frame the driver names (the engine's `FrameId`, with
//! this renderer's prefix).
//!
//! A reference names where its element is rather than standing for an
//! entry in a table: this renderer's prefix, the document's `DocumentId`
//! and the element's `NodeId` (chromedriver's are made the same way, of a
//! frame, a document and a backend node id; so are Ladybird's). The new
//! DOM's weak id table finds the node again, so a reference keeps nothing
//! alive. Another renderer's prefix (another tab's, or this tab's before a
//! crash) is "no such element", as WebDriver has it for a reference its
//! navigable never saw, and so is another frame's document; one of a
//! document the frame no longer shows is stale. Document ids are never
//! reused, so a reference from before a navigation is stale, never another
//! element.

use compositor::DocumentId;
use dom::NodeId;
use dom_api::FrameId;
use dom_api::{
    ElementLocator, FrameLayout, Probed, WebDriverAnswer, WebDriverQuery, WebDriverQueryError,
};
use gfx::{PointF, RectF};
use protocol::control_channel::BrowserSender;
use protocol::request::Responder;
use protocol::webdriver::{ErrorKind, Locator, WebDriverCommand, WebDriverError, WebDriverValue};

use super::ActiveRoot;
use super::documents::engine_frame;
use super::webdriver::{BOOLEAN_ATTRIBUTES, Script, error, reply_webdriver, stale};

/// What a WebDriver command did: answered, or started a script, answered
/// once it settles.
enum Ran {
    Answered(WebDriverValue),
    /// In the document.
    Script(DocumentId),
}

/// A child frame an automated check went into: its id, its iframe, and
/// the iframe's rect in the top-level viewport.
type ProbedFrame = (FrameId, NodeId, Option<RectF>);

/// How a frame is asked to show what a frame it embeds has in view
/// already: scrolled only if it isn't all in view.
const IF_NEEDED: gfx::ScrollIntoViewParams = gfx::ScrollIntoViewParams {
    block: gfx::ScrollAlignment::CenterIfNeeded,
    inline: gfx::ScrollAlignment::CenterIfNeeded,
    nearest_only: false,
    behavior: gfx::ScrollBehaviorOption::Instant,
};

/// A query's failure as WebDriver's error.
fn query_error(failure: WebDriverQueryError) -> WebDriverError {
    match failure {
        WebDriverQueryError::Stale => stale(),
        WebDriverQueryError::NoSuchElement => error(ErrorKind::NoSuchElement, "not an element"),
        WebDriverQueryError::InvalidSelector(message) => error(ErrorKind::InvalidSelector, message),
        WebDriverQueryError::NotInteractable => error(
            ErrorKind::ElementNotInteractable,
            "the element isn't in view",
        ),
        WebDriverQueryError::ClickIntercepted => error(
            ErrorKind::ElementClickIntercepted,
            "another element would get the click",
        ),
        WebDriverQueryError::OutOfBounds => error(
            ErrorKind::MoveTargetOutOfBounds,
            "the element has no box to move to",
        ),
        WebDriverQueryError::NotShown => error(ErrorKind::NoSuchWindow, "the frame isn't shown"),
        WebDriverQueryError::NothingToCapture => error(
            ErrorKind::UnableToCaptureScreen,
            "nothing of the element is in view",
        ),
    }
}

fn action_error(failure: dom_api::WebDriverActionError) -> WebDriverError {
    match failure {
        dom_api::WebDriverActionError::Query(failure) => query_error(failure),
        dom_api::WebDriverActionError::NotInteractable(message) => {
            error(ErrorKind::ElementNotInteractable, message)
        }
        dom_api::WebDriverActionError::InvalidElementState(message) => {
            error(ErrorKind::InvalidElementState, message)
        }
        dom_api::WebDriverActionError::Unsupported(message) => {
            error(ErrorKind::UnsupportedOperation, message)
        }
    }
}

fn script_error(failure: dom_api::WebDriverScriptError) -> WebDriverError {
    error(ErrorKind::JavascriptError, failure.0)
}

fn rect_value(x: f32, y: f32, width: f32, height: f32) -> WebDriverValue {
    WebDriverValue::Object(vec![
        ("x".into(), WebDriverValue::Number(f64::from(x))),
        ("y".into(), WebDriverValue::Number(f64::from(y))),
        ("width".into(), WebDriverValue::Number(f64::from(width))),
        ("height".into(), WebDriverValue::Number(f64::from(height))),
    ])
}

fn point_value(point: gfx::PointF) -> WebDriverValue {
    WebDriverValue::Object(vec![
        ("x".into(), WebDriverValue::Number(f64::from(point.x))),
        ("y".into(), WebDriverValue::Number(f64::from(point.y))),
    ])
}

impl ActiveRoot<'_> {
    /// `RendererMsg::WebDriver` for the DOM's document.
    pub(super) fn run_webdriver(
        &mut self,
        answer: Responder<BrowserSender>,
        frame: Option<&str>,
        command: WebDriverCommand,
    ) {
        let request_id = answer.id();
        let result = self.webdriver_command(request_id, frame, command);
        // What the command scrolled into view, to the frame that embeds
        // this one, before its answer: the browser, asking where this
        // frame is for the answer's place, asks after that frame scrolled.
        self.tell_scroll_to_embedder();
        match result {
            Ok(Ran::Script(document)) => {
                self.root
                    .webdriver_state
                    .scripts
                    .insert(request_id, Script { document, answer });
                // Answered once it settles: maybe already.
                self.send_webdriver_results();
            }
            Ok(Ran::Answered(value)) => reply_webdriver(answer, Ok(value)),
            Err(e) => reply_webdriver(answer, Err(e)),
        }
        self.request_next_frame_if_dom_changed();
        self.send_harness_results();
    }

    fn webdriver_command(
        &mut self,
        request_id: u64,
        frame: Option<&str>,
        command: WebDriverCommand,
    ) -> Result<Ran, WebDriverError> {
        let cx = self.webdriver_context(frame)?;
        Ok(Ran::Answered(match command {
            WebDriverCommand::ExecuteScript {
                body,
                args,
                is_async,
            } => {
                let args = args
                    .iter()
                    .map(|arg| self.value_in(cx, arg))
                    .collect::<Result<Vec<_>, _>>()?;
                let engine = self
                    .engine
                    .as_mut()
                    .ok_or_else(|| error(ErrorKind::NoSuchWindow, "no document"))?;
                engine
                    .execute_webdriver_script(cx.frame, request_id, &body, &args, is_async)
                    .map_err(script_error)?;
                self.root
                    .webdriver_state
                    .documents
                    .insert(cx.document, cx.frame);
                return Ok(Ran::Script(cx.document));
            }
            WebDriverCommand::FindElements { using, value, from } => {
                let from = from
                    .as_deref()
                    .map(|from| self.element(cx, from))
                    .transpose()?;
                let using = match using {
                    Locator::Css => ElementLocator::Css,
                    Locator::TagName => ElementLocator::TagName,
                    Locator::XPath => ElementLocator::XPath,
                };
                let WebDriverAnswer::Elements(found) = self.query(
                    cx.frame,
                    &WebDriverQuery::Find {
                        using,
                        value: &value,
                        from,
                    },
                )?
                else {
                    unreachable!("Find answers with elements")
                };
                WebDriverValue::Array(
                    found
                        .into_iter()
                        .map(|element| WebDriverValue::Element(self.reference(cx, element)))
                        .collect(),
                )
            }
            WebDriverCommand::ElementRect { element } => {
                let element = self.element(cx, &element)?;
                let WebDriverAnswer::Rect(rect) =
                    self.query(cx.frame, &WebDriverQuery::Rect(element))?
                else {
                    unreachable!("Rect answers with a rect")
                };
                rect_value(rect.x, rect.y, rect.width, rect.height)
            }
            WebDriverCommand::ElementTagName { element } => {
                let element = self.element(cx, &element)?;
                text(self.query(cx.frame, &WebDriverQuery::TagName(element))?)
            }
            WebDriverCommand::ElementAttribute { element, name } => {
                let element = self.element(cx, &element)?;
                let value = text(self.query(cx.frame, &WebDriverQuery::Attribute(element, &name))?);
                // A boolean attribute's "true" if it has it, whatever its
                // value.
                if BOOLEAN_ATTRIBUTES.contains(&name.to_ascii_lowercase().as_str())
                    && value != WebDriverValue::Null
                {
                    WebDriverValue::String("true".into())
                } else {
                    value
                }
            }
            WebDriverCommand::ElementProperty { element, name } => {
                let element = self.element(cx, &element)?;
                let engine = self
                    .engine
                    .as_mut()
                    .ok_or_else(|| error(ErrorKind::NoSuchWindow, "no document"))?;
                let value = engine
                    .webdriver_element_property(cx.frame, element, &name)
                    .map_err(script_error)?;
                self.value_out(Some(cx), value)?
            }
            WebDriverCommand::SwitchToFrame { index, element } => {
                self.switch_to_frame(cx, index, element.as_deref())?
            }
            WebDriverCommand::ElementClickPoint {
                element,
                in_view_center_only,
            } => {
                let element = self.element(cx, &element)?;
                let query = if in_view_center_only {
                    WebDriverQuery::InViewCenter(element)
                } else {
                    WebDriverQuery::ClickPoint(element)
                };
                let WebDriverAnswer::Point(point) = self.query(cx.frame, &query)? else {
                    unreachable!("a click point answers with a point")
                };
                point_value(point)
            }
            WebDriverCommand::ElementScreenshotRect { element } => {
                let element = self.element(cx, &element)?;
                let WebDriverAnswer::Rect(rect) =
                    self.query(cx.frame, &WebDriverQuery::ScreenshotRect(element))?
                else {
                    unreachable!("ScreenshotRect answers with a rect")
                };
                rect_value(rect.x, rect.y, rect.width, rect.height)
            }
            WebDriverCommand::FrameViewport => {
                let WebDriverAnswer::Rect(rect) =
                    self.query(cx.frame, &WebDriverQuery::Viewport)?
                else {
                    unreachable!("Viewport answers with a rect")
                };
                rect_value(rect.x, rect.y, rect.width, rect.height)
            }
            WebDriverCommand::Probe { selector } => {
                match self.query(cx.frame, &WebDriverQuery::Probe(&selector))? {
                    WebDriverAnswer::Probed(None) => WebDriverValue::Null,
                    WebDriverAnswer::Probed(Some(probed)) => {
                        let mut found =
                            vec![("text".to_owned(), WebDriverValue::String(probed.text))];
                        if let Some(rect) = probed.rect
                            && let WebDriverValue::Object(place) =
                                rect_value(rect.x, rect.y, rect.width, rect.height)
                        {
                            found.extend(place);
                        }
                        WebDriverValue::Object(found)
                    }
                    other => unreachable!("Probe answers with what it found, not {other:?}"),
                }
            }
            WebDriverCommand::ScrollIntoViewIfNeeded { selector } => {
                self.scroll_into_view_if_needed(cx, &selector);
                WebDriverValue::Null
            }
            WebDriverCommand::RemoteFrameViewport { remote } => {
                let no_frame = || error(ErrorKind::NoSuchFrame, format!("no frame {remote:?}"));
                let owner = protocol::RemoteFrameToken::parse(&remote)
                    .and_then(|token| self.engine.as_mut()?.remote_frame_info(token)?.owner)
                    .ok_or_else(no_frame)?;
                // Laid out as a query of the document is.
                self.query(cx.top, &WebDriverQuery::Viewport)?;
                let (_, next) =
                    engine_frame(self.engine, self.root.root_frame).ok_or_else(no_frame)?;
                let rect = next.view.remote_frame_viewport(owner).ok_or_else(|| {
                    error(ErrorKind::ElementNotInteractable, "the frame has no box")
                })?;
                rect_value(rect.x, rect.y, rect.width, rect.height)
            }
            WebDriverCommand::ElementSendKeys { element, text } => {
                let element = self.element(cx, &element)?;
                let engine = self
                    .engine
                    .as_mut()
                    .ok_or_else(|| error(ErrorKind::NoSuchWindow, "no document"))?;
                let typed = engine
                    .webdriver_send_keys(cx.frame, element, &text)
                    .map_err(action_error)?;
                WebDriverValue::Bool(typed)
            }
            WebDriverCommand::ElementClear { element } => {
                let element = self.element(cx, &element)?;
                let engine = self
                    .engine
                    .as_mut()
                    .ok_or_else(|| error(ErrorKind::NoSuchWindow, "no document"))?;
                engine
                    .webdriver_clear(cx.frame, element)
                    .map_err(action_error)?;
                WebDriverValue::Null
            }
        }))
    }

    /// The frame `frame` names (the top-level one if none): "no such
    /// window" once it has gone (its iframe removed, or its parent's
    /// document gone).
    fn webdriver_context(&mut self, frame: Option<&str>) -> Result<Context, WebDriverError> {
        let gone = || error(ErrorKind::NoSuchWindow, format!("no frame {frame:?}"));
        let top = self
            .root
            .root_frame
            .filter(|_| self.engine.is_some())
            .ok_or_else(|| error(ErrorKind::NoSuchWindow, "the tab has no document"))?;
        let id = match frame {
            None => top,
            Some(id) => self.frame_id_of(id).ok_or_else(gone)?,
        };
        let (_, next) = engine_frame(self.engine, self.root.root_frame)
            .ok_or_else(|| error(ErrorKind::NoSuchWindow, "the tab has no document"))?;
        let document = if id == top {
            next.view.document_id()
        } else {
            next.view.child_mut(id).ok_or_else(gone)?.document_id()
        };
        Ok(Context {
            frame: id,
            top,
            document,
        })
    }

    /// The id of child frame `frame`, for the browser and the driver: its
    /// token (the same as its documents change, as WebDriver's browsing
    /// context is). Empty for none the renderer was told of.
    pub(super) fn frame_id(&mut self, frame: FrameId) -> String {
        self.child_token(frame)
            .map(|token| token.to_string())
            .unwrap_or_default()
    }

    /// The child frame `id` names, if the engine has it: one gone as its
    /// iframe went is no frame's at once.
    fn frame_id_of(&mut self, id: &str) -> Option<FrameId> {
        self.child_of_token(protocol::LocalFrameToken::parse(id)?)
    }

    /// Switch To Frame's work in the page: the child frame of the context's
    /// frame by its index in its window's (`window[index]`) or by its iframe
    /// (an element of the context's document), or the context's own
    /// (`Window` for this renderer's top one: Switch To Parent Frame's check
    /// that the frame it goes back to is still there). "No such frame" for
    /// none.
    fn switch_to_frame(
        &mut self,
        cx: Context,
        index: Option<u16>,
        element: Option<&str>,
    ) -> Result<WebDriverValue, WebDriverError> {
        let no_frame = || error(ErrorKind::NoSuchFrame, "no such frame");
        let owner = match (index, element) {
            // Only an iframe has a content document: machopo has no `<frame>`.
            (_, Some(element)) => self.element(cx, element)?,
            (Some(index), None) => {
                let document = self.document_of(cx.frame).ok_or_else(no_frame)?;
                let engine = self.engine.as_mut().ok_or_else(no_frame)?;
                engine
                    .dom_mut()
                    .read(|cx| {
                        let window = cx.window_of(document.get(cx.gc))?;
                        let child = *dom_api::child_windows(cx, window).get(usize::from(index))?;
                        // One of a document in another process counts
                        // too: its iframe, which has no document here.
                        match child {
                            dom::DomWindow::Local(child) => {
                                cx.frame_owner(cx.window_document(child))
                            }
                            dom::DomWindow::Remote(child) => cx.remote_window_owner(child),
                        }
                        .map(|owner| cx.node_id(owner))
                    })
                    .ok_or_else(no_frame)?
            }
            (None, None) => {
                return Ok(if cx.frame == cx.top {
                    WebDriverValue::Window
                } else {
                    WebDriverValue::Frame(self.frame_id(cx.frame))
                });
            }
        };
        let (_, next) = engine_frame(self.engine, self.root.root_frame).ok_or_else(no_frame)?;
        if let Some(frame) = next.view.frame_owned_by(owner) {
            return Ok(WebDriverValue::Frame(self.frame_id(frame)));
        }
        // Its document is in another renderer: the browser knows which
        // frame this renderer's proxy stands for.
        let remote = self
            .engine
            .as_mut()
            .and_then(|engine| engine.remote_frame_of_owner(owner))
            .ok_or_else(no_frame)?;
        Ok(WebDriverValue::RemoteFrame(remote.to_string()))
    }

    /// The document `frame` shows now.
    fn document_of(&mut self, frame: FrameId) -> Option<dom::NodeRoot> {
        let top = self.root.root_frame?;
        let (_, next) = engine_frame(self.engine, self.root.root_frame)?;
        if frame == top {
            return Some(next.view.document().clone());
        }
        Some(next.view.child_mut(frame)?.document().clone())
    }

    fn query(
        &mut self,
        frame: FrameId,
        query: &WebDriverQuery<'_>,
    ) -> Result<WebDriverAnswer, WebDriverError> {
        let engine = self
            .engine
            .as_mut()
            .ok_or_else(|| error(ErrorKind::NoSuchWindow, "no document"))?;
        engine.webdriver_query(frame, query).map_err(query_error)
    }

    /// The element reference `id` is to, in the context's document: stale
    /// for one of a document its frame showed before, "no such element"
    /// for any other's.
    fn element(&mut self, cx: Context, id: &str) -> Result<NodeId, WebDriverError> {
        let unknown = || error(ErrorKind::NoSuchElement, format!("no element {id:?}"));
        let mut parts = id.split('.');
        let (Some(prefix), Some(of), Some(node), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(unknown());
        };
        let (Ok(prefix), Ok(of), Ok(node)) = (
            u64::from_str_radix(prefix, 16),
            of.parse::<u64>(),
            node.parse::<u32>(),
        ) else {
            return Err(unknown());
        };
        if prefix != self.root.webdriver_state.prefix {
            return Err(unknown());
        }
        let of = DocumentId(of);
        if of != cx.document {
            // A document the frame showed before.
            return Err(
                if self.root.webdriver_state.documents.get(&of) == Some(&cx.frame) {
                    stale()
                } else {
                    unknown()
                },
            );
        }
        let element = NodeId::from_raw(node);
        self.query(cx.frame, &WebDriverQuery::Element(element))?;
        Ok(element)
    }

    /// A reference to `element`, of the context's document.
    fn reference(&mut self, cx: Context, element: NodeId) -> String {
        self.root
            .webdriver_state
            .documents
            .insert(cx.document, cx.frame);
        format!(
            "{:016x}.{}.{}",
            self.root.webdriver_state.prefix,
            cx.document.0,
            element.get()
        )
    }

    /// An engine's value, its elements made references and its windows
    /// WebDriver's (the top-level one's) or a frame's (a child frame's:
    /// WebDriver's "serialize a WindowProxy"; stale once its frame has
    /// gone).
    fn value_out(
        &mut self,
        cx: Option<Context>,
        value: dom_api::WebDriverValue,
    ) -> Result<WebDriverValue, WebDriverError> {
        self.value_out_at(cx, value, 0)
    }

    #[cfg(test)]
    pub(super) fn value_out_for_test(
        &mut self,
        value: dom_api::WebDriverValue,
    ) -> Result<WebDriverValue, WebDriverError> {
        self.value_out(None, value)
    }

    fn value_out_at(
        &mut self,
        cx: Option<Context>,
        value: dom_api::WebDriverValue,
        depth: usize,
    ) -> Result<WebDriverValue, WebDriverError> {
        use dom_api::WebDriverValue as Engine;
        Ok(match value {
            Engine::Null => WebDriverValue::Null,
            Engine::Bool(b) => WebDriverValue::Bool(b),
            Engine::Number(n) => WebDriverValue::Number(n),
            Engine::String(s) => WebDriverValue::String(s),
            Engine::Array(items) => {
                if depth >= protocol::webdriver::MAX_WEBDRIVER_VALUE_DEPTH {
                    return Err(error(
                        ErrorKind::JavascriptError,
                        "the value is nested too deeply",
                    ));
                }
                let next_depth = depth.saturating_add(1);
                WebDriverValue::Array(
                    items
                        .into_iter()
                        .map(|item| self.value_out_at(cx, item, next_depth))
                        .collect::<Result<_, _>>()?,
                )
            }
            Engine::Object(properties) => {
                if depth >= protocol::webdriver::MAX_WEBDRIVER_VALUE_DEPTH {
                    return Err(error(
                        ErrorKind::JavascriptError,
                        "the value is nested too deeply",
                    ));
                }
                let next_depth = depth.saturating_add(1);
                WebDriverValue::Object(
                    properties
                        .into_iter()
                        .map(|(name, value)| Ok((name, self.value_out_at(cx, value, next_depth)?)))
                        .collect::<Result<_, WebDriverError>>()?,
                )
            }
            Engine::Element(element) => {
                let cx = cx.ok_or_else(|| {
                    error(
                        ErrorKind::JavascriptError,
                        "the document went away before the script settled",
                    )
                })?;
                // One out of the document now (a script may make one): stale.
                self.query(cx.frame, &WebDriverQuery::Element(element))?;
                WebDriverValue::Element(self.reference(cx, element))
            }
            // The browser knows which frame the proxy stands for.
            Engine::RemoteWindow(token) => {
                WebDriverValue::RemoteFrame(protocol::RemoteFrameToken(token).to_string())
            }
            Engine::Window(document) => {
                let gone = || {
                    error(
                        ErrorKind::StaleElementReference,
                        "the window's frame has gone",
                    )
                };
                let (_, next) = engine_frame(self.engine, self.root.root_frame).ok_or_else(gone)?;
                let view = next.view.view_of(document).ok_or_else(gone)?;
                match view.child_frame() {
                    None => WebDriverValue::Window,
                    Some(frame) => WebDriverValue::Frame(self.frame_id(frame)),
                }
            }
        })
    }

    /// A value for the engine, its references found: a window's by its
    /// frame's document (any frame of the tab's: they are all the top-level
    /// one's descendants).
    fn value_in(
        &mut self,
        cx: Context,
        value: &WebDriverValue,
    ) -> Result<dom_api::WebDriverValue, WebDriverError> {
        use dom_api::WebDriverValue as Engine;
        Ok(match value {
            WebDriverValue::Null => Engine::Null,
            WebDriverValue::Bool(b) => Engine::Bool(*b),
            WebDriverValue::Number(n) => Engine::Number(*n),
            WebDriverValue::String(s) => Engine::String(s.clone()),
            WebDriverValue::Array(items) => Engine::Array(
                items
                    .iter()
                    .map(|item| self.value_in(cx, item))
                    .collect::<Result<_, _>>()?,
            ),
            WebDriverValue::Object(properties) => Engine::Object(
                properties
                    .iter()
                    .map(|(name, value)| Ok((name.clone(), self.value_in(cx, value)?)))
                    .collect::<Result<_, WebDriverError>>()?,
            ),
            WebDriverValue::Element(id) => Engine::Element(self.element(cx, id)?),
            WebDriverValue::Window => {
                let (dom, next) = engine_frame(self.engine, self.root.root_frame)
                    .ok_or_else(|| error(ErrorKind::NoSuchWindow, "the tab has no document"))?;
                let document = next.view.document().clone();
                Engine::Window(dom.read(|cx| cx.node_id(document.get(cx.gc))))
            }
            // The browser sends none: a proxy has no window to give a script.
            WebDriverValue::RemoteFrame(id) => {
                return Err(error(ErrorKind::NoSuchFrame, format!("no frame {id:?}")));
            }
            WebDriverValue::Frame(id) => {
                let no_frame = || error(ErrorKind::NoSuchFrame, format!("no frame {id:?}"));
                let frame = self.frame_id_of(id).ok_or_else(no_frame)?;
                let (dom, next) =
                    engine_frame(self.engine, self.root.root_frame).ok_or_else(no_frame)?;
                let document = next
                    .view
                    .child_mut(frame)
                    .ok_or_else(no_frame)?
                    .document()
                    .clone();
                Engine::Window(dom.read(|cx| cx.node_id(document.get(cx.gc))))
            }
        })
    }

    /// An automated check's scroll: if the box of the first element matching
    /// `selector` in `cx`'s frame has its center out of the top-level
    /// viewport, or out of the box of an iframe around it (its frame's
    /// viewport hides it), it is scrolled into view once next laid out, at
    /// the next main frame: in its frame, then each iframe around it in
    /// the frame around that, out to the top-level one.
    fn scroll_into_view_if_needed(&mut self, cx: Context, selector: &str) {
        let Ok(WebDriverAnswer::Probed(Some(Probed {
            element,
            rect: Some(rect),
            ..
        }))) = self.query(cx.frame, &WebDriverQuery::Probe(selector))
        else {
            return;
        };
        // The frames around it and their iframes (with the iframes' rects
        // in the top-level viewport), the innermost first.
        let mut owners: Vec<ProbedFrame> = Vec::new();
        let mut frame = cx.frame;
        while frame != cx.top {
            let Some((parent, owner)) = self.child_parent(frame) else {
                return;
            };
            let Some(engine) = self.engine.as_mut() else {
                return;
            };
            let owner = engine.dom_mut().read(|cx| cx.node_id(owner.get(cx.gc)));
            let shown = match self.query(parent, &WebDriverQuery::Box(owner)) {
                Ok(WebDriverAnswer::Rect(rect)) => Some(rect),
                _ => None,
            };
            owners.push((frame, owner, shown));
            frame = parent;
        }
        let Some((dom, next)) = engine_frame(self.engine, self.root.root_frame) else {
            return;
        };
        let port = next.viewport().size;
        let center = PointF::new(rect.x + rect.width / 2.0, rect.y + rect.height / 2.0);
        let inside = |rect: RectF| {
            (rect.x..rect.x + rect.width).contains(&center.x)
                && (rect.y..rect.y + rect.height).contains(&center.y)
        };
        if inside(RectF::new(0.0, 0.0, port.width, port.height))
            && owners
                .iter()
                .all(|&(_, _, iframe)| iframe.is_some_and(inside))
        {
            // In view here: whether this frame is in view where another
            // renderer's frame embeds it is that one's to see to.
            next.view.scroll_to_embedder(rect, IF_NEEDED);
            return;
        }
        // The element in its frame, then each iframe in the frame around.
        let mut target = element;
        for &(frame, owner, _) in &owners {
            if let Some(view) = next.view.child_mut(frame) {
                view.scroll_into_view_after_layout(target);
            }
            target = owner;
        }
        next.view.scroll_into_view_after_layout(target);
        if !self.root.is_main_frame {
            // Execute the queued scroll synchronously so `run_webdriver`'s
            // `tell_scroll_to_embedder` sends `ScrollRectToVisibleInParent`
            // strictly before `reply_webdriver`: an offscreen OOPIF is
            // throttled and skipped by `WebContents::request_visual_state`, so
            // deferring to a future main frame would let the browser finish
            // waiting on the parent's unscrolled frame.
            dom.mutate(|cx| dom_api::FrameLayout::update_style_and_layout(next, cx));
        }
        self.request_main_frame();
    }

    /// Answers scripts belonging to this local root that settled, deferring
    /// settled results belonging to other local roots to `thread` for
    /// `after_task`, and rejects those whose document has gone.
    pub(super) fn send_webdriver_results(&mut self) {
        if self.root.webdriver_state.scripts.is_empty() {
            return;
        }
        let mut settled = std::mem::take(&mut self.thread.deferred_webdriver_results);
        if let Some(engine) = self.engine.as_mut() {
            settled.extend(engine.take_webdriver_results());
        }
        for (request_id, result) in settled {
            if !self.answer_settled_webdriver(request_id, result) {
                // Belongs to another local root; already deferred inside
                // `answer_settled_webdriver`.
            }
        }
        self.reject_gone_webdriver_scripts();
    }

    /// Delivers a single settled WebDriver script result if it belongs to this
    /// local root, returning `true` if owned and answered. If it belongs to
    /// another local root, pushes it back onto `deferred_webdriver_results`.
    pub(super) fn answer_settled_webdriver(
        &mut self,
        request_id: u64,
        result: Result<dom_api::WebDriverValue, dom_api::WebDriverScriptError>,
    ) -> bool {
        let Some(script) = self.root.webdriver_state.scripts.remove(&request_id) else {
            self.thread
                .deferred_webdriver_results
                .push((request_id, result));
            return false;
        };
        let result = result.map_err(script_error).and_then(|value| {
            let cx = self.script_context(script.document);
            self.value_out(cx, value)
        });
        reply_webdriver(script.answer, result);
        true
    }

    /// Rejects any pending WebDriver scripts of this local root whose document
    /// is no longer shown.
    pub(super) fn reject_gone_webdriver_scripts(&mut self) {
        if self.root.webdriver_state.scripts.is_empty() {
            return;
        }
        let running: Vec<(u64, DocumentId)> = self
            .root
            .webdriver_state
            .scripts
            .iter()
            .map(|(&request_id, script)| (request_id, script.document))
            .collect();
        let gone: Vec<u64> = running
            .into_iter()
            .filter(|&(_, document)| self.script_context(document).is_none())
            .map(|(request_id, _)| request_id)
            .collect();
        for request_id in gone {
            let Some(script) = self.root.webdriver_state.scripts.remove(&request_id) else {
                continue;
            };
            reply_webdriver(
                script.answer,
                Err(error(
                    ErrorKind::JavascriptError,
                    "the document went away before the script settled",
                )),
            );
        }
    }

    /// The context a script started in `document` is in, if its frame
    /// still shows it.
    fn script_context(&mut self, document: DocumentId) -> Option<Context> {
        let frame = *self.root.webdriver_state.documents.get(&document)?;
        let top = self.root.root_frame?;
        let (_, next) = engine_frame(self.engine, self.root.root_frame)?;
        let shown = if frame == top {
            next.view.document_id()
        } else {
            next.view.child_mut(frame)?.document_id()
        };
        (shown == document).then_some(Context {
            frame,
            top,
            document,
        })
    }
}

/// The frame WebDriver's work is in (its current browsing context): the
/// engine's, the top-level one's (to tell them apart), and the id of the
/// document it shows now (what references name).
#[derive(Clone, Copy)]
struct Context {
    frame: FrameId,
    top: FrameId,
    document: DocumentId,
}

/// A text answer as WebDriver's value: null for none.
fn text(answer: WebDriverAnswer) -> WebDriverValue {
    match answer {
        WebDriverAnswer::Text(Some(text)) => WebDriverValue::String(text),
        WebDriverAnswer::Text(None) => WebDriverValue::Null,
        other => unreachable!("a text query answers with text, not {other:?}"),
    }
}
