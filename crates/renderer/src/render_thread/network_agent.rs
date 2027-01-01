//! DevTools' `Network` domain as the renderer answers it (Blink's
//! `InspectorNetworkAgent`): for each session that turned `Network` on, the
//! requests the renderer sends (subresources, `fetch()`) as they go,
//! redirect and end, and their bodies, kept for `Network.getResponseBody`.
//! The browser tells of every frame's navigations (the renderer, of their
//! end); it answers the commands that
//! are only its own (cookies, the cache, network conditions) and passes the
//! rest on.
//!
//! Each session keeps its own: its limits, the bodies it holds (the bytes
//! are shared, not copied) and whether `Network` is on, as each of
//! Chrome's sessions has its own agent.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;

use base::memory::{self, Part};
use bytes::Bytes;
use ipc::TimeTicks;
use protocol::control_channel::BrowserSender;
use protocol::devtools_network::{priority, request_json, resource_type, response_json, wall_time};
use protocol::network::{LoadResult, NetError, RedirectInfo, RequestBody, ResourceRequest};
use protocol::renderer::{NavigationLoad, RendererHostMsg};
use serde_json::{Value, json};

use super::log_agent::LogAgent;
use crate::initiator::Initiator;

/// JSON-RPC's "invalid params".
const INVALID_PARAMS: i64 = -32602;
/// CDP's error for what the command can't do.
const SERVER_ERROR: i64 = -32000;

/// How much of the bodies a session keeps, at most, unless `Network.enable`
/// says otherwise (Blink's `kDefaultTotalBufferSize`).
const DEFAULT_TOTAL_BUFFER_SIZE: usize = 200_000_000;
/// How big a body a session keeps, at most (`kDefaultResourceBufferSize`).
const DEFAULT_RESOURCE_BUFFER_SIZE: usize = 20_000_000;

/// Where a request was sent from, as DevTools names it.
pub(crate) struct RequestFrame {
    pub(crate) frame_id: String,
    /// The document's loader: the navigation that brought it.
    pub(crate) loader_id: String,
    pub(crate) document_url: String,
}

/// A request DevTools was told of, until it ends.
struct Request {
    id: String,
    loader_id: String,
    frame_id: String,
    document_url: String,
    kind: &'static str,
    /// Who asked for it (`Network.Initiator`), told again at each redirect.
    initiator: Value,
    /// The sessions told of it.
    sessions: Vec<String>,
}

/// A session that turned `Network` on.
struct Session {
    max_total_buffer_size: usize,
    max_resource_buffer_size: usize,
    max_post_data_size: usize,
    /// `Network.setAttachDebugStack`: the requests script asks for are
    /// told with its stack.
    attach_debug_stack: bool,
    /// `Network.setCacheDisabled`: the requests go past the HTTP cache.
    cache_disabled: bool,
    /// The bodies kept, oldest first; `None` for one not kept (too big, or
    /// dropped for newer ones).
    bodies: VecDeque<(String, Option<KeptBody>)>,
    /// What the kept bodies take.
    kept: usize,
    /// The requests' bodies, for `Network.getRequestPostData`.
    post_data: HashMap<String, Vec<u8>>,
}

impl Session {
    fn new(params: &Value) -> Self {
        let size = |name: &str, default: usize| {
            params
                .get(name)
                .and_then(Value::as_u64)
                .and_then(|size| usize::try_from(size).ok())
                .unwrap_or(default)
        };
        Self {
            max_total_buffer_size: size("maxTotalBufferSize", DEFAULT_TOTAL_BUFFER_SIZE),
            max_resource_buffer_size: size("maxResourceBufferSize", DEFAULT_RESOURCE_BUFFER_SIZE),
            max_post_data_size: size("maxPostDataSize", 0),
            attach_debug_stack: false,
            cache_disabled: false,
            bodies: VecDeque::new(),
            kept: 0,
            post_data: HashMap::new(),
        }
    }

    /// Keeps `body` as request `id`'s, unless it is too big; drops the
    /// oldest kept until they fit (Blink's `NetworkResourcesData`).
    fn keep(&mut self, id: &str, body: KeptBody) {
        let size = body.bytes.len();
        if size > self.max_resource_buffer_size || size > self.max_total_buffer_size {
            self.bodies.push_back((id.to_owned(), None));
            return;
        }
        while self.kept.saturating_add(size) > self.max_total_buffer_size {
            let Some(oldest) = self.bodies.iter_mut().find(|(_, body)| body.is_some()) else {
                break;
            };
            if let Some(dropped) = oldest.1.take() {
                self.kept = self.kept.saturating_sub(dropped.bytes.len());
            }
        }
        self.kept = self.kept.saturating_add(size);
        self.bodies.push_back((id.to_owned(), Some(body)));
    }
}

/// A response's body as kept: its bytes, and whether they read as text;
/// for a subresource, its frame's id and URL (without its fragment), by
/// which `Page.getResourceContent` asks for it.
struct KeptBody {
    bytes: Bytes,
    text: bool,
    resource: Option<(String, String)>,
}

impl KeptBody {
    /// As DevTools takes a body: text, or base64.
    fn to_json(&self) -> Value {
        if self.text {
            json!({
                "body": String::from_utf8_lossy(&self.bytes),
                "base64Encoded": false,
            })
        } else {
            json!({ "body": base64(&self.bytes), "base64Encoded": true })
        }
    }
}

