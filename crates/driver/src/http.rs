//! WebDriver's HTTP API: HTTP/1.1 with hyper, the routes and commands of
//! the `webdriver` crate (`standard_routes`, `WebDriverMessage::from_http`),
//! and the answers' JSON, with machopodriver's own commands under
//! `/session/{sessionId}/machopo/` (chromedriver's are under `goog/`).
//! The requests a page in a browser could send are
//! refused, as the crate's own server does: a `Host` other than this
//! server (a domain that isn't `localhost`, or another port), any
//! `Origin`, and a POST with a content type a form can send.

use std::convert::Infallible;
use std::net::{SocketAddr, TcpListener};
use std::sync::Arc;
use std::thread::JoinHandle;

use base::numerics::saturated_cast;
use crossbeam_channel::Sender;
use http_body_util::{BodyExt, Full};
use hyper::body::{Bytes, Incoming};
use hyper::header::{CACHE_CONTROL, CONTENT_TYPE, HOST, ORIGIN};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use serde_json::Value;
use tokio::sync::oneshot;
use url::{Host, Url};
use webdriver::Parameters;
use webdriver::command::{WebDriverCommand, WebDriverExtensionCommand, WebDriverMessage};
use webdriver::error::{ErrorStatus, WebDriverResult};
use webdriver::httpapi::{Route, WebDriverExtensionRoute, standard_routes};

use crate::error::Failure;

/// machopodriver's own commands (the `webdriver` crate's extension routes,
/// as geckodriver's).
#[derive(Clone, Debug, PartialEq)]
pub enum MachopoRoute {
    /// `POST /session/{sessionId}/machopo/cookies/clear`.
    ClearCookies,
    /// `POST /session/{sessionId}/machopo/permissions/reset`.
    ResetPermissions,
    /// W3C Reporting API §6 `POST /session/{sessionId}/reporting/generate_test_report`.
    GenerateTestReport,
}

/// The command of a [`MachopoRoute`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MachopoCommand {
    /// Deletes every cookie of the session's browser, of every site and
    /// partition (CDP's `Network.clearBrowserCookies`): WPT's runner does
    /// after each test, as Chromium's web tests do
    /// (`WebTestControlHost::ResetBrowserAfterWebTest`). WebDriver's Delete
    /// All Cookies deletes the current document's alone.
    ClearCookies,
    /// Resets all stored Storage Access permissions and active per-document
    /// grants across the session's browser between WPT tests.
    ResetPermissions,
    /// W3C Reporting API §6 `generate_test_report`.
    GenerateTestReport {
        message: String,
        group: Option<String>,
    },
}

impl WebDriverExtensionRoute for MachopoRoute {
    type Command = MachopoCommand;

    fn command(
        &self,
        _: &Parameters,
        body: &Value,
    ) -> WebDriverResult<WebDriverCommand<MachopoCommand>> {
        Ok(WebDriverCommand::Extension(match self {
            Self::ClearCookies => MachopoCommand::ClearCookies,
            Self::ResetPermissions => MachopoCommand::ResetPermissions,
            Self::GenerateTestReport => {
                let obj = body.as_object().ok_or_else(|| {
                    webdriver::error::WebDriverError::new(
                        ErrorStatus::InvalidArgument,
                        "generate_test_report body must be a JSON object",
                    )
                })?;
                let message = obj
                    .get("message")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        webdriver::error::WebDriverError::new(
                            ErrorStatus::InvalidArgument,
                            "generate_test_report requires a non-empty string 'message'",
                        )
                    })?
                    .to_owned();
                let group = match obj.get("group") {
                    None | Some(Value::Null) => None,
                    Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
                    Some(_) => {
                        return Err(webdriver::error::WebDriverError::new(
                            ErrorStatus::InvalidArgument,
                            "generate_test_report 'group' must be a non-empty string",
                        ));
                    }
                };
                MachopoCommand::GenerateTestReport { message, group }
            }
        }))
    }
}

impl WebDriverExtensionCommand for MachopoCommand {
    fn parameters_json(&self) -> Option<Value> {
        None
    }
}

/// A command for the dispatcher, and where its answer (the success's
/// body, or the failure) goes.
pub struct Call {
    pub message: WebDriverMessage<MachopoRoute>,
    pub reply: oneshot::Sender<Result<String, Failure>>,
}