/// Blink's `InspectorNetworkAgent`, for every session of the page.
pub(crate) struct NetworkAgent {
    to_browser: BrowserSender,
    /// This renderer's, in its requests' ids (its frames' too).
    prefix: u64,
    sessions: RefCell<HashMap<String, Session>>,
    /// The requests told of, by the renderer's id, until they end.
    requests: RefCell<HashMap<u64, Request>>,
    /// Where a session hears of what machopo can't do.
    log_agent: Rc<LogAgent>,
}

/// CDP `Network.ResourceType` override for requests sharing
/// `RequestDestination::Empty` (Blink's `InspectorNetworkAgent`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NetworkResourceKind {
    /// Derived from `ResourceRequest::destination`.
    Default,
    /// `XMLHttpRequest` (`"XHR"`).
    Xhr,
    /// `navigator.sendBeacon()` (`"Ping"`).
    Ping,
}

impl NetworkAgent {
    pub(crate) fn new(to_browser: BrowserSender, prefix: u64, log_agent: Rc<LogAgent>) -> Self {
        Self {
            to_browser,
            prefix,
            sessions: RefCell::new(HashMap::new()),
            requests: RefCell::new(HashMap::new()),
            log_agent,
        }
    }

    /// Whether any session has `Network` on: the requests sent are worth
    /// telling of (none is looked at otherwise).
    pub(crate) fn enabled(&self) -> bool {
        !self.sessions.borrow().is_empty()
    }

    /// Whether a session has the HTTP cache disabled
    /// (`Network.setCacheDisabled`, until `Network.disable`).
    pub(crate) fn cache_disabled(&self) -> bool {
        self.sessions
            .borrow()
            .values()
            .any(|state| state.cache_disabled)
    }

    /// Whether a session wants the requests' stacks
    /// (`Network.setAttachDebugStack`).
    pub(crate) fn wants_stacks(&self) -> bool {
        self.sessions
            .borrow()
            .values()
            .any(|state| state.attach_debug_stack)
    }

    fn send(&self, session: &str, message: &Value) {
        #[expect(
            clippy::let_underscore_must_use,
            reason = "legacy unhandled send result"
        )]
        let _ = self.to_browser.send(RendererHostMsg::DevToolsMessage {
            session: session.to_owned(),
            message: message.to_string(),
        });
    }

    /// `method`'s event, `params`, to `sessions` that still have `Network`
    /// on.
    fn tell(&self, sessions: &[String], method: &str, params: &Value) {
        let message = json!({ "method": method, "params": params });
        let on = self.sessions.borrow();
        for session in sessions.iter().filter(|session| on.contains_key(*session)) {
            self.send(session, &message);
        }
    }

    /// What DevTools calls the renderer's request `request_id`.
    pub(crate) fn request_id(&self, request_id: u64) -> String {
        format!("{:016x}.{request_id}", self.prefix)
    }

    /// Request `request_id`, `request`, goes now, from `frame`, asked for
    /// by `initiator` (`Network.requestWillBeSent`, to each session with
    /// `Network` on; each keeps its body).
    pub(crate) fn will_send(
        &self,
        request_id: u64,
        request: &ResourceRequest,
        resource_kind: NetworkResourceKind,
        frame: RequestFrame,
        initiator: Option<&Initiator>,
    ) {
        let sessions: Vec<String> = self.sessions.borrow().keys().cloned().collect();
        if sessions.is_empty() {
            return;
        }
        let id = self.request_id(request_id);
        let kind = match resource_kind {
            NetworkResourceKind::Xhr => "XHR",
            NetworkResourceKind::Ping => "Ping",
            NetworkResourceKind::Default => resource_type(request.destination),
        };
        let loader_id = frame.loader_id;
        let initiator = Initiator::to_json(initiator);
        let (timestamp, wall_time) = (TimeTicks::now().as_secs_f64(), wall_time());
        let mut sessions_told = Vec::new();
        for session in &sessions {
            let max_post_data_size = {
                let mut on = self.sessions.borrow_mut();
                let Some(state) = on.get_mut(session) else {
                    continue;
                };
                if let Some(body) = request.body.as_ref().and_then(RequestBody::bytes) {
                    state.post_data.insert(id.clone(), body.to_vec());
                }
                state.max_post_data_size
            };
            let params = json!({
                "requestId": id,
                "loaderId": loader_id,
                "documentURL": frame.document_url,
                "request": request_json(request, max_post_data_size),
                "timestamp": timestamp,
                "wallTime": wall_time,
                "initiator": initiator,
                "redirectHasExtraInfo": false,
                "type": kind,
                "frameId": frame.frame_id,
                "hasUserGesture": false,
            });
            self.send(
                session,
                &json!({ "method": "Network.requestWillBeSent", "params": params }),
            );
            sessions_told.push(session.clone());
        }
        self.requests.borrow_mut().insert(
            request_id,
            Request {
                id,
                loader_id,
                frame_id: frame.frame_id,
                document_url: frame.document_url,
                kind,
                initiator,
                sessions: sessions_told,
            },
        );
    }

    /// Request `request_id` reached `redirect`: the request it leads to
    /// goes under the same id, with the redirect's response
    /// (`Network.requestWillBeSent` with `redirectResponse`).
    pub(crate) fn did_redirect(&self, request_id: u64, redirect: &RedirectInfo) {
        let requests = self.requests.borrow();
        let Some(known) = requests.get(&request_id) else {
            return;
        };
        let next = json!({
            "url": redirect.new_url,
            "method": redirect.new_method,
            "headers": {},
            "initialPriority": priority(known.kind),
            "referrerPolicy": "strict-origin-when-cross-origin",
            "mixedContentType": "none",
        });
        let params = json!({
            "requestId": known.id,
            "loaderId": known.loader_id,
            "documentURL": known.document_url,
            "request": next,
            "timestamp": TimeTicks::now().as_secs_f64(),
            "wallTime": wall_time(),
            "initiator": known.initiator,
            "redirectHasExtraInfo": false,
            "redirectResponse": response_json(&redirect.response),
            "type": known.kind,
            "frameId": known.frame_id,
            "hasUserGesture": false,
        });
        self.tell(&known.sessions, "Network.requestWillBeSent", &params);
    }

    /// Request `request_id` ended with `result` (`responseReceived`,
    /// `dataReceived` and `loadingFinished`, or `loadingFailed`); each
    /// session told of it keeps its body.
    pub(crate) fn did_finish(&self, request_id: u64, result: &LoadResult) {
        let _part = memory::part(Part::DevTools);
        let Some(known) = self.requests.borrow_mut().remove(&request_id) else {
            return;
        };
        let response = match result {
            Ok(response) => response,
            Err(error) => {
                self.failed(&known, Some(error));
                return;
            }
        };
        let end = response
            .head
            .timing
            .map_or_else(TimeTicks::now, |timing| timing.response_end);
        self.tell(
            &known.sessions,
            "Network.responseReceived",
            &json!({
                "requestId": known.id,
                "loaderId": known.loader_id,
                "timestamp": response
                    .head.timing
                    .map_or(end, |timing| timing.receive_headers_end)
                    .as_secs_f64(),
                "type": known.kind,
                "response": response_json(&response.head),
                "hasExtraInfo": false,
                "frameId": known.frame_id,
            }),
        );
        let body_length = response.body.len();
        if body_length > 0 {
            self.tell(
                &known.sessions,
                "Network.dataReceived",
                &json!({
                    "requestId": known.id,
                    "timestamp": end.as_secs_f64(),
                    "dataLength": body_length,
                    "encodedDataLength": response.encoded_body_length,
                }),
            );
        }
        self.tell(
            &known.sessions,
            "Network.loadingFinished",
            &json!({
                "requestId": known.id,
                "timestamp": end.as_secs_f64(),
                "encodedDataLength": response
                    .head.encoded_headers_length
                    .saturating_add(response.encoded_body_length),
            }),
        );
        let text = is_text(&response.head.mime_type) && std::str::from_utf8(&response.body).is_ok();
        let url = response.head.url.split('#').next().unwrap_or_default();
        let mut sessions = self.sessions.borrow_mut();
        for session in &known.sessions {
            if let Some(state) = sessions.get_mut(session) {
                state.keep(
                    &known.id,
                    KeptBody {
                        bytes: response.body.as_bytes().clone(),
                        text,
                        resource: Some((known.frame_id.clone(), url.to_owned())),
                    },
                );
            }
        }
    }

    /// The renderer cancelled request `request_id`
    /// (`Network.loadingFailed`, `canceled`).
    pub(crate) fn did_cancel(&self, request_id: u64) {
        let known = self.requests.borrow_mut().remove(&request_id);
        if let Some(known) = known {
            self.failed(&known, None);
        }
    }

    /// `known` failed with `error`, or was cancelled.
    fn failed(&self, known: &Request, error: Option<&NetError>) {
        let error_text = error.map_or_else(|| "net::ERR_ABORTED".to_owned(), NetError::error_text);
        let mut params = json!({
            "requestId": known.id,
            "timestamp": TimeTicks::now().as_secs_f64(),
            "type": known.kind,
            "errorText": error_text,
            "canceled": error.is_none(),
        });
        if let Some(reason) = error.and_then(NetError::devtools_blocked_reason) {
            params["blockedReason"] = reason.into();
        }
        self.tell(&known.sessions, "Network.loadingFailed", &params);
    }

    /// `length` more bytes came of the body of the document navigation
    /// `navigation_id` committed (Blink's `probe::DidReceiveData`; its id
    /// is the navigation's). How many came over the network only its end
    /// tells (`navigation_finished`'s `encodedDataLength`).
    pub(crate) fn navigation_data_received(&self, navigation_id: u64, length: usize) {
        let sessions: Vec<String> = self.sessions.borrow().keys().cloned().collect();
        if sessions.is_empty() {
            return;
        }
        self.tell(
            &sessions,
            "Network.dataReceived",
            &json!({
                "requestId": navigation_id.to_string(),
                "timestamp": TimeTicks::now().as_secs_f64(),
                "dataLength": length,
                "encodedDataLength": 0,
            }),
        );
    }

    /// The body of the document navigation `navigation_id` committed has
    /// all come, `body`, of `mime_type`, and its load ended as `loaded`
    /// says: `Network.loadingFinished`, or `loadingFailed` if its body
    /// stopped short, `canceled` if its load was stopped, as Blink's
    /// `probe::DidFailLoading`; each session keeps the body.
    pub(crate) fn navigation_finished(
        &self,
        navigation_id: u64,
        body: &Bytes,
        mime_type: &str,
        loaded: &NavigationLoad,
    ) {
        let sessions: Vec<String> = self.sessions.borrow().keys().cloned().collect();
        if sessions.is_empty() {
            return;
        }
        let id = navigation_id.to_string();
        let (end, encoded_body_length) = loaded.end.as_ref().map_or_else(
            || (TimeTicks::now(), 0),
            |end| (end.completion_time, end.encoded_body_length),
        );
        let end = end.as_secs_f64();
        match loaded.end.as_ref().and_then(|end| end.error.as_ref()) {
            Some(error) => self.tell(
                &sessions,
                "Network.loadingFailed",
                &json!({
                    "requestId": id,
                    "timestamp": end,
                    "type": "Document",
                    "errorText": error.error_text(),
                    "canceled": error.code == protocol::network::NetErrorCode::Aborted,
                }),
            ),
            None => self.tell(
                &sessions,
                "Network.loadingFinished",
                &json!({
                    "requestId": id,
                    "timestamp": end,
                    "encodedDataLength": loaded
                        .encoded_headers_length
                        .saturating_add(encoded_body_length),
                }),
            ),
        }
        let text = is_text(mime_type) && std::str::from_utf8(body).is_ok();
        let mut on = self.sessions.borrow_mut();
        for state in on.values_mut() {
            state.keep(
                &id,
                KeptBody {
                    bytes: body.clone(),
                    text,
                    // The document's own, which `Page` has.
                    resource: None,
                },
            );
        }
    }

    /// The main frame has a new document: the bodies kept go (Blink's
    /// agent clears its resources' data for the new document).
    pub(crate) fn main_frame_navigated(&self) {
        for state in self.sessions.borrow_mut().values_mut() {
            state.bodies.clear();
            state.kept = 0;
            state.post_data.clear();
        }
    }

    /// `session` has gone.
    pub(crate) fn detach(&self, session: &str) {
        self.sessions.borrow_mut().remove(session);
    }

    /// What `session` has on, for the tab's next renderer to go on from
    /// (Blink's `InspectorAgentState`): none if nothing. Its settings; not the bodies kept, which
    /// were the renderer's requests'.
    pub(crate) fn state(&self, session: &str) -> Option<Value> {
        self.sessions.borrow().get(session).map(|state| {
            json!({
                "maxTotalBufferSize": state.max_total_buffer_size,
                "maxResourceBufferSize": state.max_resource_buffer_size,
                "maxPostDataSize": state.max_post_data_size,
                "attachDebugStack": state.attach_debug_stack,
                "cacheDisabled": state.cache_disabled,
            })
        })
    }

    /// `session` goes on with `Network` on as `state` has it.
    pub(crate) fn restore(&self, session: &str, state: &Value) {
        let mut restored = Session::new(state);
        restored.attach_debug_stack = state["attachDebugStack"].as_bool().unwrap_or(false);
        restored.cache_disabled = state["cacheDisabled"].as_bool().unwrap_or(false);
        self.sessions
            .borrow_mut()
            .insert(session.to_owned(), restored);
    }

    /// Answers `message`, a command of `session`'s, if it is one of the
    /// agent's: whether it was ([`Self::dispatch`], its answer sent).
    #[cfg(test)]
    pub(crate) fn handle(&self, session: &str, message: &str) -> bool {
        self.dispatch(session, message)
            .map(|answer| self.send(session, &answer))
            .is_some()
    }

    /// `message`, a command of `session`'s, taken if it is one of the
    /// agent's: its answer, for the render thread to send once the
    /// browser has what the command turned on.
    pub(crate) fn dispatch(&self, session: &str, message: &str) -> Option<Value> {
        let command = serde_json::from_str::<Value>(message).ok()?;
        let method = command.get("method").and_then(Value::as_str)?;
        let params = command.get("params").cloned().unwrap_or(Value::Null);
        let result = match method {
            "Network.enable" => {
                self.sessions
                    .borrow_mut()
                    .insert(session.to_owned(), Session::new(&params));
                Ok(json!({}))
            }
            "Network.disable" => {
                self.sessions.borrow_mut().remove(session);
                Ok(json!({}))
            }
            "Network.getResponseBody" => self.response_body(session, &params),
            "Network.getRequestPostData" => self.post_data(session, &params),
            "Network.setAttachDebugStack" => match self.sessions.borrow_mut().get_mut(session) {
                Some(state) => {
                    state.attach_debug_stack = params
                        .get("enabled")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    Ok(json!({}))
                }
                None => Err((SERVER_ERROR, "Domain must be enabled".to_owned())),
            },
            "Network.setCacheDisabled" => match self.sessions.borrow_mut().get_mut(session) {
                Some(state) => {
                    state.cache_disabled = params
                        .get("cacheDisabled")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    Ok(json!({}))
                }
                None => Err((SERVER_ERROR, "Domain must be enabled".to_owned())),
            },
            // What machopo does anyway: no service workers.
            "Network.setBypassServiceWorker" => Ok(json!({})),
            "Network.setBlockedURLs" => {
                let blocks = params
                    .get("urlPatterns")
                    .and_then(Value::as_array)
                    .is_some_and(|patterns| {
                        patterns.iter().any(|pattern| {
                            pattern.get("block").and_then(Value::as_bool) != Some(false)
                        })
                    })
                    || params
                        .get("urls")
                        .and_then(Value::as_array)
                        .is_some_and(|urls| !urls.is_empty());
                if blocks {
                    self.cant(session, method, "block requests")
                } else {
                    Ok(json!({}))
                }
            }
            "Network.overrideNetworkState" => {
                if is_unthrottled(&params) {
                    Ok(json!({}))
                } else {
                    self.cant(session, method, "take the network offline or throttle it")
                }
            }
            "Network.setExtraHTTPHeaders" => {
                let none = params
                    .get("headers")
                    .and_then(Value::as_object)
                    .is_none_or(serde_json::Map::is_empty);
                if none {
                    Ok(json!({}))
                } else {
                    self.cant(session, method, "add headers to requests")
                }
            }
            _ => return None,
        };
        let id = command.get("id").cloned().unwrap_or(Value::Null);
        let answer = match result {
            Ok(result) => json!({ "id": id, "result": result }),
            Err((code, message)) => {
                json!({ "id": id, "error": { "code": code, "message": message } })
            }
        };
        Some(answer)
    }

    /// `method`'s answer when it asks for what machopo can't do, `what`: an
    /// error, and a warning in `session`'s log, as DevTools' front end
    /// doesn't show the error (Chrome does all of these).
    fn cant(&self, session: &str, method: &str, what: &str) -> Result<Value, (i64, String)> {
        let message = format!("machopo can't {what}");
        self.log_agent.warn(session, format!("{method}: {message}"));
        Err((SERVER_ERROR, message))
    }

    /// `Network.getResponseBody`, of the bodies `session` kept.
    fn response_body(&self, session: &str, params: &Value) -> Result<Value, (i64, String)> {
        let Some(id) = params.get("requestId").and_then(Value::as_str) else {
            return Err((INVALID_PARAMS, "requestId is needed".to_owned()));
        };
        let sessions = self.sessions.borrow();
        let found = sessions
            .get(session)
            .and_then(|state| state.bodies.iter().rev().find(|(kept, _)| kept == id));
        match found {
            None => Err((
                SERVER_ERROR,
                "No resource with given identifier found".to_owned(),
            )),
            Some((_, None)) => Err((
                SERVER_ERROR,
                "Request content was evicted from inspector cache".to_owned(),
            )),
            Some((_, Some(body))) => Ok(body.to_json()),
        }
    }

    /// The newest body `session` kept of frame `frame_id`'s subresource
    /// `url` (without its fragment), as `Page.getResourceContent` answers.
    pub(crate) fn kept_content(&self, session: &str, frame_id: &str, url: &str) -> Option<Value> {
        let sessions = self.sessions.borrow();
        let body = sessions
            .get(session)?
            .bodies
            .iter()
            .rev()
            .find_map(|(_, body)| {
                body.as_ref().filter(|body| {
                    body.resource
                        .as_ref()
                        .is_some_and(|(frame, kept)| frame == frame_id && kept == url)
                })
            })?;
        let mut content = body.to_json();
        let object = content.as_object_mut()?;
        let text = object.remove("body")?;
        object.insert("content".into(), text);
        Some(content)
    }

    /// `Network.getRequestPostData`, of the requests `session` was told of.
    fn post_data(&self, session: &str, params: &Value) -> Result<Value, (i64, String)> {
        let Some(id) = params.get("requestId").and_then(Value::as_str) else {
            return Err((INVALID_PARAMS, "requestId is needed".to_owned()));
        };
        self.sessions
            .borrow()
            .get(session)
            .and_then(|state| state.post_data.get(id))
            .map(|body| json!({ "postData": String::from_utf8_lossy(body) }))
            .ok_or_else(|| {
                (
                    SERVER_ERROR,
                    "No post data available for the request".to_owned(),
                )
            })
    }
}