/// A route's path, split.
enum Segment {
    Literal(&'static str),
    /// `{name}`: any segment, as the parameter `name`.
    Parameter(&'static str),
}

struct Routes(Vec<(Method, Vec<Segment>, Route<MachopoRoute>)>);

impl Routes {
    fn new() -> Self {
        Self(
            standard_routes::<MachopoRoute>()
                .into_iter()
                .chain([
                    (
                        Method::POST,
                        "/session/{sessionId}/machopo/cookies/clear",
                        Route::Extension(MachopoRoute::ClearCookies),
                    ),
                    (
                        Method::POST,
                        "/session/{sessionId}/machopo/permissions/reset",
                        Route::Extension(MachopoRoute::ResetPermissions),
                    ),
                    (
                        Method::POST,
                        "/session/{sessionId}/reporting/generate_test_report",
                        Route::Extension(MachopoRoute::GenerateTestReport),
                    ),
                ])
                .map(|(method, path, route)| {
                    let segments = path
                        .split('/')
                        .filter(|part| !part.is_empty())
                        .map(|part| match part.strip_prefix('{') {
                            Some(name) => Segment::Parameter(name.trim_end_matches('}')),
                            None => Segment::Literal(part),
                        })
                        .collect();
                    (method, segments, route)
                })
                .collect(),
        )
    }

    /// The route `method` and `path` are, with the path's parameters: an
    /// unknown path is `unknown command`, an unknown method on a known one
    /// `unknown method`.
    fn find(
        &self,
        method: &Method,
        path: &str,
    ) -> Result<(Route<MachopoRoute>, Parameters), Failure> {
        let parts: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
        let mut known_path = false;
        for (route_method, segments, route) in &self.0 {
            let Some(params) = matches(segments, &parts) else {
                continue;
            };
            known_path = true;
            if route_method == method {
                return Ok((route.clone(), params));
            }
        }
        Err(if known_path {
            Failure::new(ErrorStatus::UnknownMethod, format!("{method} {path}"))
        } else {
            Failure::new(ErrorStatus::UnknownCommand, format!("{method} {path}"))
        })
    }
}

fn matches(segments: &[Segment], parts: &[&str]) -> Option<Parameters> {
    if segments.len() != parts.len() {
        return None;
    }
    let mut params = Parameters::new();
    for (segment, part) in segments.iter().zip(parts) {
        match segment {
            Segment::Literal(literal) if literal == part => {}
            Segment::Literal(_) => return None,
            Segment::Parameter(name) => {
                params.insert((*name).to_owned(), (*part).to_owned());
            }
        }
    }
    Some(params)
}

/// Whether `host` (a `Host` header) is this server: an IP address or
/// `localhost`, at its port.
fn is_this_server(server: SocketAddr, host: &str) -> bool {
    let Ok(url) = Url::parse(&format!("http://{host}")) else {
        return false;
    };
    let host_ok = match url.host() {
        Some(Host::Domain(domain)) => domain.eq_ignore_ascii_case("localhost"),
        Some(Host::Ipv4(_) | Host::Ipv6(_)) => true,
        None => false,
    };
    host_ok && url.port_or_known_default() == Some(server.port())
}

/// A content type a page can POST without asking first (Fetch's
/// CORS-safelisted ones).
fn is_form_content_type(content_type: &str) -> bool {
    let essence = content_type
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    matches!(
        essence.as_str(),
        "application/x-www-form-urlencoded" | "multipart/form-data" | "text/plain"
    )
}

async fn handle(
    request: Request<Incoming>,
    server: SocketAddr,
    routes: Arc<Routes>,
    commands: Sender<Call>,
) -> Result<String, Failure> {
    let refused = |message: &str| Failure::new(ErrorStatus::UnknownError, message);
    let header = |name| {
        request
            .headers()
            .get(name)
            .map(|value: &hyper::header::HeaderValue| {
                value.to_str().unwrap_or("\u{FFFD}").to_owned()
            })
    };
    match header(HOST) {
        Some(host) if is_this_server(server, &host) => {}
        Some(host) => return Err(refused(&format!("Invalid Host header {host}"))),
        None => return Err(refused("Missing Host header")),
    }
    if let Some(origin) = header(ORIGIN) {
        return Err(refused(&format!("Invalid Origin header {origin}")));
    }
    let method = request.method().clone();
    if method == Method::POST && header(CONTENT_TYPE).is_some_and(|ty| is_form_content_type(&ty)) {
        return Err(refused("Invalid Content-Type"));
    }
    let path = request.uri().path().to_owned();
    let (route, params) = routes.find(&method, &path)?;
    let body = request
        .into_body()
        .collect()
        .await
        .map_err(|e| refused(&format!("reading the body: {e}")))?
        .to_bytes();
    let body =
        String::from_utf8(body.to_vec()).map_err(|_| refused("Request body wasn't valid UTF-8"))?;
    tracing::debug!("-> {method} {path} {body}");
    let body = match route {
        Route::PerformActions => integral_numbers(body),
        _ => body,
    };
    let message = WebDriverMessage::from_http(route, &params, &body, method == Method::POST)?;
    let (reply, answer) = oneshot::channel();
    commands
        .send(Call { message, reply })
        .map_err(|_| refused("the dispatcher has gone"))?;
    answer
        .await
        .map_err(|_| refused("the dispatcher has gone"))?
}

/// `body` with its numbers that are whole (`100.0`) written as integers:
/// the spec's integers are Numbers that are whole, which the `webdriver`
/// crate's integer fields (an action's `duration`, a scroll's deltas)
/// don't take as floats; wptrunner's durations are times a float
/// multiplier. Not JSON: as it is, for the crate to refuse.
fn integral_numbers(body: String) -> String {
    fn whole(value: &mut serde_json::Value) {
        match value {
            serde_json::Value::Number(n) => {
                if let Some(f) = n.as_f64().filter(|f| n.is_f64() && f.fract() == 0.0)
                    && f.abs() < 2f64.powi(53)
                {
                    // Exactly: an i64 holds every integer under 2^53.
                    *value = serde_json::Value::from(saturated_cast::<i64, _>(f));
                }
            }
            serde_json::Value::Array(items) => items.iter_mut().for_each(whole),
            serde_json::Value::Object(members) => members.values_mut().for_each(whole),
            _ => {}
        }
    }
    match serde_json::from_str::<serde_json::Value>(&body) {
        Ok(mut value) => {
            whole(&mut value);
            value.to_string()
        }
        Err(_) => body,
    }
}

/// Serves HTTP on `listener`, on a thread of its own.
pub fn serve(
    listener: TcpListener,
    server: SocketAddr,
    commands: Sender<Call>,
) -> std::io::Result<JoinHandle<()>> {
    listener.set_nonblocking(true)?;
    let routes = Arc::new(Routes::new());
    std::thread::Builder::new()
        .name("WebDriverServer".into())
        .spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_io()
                .build()
                .expect("a tokio runtime");
            runtime.block_on(async move {
                let listener =
                    tokio::net::TcpListener::from_std(listener).expect("a nonblocking listener");
                loop {
                    let Ok((stream, _)) = listener.accept().await else {
                        continue;
                    };
                    let (routes, commands) = (routes.clone(), commands.clone());
                    tokio::spawn(async move {
                        let service = service_fn(move |request: Request<Incoming>| {
                            let (routes, commands) = (routes.clone(), commands.clone());
                            async move {
                                let head = request.method() == Method::HEAD;
                                let (status, body) =
                                    match handle(request, server, routes, commands).await {
                                        Ok(body) => (StatusCode::OK, body),
                                        Err(failure) => (failure.status, failure.body()),
                                    };
                                tracing::debug!("<- {status} {body}");
                                let body = if head { String::new() } else { body };
                                let response = Response::builder()
                                    .status(status)
                                    .header(CONTENT_TYPE, "application/json; charset=utf-8")
                                    .header(CACHE_CONTROL, "no-cache")
                                    .body(Full::new(Bytes::from(body)))
                                    .expect("a response");
                                Ok::<_, Infallible>(response)
                            }
                        });
                        let _ = http1::Builder::new()
                            .serve_connection(TokioIo::new(stream), service)
                            .await;
                    });
                }
            });
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find(method: Method, path: &str) -> Result<(String, Parameters), Failure> {
        Routes::new()
            .find(&method, path)
            .map(|(route, params)| (format!("{route:?}"), params))
    }

    #[test]
    fn routes_take_their_parameters() {
        let (route, params) = find(Method::POST, "/session/abc/url").unwrap();
        assert_eq!(route, "Get");
        assert_eq!(params["sessionId"], "abc");
        let (route, params) = find(Method::GET, "/session/abc/url").unwrap();
        assert_eq!(route, "GetCurrentUrl");
        assert_eq!(params.len(), 1);
        assert_eq!(find(Method::POST, "/session").unwrap().0, "NewSession");
        // A trailing slash is the same path.
        assert_eq!(find(Method::GET, "/status/").unwrap().0, "Status");
    }

    #[test]
    fn unknown_paths_and_methods_are_told_apart() {
        let unknown = find(Method::GET, "/fly").unwrap_err();
        assert_eq!(
            (unknown.status, unknown.error.as_ref()),
            (StatusCode::NOT_FOUND, "unknown command")
        );
        let wrong = find(Method::PUT, "/session/abc/url").unwrap_err();
        assert_eq!(
            (wrong.status, wrong.error.as_ref()),
            (StatusCode::METHOD_NOT_ALLOWED, "unknown method")
        );
    }

    #[test]
    fn only_this_server_is_its_host() {
        let server: SocketAddr = "127.0.0.1:4444".parse().unwrap();
        assert!(is_this_server(server, "127.0.0.1:4444"));
        assert!(is_this_server(server, "localhost:4444"));
        assert!(is_this_server(server, "[::1]:4444"));
        assert!(!is_this_server(server, "127.0.0.1:4445"));
        assert!(!is_this_server(server, "127.0.0.1"));
        assert!(!is_this_server(server, "example.com:4444"));
        assert!(!is_this_server(server, "not a host"));
    }

    #[test]
    fn form_content_types_are_refused() {
        assert!(is_form_content_type("text/plain"));
        assert!(is_form_content_type("Text/Plain; charset=utf-8"));
        assert!(is_form_content_type("multipart/form-data; boundary=x"));
        assert!(is_form_content_type("application/x-www-form-urlencoded"));
        assert!(!is_form_content_type("application/json"));
        assert!(!is_form_content_type("application/json; charset=utf-8"));
    }

    #[test]
    fn http_server_refuses_origin_bad_host_and_form_post() {
        use std::io::{Read, Write};
        use std::net::TcpStream;
        use std::time::Duration;

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("local addr");
        let (tx, rx) = crossbeam_channel::unbounded::<Call>();
        let _server = serve(listener, addr, tx).expect("server starts");

        let send_raw = |raw: &str| -> String {
            let mut stream = TcpStream::connect(addr).expect("connects");
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .expect("read timeout");
            stream.write_all(raw.as_bytes()).expect("writes request");
            let mut response = String::new();
            stream
                .read_to_string(&mut response)
                .expect("reads response");
            response
        };

        // Any Origin header is refused before reaching the command dispatcher.
        for origin in ["http://evil.example", "http://127.0.0.1", "null"] {
            let resp = send_raw(&format!(
                "GET /status HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nOrigin: {origin}\r\nConnection: close\r\n\r\n",
                addr.port()
            ));
            assert!(
                resp.starts_with("HTTP/1.1 500 ") && resp.contains("Invalid Origin header"),
                "Origin {origin} must be refused: {resp}"
            );
        }

        // Cross-host / wrong-port Host header is refused.
        let bad_host = send_raw(
            "GET /status HTTP/1.1\r\nHost: evil.example:4444\r\nConnection: close\r\n\r\n",
        );
        assert!(
            bad_host.starts_with("HTTP/1.1 500 ") && bad_host.contains("Invalid Host header"),
            "invalid Host must be refused: {bad_host}"
        );

        // Form-safelisted POST Content-Type is refused.
        let form_post = send_raw(&format!(
            "POST /session HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nContent-Type: text/plain\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}",
            addr.port()
        ));
        assert!(
            form_post.starts_with("HTTP/1.1 500 ") && form_post.contains("Invalid Content-Type"),
            "form Content-Type POST must be refused: {form_post}"
        );

        // None of the refused requests may have reached the dispatcher.
        assert!(
            rx.try_recv().is_err(),
            "refused requests must not reach command dispatcher"
        );

        // A clean WebDriver request without Origin reaches the dispatcher and succeeds.
        let ok_thread = std::thread::spawn(move || {
            let call = rx
                .recv_timeout(Duration::from_secs(5))
                .expect("valid request reaches dispatcher");
            let _ = call
                .reply
                .send(Ok(r#"{"value":{"ready":true}}"#.to_owned()));
        });
        let ok = send_raw(&format!(
            "GET /status HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
            addr.port()
        ));
        ok_thread.join().expect("dispatcher thread finishes");
        assert!(
            ok.starts_with("HTTP/1.1 200 ") && ok.contains(r#""ready":true"#),
            "valid request without Origin must succeed: {ok}"
        );
    }

    #[test]
    fn set_permission_route_parses_storage_access_and_rejects_invalid_arguments() {
        let (route, params) = Routes::new()
            .find(&Method::POST, "/session/s1/permissions")
            .expect("permissions route exists");
        assert!(matches!(route, Route::SetPermission));
        assert_eq!(params["sessionId"], "s1");

        let (reset_route, _) = Routes::new()
            .find(&Method::POST, "/session/s1/machopo/permissions/reset")
            .expect("reset permissions route exists");
        assert!(matches!(
            reset_route,
            Route::Extension(MachopoRoute::ResetPermissions)
        ));

        for state in ["granted", "denied", "prompt"] {
            let body = serde_json::json!({
                "descriptor": { "name": "storage-access" },
                "state": state,
            })
            .to_string();
            let msg = WebDriverMessage::from_http(route.clone(), &params, &body, false)
                .expect("valid permissions payload");
            assert!(matches!(
                msg.command,
                WebDriverCommand::SetPermission(ref p) if p.descriptor.name == "storage-access"
            ));
        }

        for bad in [
            r#"{}"#,
            r#"{"descriptor":{"name":"storage-access"},"state":"allow"}"#,
            r#"{"descriptor":{"name":42},"state":"granted"}"#,
            r#"{"descriptor":"storage-access","state":"granted"}"#,
        ] {
            let err = WebDriverMessage::from_http(route.clone(), &params, bad, false)
                .expect_err("invalid body must fail");
            assert_eq!(
                err.error,
                ErrorStatus::InvalidArgument,
                "bad body {bad} must return invalid argument"
            );
        }
    }

    #[test]
    fn generate_test_report_route_parses_and_validates_params() {
        let (route, params) = Routes::new()
            .find(&Method::POST, "/session/s1/reporting/generate_test_report")
            .expect("generate_test_report route exists");
        assert!(matches!(
            route,
            Route::Extension(MachopoRoute::GenerateTestReport)
        ));
        assert_eq!(params["sessionId"], "s1");

        let ok_default =
            WebDriverMessage::from_http(route.clone(), &params, r#"{"message":"hello"}"#, true)
                .expect("message-only payload");
        assert!(matches!(
            ok_default.command,
            WebDriverCommand::Extension(MachopoCommand::GenerateTestReport {
                ref message,
                group: None,
            }) if message == "hello"
        ));

        let ok_named = WebDriverMessage::from_http(
            route.clone(),
            &params,
            r#"{"message":"hello","group":"ep-1"}"#,
            true,
        )
        .expect("named group payload");
        assert!(matches!(
            ok_named.command,
            WebDriverCommand::Extension(MachopoCommand::GenerateTestReport {
                ref message,
                ref group,
            }) if message == "hello" && group.as_deref() == Some("ep-1")
        ));

        for bad in [
            r#"{}"#,
            r#"{"message":""}"#,
            r#"{"message":42}"#,
            r#"{"message":"ok","group":""}"#,
            r#"{"message":"ok","group":7}"#,
            r#"[]"#,
        ] {
            let err = WebDriverMessage::from_http(route.clone(), &params, bad, true)
                .expect_err("invalid generate_test_report body must fail");
            assert_eq!(
                err.error,
                ErrorStatus::InvalidArgument,
                "bad body {bad} must return invalid argument"
            );
        }
    }
}