/// Whether `Network.overrideNetworkState` (or `emulateNetworkConditions`'
/// params) asks for the network as it is: online, no latency, no limit.
fn is_unthrottled(params: &Value) -> bool {
    let number = |name: &str| params.get(name).and_then(Value::as_f64).unwrap_or(0.0);
    params.get("offline").and_then(Value::as_bool) != Some(true)
        && number("latency") <= 0.0
        && number("downloadThroughput") <= 0.0
        && number("uploadThroughput") <= 0.0
}

/// Whether a body of MIME type `mime_type` reads as text (Blink's
/// `IsTextBasedMIMEType`, roughly).
fn is_text(mime_type: &str) -> bool {
    mime_type.starts_with("text/")
        || mime_type.ends_with("+json")
        || mime_type.ends_with("+xml")
        || matches!(
            mime_type,
            "application/json"
                | "application/javascript"
                | "application/ecmascript"
                | "application/xml"
                | "application/x-javascript"
                | "image/svg+xml"
        )
}

/// `bytes` in standard base64.
fn base64(bytes: &[u8]) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

#[cfg(test)]
mod tests {
    use protocol::network::{BodyPart, NetErrorCode, RequestDestination, ResponseTainting, Upload};

    use super::*;

    /// What was sent: each message's session and JSON.
    fn sent(
        from: &crossbeam_channel::Receiver<protocol::renderer::Routed<RendererHostMsg>>,
    ) -> Vec<(String, Value)> {
        from.try_iter()
            .map(|routed| match routed.msg {
                RendererHostMsg::DevToolsMessage { session, message } => {
                    (session, serde_json::from_str(&message).unwrap())
                }
                other => panic!("{other:?}"),
            })
            .collect()
    }

    /// The methods of the events `session` was sent, in order.
    fn methods(sent: &[(String, Value)], session: &str) -> Vec<String> {
        sent.iter()
            .filter(|(to, message)| to == session && message.get("method").is_some())
            .map(|(_, message)| message["method"].as_str().unwrap().to_owned())
            .collect()
    }

    fn agent() -> (
        NetworkAgent,
        crossbeam_channel::Receiver<protocol::renderer::Routed<RendererHostMsg>>,
    ) {
        let (to_browser, from) = crossbeam_channel::unbounded();
        let log = Rc::new(LogAgent::new(to_browser.clone().into()));
        (NetworkAgent::new(to_browser.into(), 0xab, log), from)
    }

    fn command(method: &str, params: Value) -> String {
        json!({ "id": 1, "method": method, "params": params }).to_string()
    }

    fn frame() -> RequestFrame {
        RequestFrame {
            frame_id: "F".into(),
            loader_id: "L".into(),
            document_url: "https://a.test/".into(),
        }
    }

    fn response(url: &str, mime_type: &str, body: &[u8]) -> protocol::network::ResourceResponse {
        protocol::network::ResourceResponse {
            head: protocol::network::ResponseHead {
                url: url.into(),
                status: 200,
                status_text: "OK".into(),
                redirected: false,
                tainting: ResponseTainting::Basic,
                mime_type: mime_type.into(),
                charset: None,
                headers: Vec::new(),
                timing: None,
                remote_address: None,
                protocol: "http/1.1".into(),
                encoded_headers_length: 10,
                cache_state: protocol::network::CacheState::NotCached,
                fresh_until: None,
                timing_allow_passed: false,
                effective_referrer: None,
                permanent_redirect_url: None,
                activate_storage_access_load: false,
            },
            encoded_body_length: 3,
            body: protocol::BigBuffer::copy_from_slice(body),
        }
    }

    /// Nothing is told, or kept, before a session turns `Network` on: a
    /// request sent then ends untold.
    #[test]
    fn nothing_is_told_without_a_session() {
        let (agent, from) = agent();
        assert!(!agent.enabled());
        let request =
            ResourceRequest::try_new("https://a.test/i.png", RequestDestination::Image).unwrap();
        agent.will_send(1, &request, NetworkResourceKind::Default, frame(), None);
        agent.did_finish(1, &Ok(response("https://a.test/i.png", "image/png", b"x")));
        assert!(sent(&from).is_empty());
        assert!(agent.handle("s", &command("Network.enable", json!({}))));
        assert!(agent.enabled());
        agent.did_finish(1, &Ok(response("https://a.test/i.png", "image/png", b"x")));
        assert_eq!(methods(&sent(&from), "s"), Vec::<String>::new());
    }

    /// A request is told from its frame and document, with who asked,
    /// under the renderer's id; its redirect under the same, its end with
    /// its response, its data and its length; its body kept, as text or
    /// base64, and for `Page.getResourceContent` by its frame and URL.
    #[test]
    fn a_request_is_told_as_it_goes_and_ends() {
        let (agent, from) = agent();
        agent.handle("s", &command("Network.enable", json!({})));
        sent(&from);
        let request =
            ResourceRequest::try_new("https://a.test/s.css", RequestDestination::Style).unwrap();
        let parser = Initiator::Parser {
            url: "https://a.test/".into(),
            line: 1,
        };
        agent.will_send(
            7,
            &request,
            NetworkResourceKind::Default,
            frame(),
            Some(&parser),
        );
        let redirect = RedirectInfo {
            new_url: "https://a.test/t.css".into(),
            new_method: "GET".into(),
            response: response("https://a.test/s.css", "text/html", b"").head,
            insecure_scheme_was_upgraded: false,
        };
        agent.did_redirect(7, &redirect);
        agent.did_finish(
            7,
            &Ok(response("https://a.test/t.css#x", "text/css", b"p{}")),
        );
        let told = sent(&from);
        assert_eq!(
            methods(&told, "s"),
            [
                "Network.requestWillBeSent",
                "Network.requestWillBeSent",
                "Network.responseReceived",
                "Network.dataReceived",
                "Network.loadingFinished"
            ]
        );
        let first = &told[0].1["params"];
        assert_eq!(first["requestId"], "00000000000000ab.7");
        assert_eq!(
            (&first["frameId"], &first["loaderId"], &first["documentURL"]),
            (&json!("F"), &json!("L"), &json!("https://a.test/"))
        );
        assert_eq!(first["type"], "Stylesheet");
        assert_eq!(
            first["initiator"],
            json!({ "type": "parser", "url": "https://a.test/", "lineNumber": 1 })
        );
        let redirected = &told[1].1["params"];
        assert_eq!(redirected["requestId"], first["requestId"]);
        assert_eq!(redirected["request"]["url"], "https://a.test/t.css");
        assert_eq!(redirected["initiator"], first["initiator"], "told again");
        assert!(redirected.get("redirectResponse").is_some());
        assert_eq!(told[3].1["params"]["dataLength"], 3);
        assert_eq!(told[4].1["params"]["encodedDataLength"], 13);
        agent.handle(
            "s",
            &command(
                "Network.getResponseBody",
                json!({ "requestId": "00000000000000ab.7" }),
            ),
        );
        assert_eq!(
            sent(&from)[0].1["result"],
            json!({ "body": "p{}", "base64Encoded": false })
        );
        assert_eq!(
            agent.kept_content("s", "F", "https://a.test/t.css"),
            Some(json!({ "content": "p{}", "base64Encoded": false }))
        );
        assert_eq!(agent.kept_content("s", "G", "https://a.test/t.css"), None);
        assert_eq!(agent.kept_content("t", "F", "https://a.test/t.css"), None);
        // Ended: a late answer for it is no one's.
        agent.did_finish(7, &Ok(response("https://a.test/t.css", "text/css", b"")));
        assert!(sent(&from).is_empty());

        let image =
            ResourceRequest::try_new("https://a.test/i.png", RequestDestination::Image).unwrap();
        agent.will_send(8, &image, NetworkResourceKind::Default, frame(), None);
        agent.did_finish(
            8,
            &Ok(response(
                "https://a.test/i.png",
                "image/png",
                &[0xff, 0, 0x10],
            )),
        );
        assert_eq!(
            sent(&from)[0].1["params"]["initiator"],
            json!({ "type": "other" })
        );
        assert_eq!(
            agent.kept_content("s", "F", "https://a.test/i.png"),
            Some(json!({ "content": "/wAQ", "base64Encoded": true }))
        );

        for destination in [RequestDestination::Audio, RequestDestination::Video] {
            let media = ResourceRequest::try_new("https://a.test/s.mp4", destination).unwrap();
            agent.will_send(9, &media, NetworkResourceKind::Default, frame(), None);
            let params = &sent(&from)[0].1["params"];
            assert_eq!(params["type"], "Media");
            assert_eq!(params["request"]["initialPriority"], "Low");
        }
    }

    /// A failure and a cancel end in `loadingFailed`, told apart; a
    /// request's body is told within the session's limit and kept for
    /// `getRequestPostData`; each session keeps what it was told, and one
    /// that turned `Network` off is told no more.
    #[test]
    fn failures_bodies_and_sessions() {
        let (agent, from) = agent();
        agent.handle(
            "s",
            &command("Network.enable", json!({ "maxPostDataSize": 3 })),
        );
        agent.handle(
            "t",
            &command("Network.enable", json!({ "maxPostDataSize": 10 })),
        );
        sent(&from);
        let mut post =
            ResourceRequest::try_new("https://a.test/post", RequestDestination::Empty).unwrap();
        post.method = "POST".into();
        post.body = RequestBody::of([Upload::Data(protocol::BigBuffer::from_static(b"x=12345"))]);
        agent.will_send(1, &post, NetworkResourceKind::Default, frame(), None);
        let told = sent(&from);
        let of = |session: &str| {
            told.iter()
                .find(|(to, _)| to == session)
                .map(|(_, message)| message["params"]["request"].clone())
                .unwrap()
        };
        assert!(of("s").get("postData").is_none(), "longer than 3");
        assert_eq!(of("t")["postData"], "x=12345");
        agent.handle(
            "s",
            &command(
                "Network.getRequestPostData",
                json!({ "requestId": "00000000000000ab.1" }),
            ),
        );
        assert_eq!(sent(&from)[0].1["result"]["postData"], "x=12345");
        // A body the message doesn't carry, kept here for the browser to
        // pull, is told as well.
        let mut large = post.clone();
        let text = "y".repeat(70 << 10);
        large.body = RequestBody::of([Upload::Data(text.clone().into())]);
        assert!(matches!(
            large.body.as_ref().unwrap().parts().next(),
            Some(BodyPart::Getter(_))
        ));
        agent.will_send(3, &large, NetworkResourceKind::Default, frame(), None);
        let told = sent(&from);
        let to_t = told.iter().find(|(to, _)| to == "t").unwrap();
        assert_eq!(to_t.1["params"]["request"]["hasPostData"], true);
        agent.handle(
            "t",
            &command(
                "Network.getRequestPostData",
                json!({ "requestId": "00000000000000ab.3" }),
            ),
        );
        assert_eq!(sent(&from)[0].1["result"]["postData"], text.as_str());

        agent.handle("t", &command("Network.disable", json!({})));
        sent(&from);
        let refused = Err(NetError::new(NetErrorCode::ConnectionRefused, ""));
        agent.did_finish(1, &refused);
        let told = sent(&from);
        assert_eq!(methods(&told, "s"), ["Network.loadingFailed"]);
        assert_eq!(methods(&told, "t"), Vec::<String>::new());
        assert_eq!(
            (
                &told[0].1["params"]["errorText"],
                &told[0].1["params"]["canceled"]
            ),
            (&json!("net::ERR_CONNECTION_REFUSED"), &json!(false))
        );
        agent.will_send(2, &post, NetworkResourceKind::Default, frame(), None);
        sent(&from);
        agent.did_cancel(2);
        agent.did_cancel(2);
        let told = sent(&from);
        assert_eq!(told.len(), 1, "once");
        assert_eq!(
            (
                &told[0].1["params"]["errorText"],
                &told[0].1["params"]["canceled"]
            ),
            (&json!("net::ERR_ABORTED"), &json!(true))
        );
        // A new document: the bodies go.
        agent.main_frame_navigated();
        agent.handle(
            "s",
            &command(
                "Network.getRequestPostData",
                json!({ "requestId": "00000000000000ab.1" }),
            ),
        );
        assert!(sent(&from)[0].1.get("error").is_some());
    }

    /// A navigation's load, as far as its head, that ended as `error`
    /// says.
    fn navigation_load(error: Option<NetErrorCode>) -> NavigationLoad {
        NavigationLoad {
            status: 200,
            status_text: "OK".into(),
            encoded_headers_length: 10,
            cache_state: protocol::network::CacheState::NotCached,
            timing: None,
            redirects: protocol::renderer::RedirectSummary::default(),
            protocol: "http/1.1".into(),
            content_encoding: None,
            server_timing: None,
            end: Some(protocol::network::CompletionStatus {
                error: error.map(|code| NetError::new(code, "")),
                encoded_body_length: 4,
                decoded_body_length: 4,
                completion_time: TimeTicks::now(),
            }),
        }
    }

    /// A navigation's document is told of as its body comes: each piece,
    /// then its end, a failure if its body stopped short (a load stopped's
    /// canceled), as Blink's `probe::DidFailLoading`.
    #[test]
    fn a_navigations_end_is_told_as_it_was() {
        let (agent, from) = agent();
        agent.handle("s", &command("Network.enable", json!({})));
        sent(&from);
        let body = Bytes::from_static(b"<p>x");
        for (id, error) in [
            (1, None),
            (2, Some(NetErrorCode::ContentDecodingFailed)),
            (3, Some(NetErrorCode::Aborted)),
        ] {
            agent.navigation_data_received(id, body.len());
            agent.navigation_finished(id, &body, "text/html", &navigation_load(error));
        }
        let told: Vec<(String, Value)> = sent(&from)
            .into_iter()
            .filter(|(to, _)| to == "s")
            .map(|(_, message)| {
                let params = &message["params"];
                (
                    message["method"].as_str().unwrap().to_owned(),
                    json!([params["requestId"], params["errorText"], params["canceled"]]),
                )
            })
            .collect();
        assert_eq!(
            told,
            [
                ("Network.dataReceived".to_owned(), json!(["1", null, null])),
                (
                    "Network.loadingFinished".to_owned(),
                    json!(["1", null, null])
                ),
                ("Network.dataReceived".to_owned(), json!(["2", null, null])),
                (
                    "Network.loadingFailed".to_owned(),
                    json!(["2", "net::ERR_CONTENT_DECODING_FAILED", false])
                ),
                ("Network.dataReceived".to_owned(), json!(["3", null, null])),
                (
                    "Network.loadingFailed".to_owned(),
                    json!(["3", "net::ERR_ABORTED", true])
                ),
            ]
        );
    }

    /// Stacks are wanted once a session asks (`Network.setAttachDebugStack`),
    /// which it can't before turning `Network` on, and no more once it
    /// goes.
    #[test]
    fn stacks_are_wanted_while_a_session_asks() {
        let (agent, from) = agent();
        let attach = command("Network.setAttachDebugStack", json!({ "enabled": true }));
        agent.handle("s", &attach);
        assert!(sent(&from)[0].1.get("error").is_some());
        assert!(!agent.wants_stacks());
        agent.handle("s", &command("Network.enable", json!({})));
        agent.handle("s", &attach);
        assert!(agent.wants_stacks());
        agent.handle(
            "s",
            &command("Network.setAttachDebugStack", json!({ "enabled": false })),
        );
        assert!(!agent.wants_stacks());
        agent.handle("s", &attach);
        agent.detach("s");
        assert!(!agent.wants_stacks() && !agent.enabled());
    }

    /// What a session has on goes to another renderer's agent as it was:
    /// `Network` and its settings.
    #[test]
    fn a_sessions_network_goes_on_in_another_agent() {
        let (agent, _from) = agent();
        assert_eq!(agent.state("a"), None);
        let command = |method: &str, params: Value| {
            json!({ "id": 1, "method": method, "params": params }).to_string()
        };
        assert!(agent.handle(
            "a",
            &command(
                "Network.enable",
                json!({ "maxTotalBufferSize": 1000, "maxPostDataSize": 10 })
            )
        ));
        assert!(agent.handle(
            "a",
            &command("Network.setCacheDisabled", json!({ "cacheDisabled": true }))
        ));
        assert!(agent.handle(
            "a",
            &command("Network.setAttachDebugStack", json!({ "enabled": true }))
        ));
        let state = agent.state("a").expect("on");
        let (next, _from) = self::agent();
        next.restore("a", &state);
        assert!(next.cache_disabled());
        assert!(next.wants_stacks());
        assert_eq!(next.state("a"), Some(state));
    }

    #[test]
    fn ping_resource_kind_reports_ping_type() {
        let (agent, from) = agent();
        agent.handle("s", &command("Network.enable", json!({})));
        sent(&from);
        let mut ping =
            ResourceRequest::try_new("https://a.test/beacon", RequestDestination::Empty).unwrap();
        ping.method = "POST".into();
        ping.keepalive = true;
        agent.will_send(9, &ping, NetworkResourceKind::Ping, frame(), None);
        let told = sent(&from);
        assert_eq!(told.len(), 1);
        assert_eq!(told[0].1["params"]["type"], "Ping");
    }
}
