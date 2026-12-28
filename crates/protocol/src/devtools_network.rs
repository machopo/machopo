//! DevTools' `Network` domain's objects as CDP gives them (`Network.Request`,
//! `Network.Response`, `Network.ResourceTiming`...), of the network
//! service's requests and responses: what the renderer's `Network` agent
//! and the browser's DevTools session tell alike.

use ipc::TimeTicks;
use serde_json::{Value, json};

use crate::network::{
    LoadTiming, RequestBody, RequestDestination, ResourceRequest, ResponseHead, TimeSpan,
};

/// `Network.ResourceType` of a request for `destination`.
pub fn resource_type(destination: RequestDestination) -> &'static str {
    match destination {
        RequestDestination::Document | RequestDestination::Iframe => "Document",
        RequestDestination::Style => "Stylesheet",
        RequestDestination::Image => "Image",
        RequestDestination::Font => "Font",
        RequestDestination::Audio | RequestDestination::Video => "Media",
        RequestDestination::Script
        | RequestDestination::Worker
        | RequestDestination::SharedWorker => "Script",
        RequestDestination::Report => "Ping",
        RequestDestination::Json | RequestDestination::Empty => "Fetch",
    }
}

/// Chrome's initial priority of a request of `kind`
/// (`ResourceFetcher::ComputeLoadPriority`, roughly).
pub fn priority(kind: &str) -> &'static str {
    match kind {
        "Document" | "Stylesheet" => "VeryHigh",
        "Image" | "Media" => "Low",
        _ => "High",
    }
}

/// Seconds since the Unix epoch, now (DevTools' `TimeSinceEpoch`).
pub fn wall_time() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |since| since.as_secs_f64())
}

/// Headers as DevTools' `Network.Headers`: an object, the values of a name
/// sent more than once joined with newlines (as Chrome's).
pub fn headers_json(headers: &[(String, String)]) -> Value {
    let mut object = serde_json::Map::new();
    for (name, value) in headers {
        match object.get_mut(name) {
            Some(Value::String(known)) => {
                known.push('\n');
                known.push_str(value);
            }
            _ => {
                object.insert(name.clone(), Value::String(value.clone()));
            }
        }
    }
    Value::Object(object)
}

/// `Network.Request` of `request`, its body as `postData` if no longer
/// than `max_post_data_size`.
pub fn request_json(request: &ResourceRequest, max_post_data_size: usize) -> Value {
    let (url, fragment) = match request.url.split_once('#') {
        Some((url, fragment)) => (url, Some(format!("#{fragment}"))),
        None => (request.url.as_str(), None),
    };
    let referrer_policy = request
        .referrer_policy
        .or_fallback(
            request
                .trusted
                .as_ref()
                .map_or(Default::default(), |trusted| trusted.referrer_policy),
        )
        .effective()
        .as_str();
    let mut json = json!({
        "url": url,
        "method": request.method,
        "headers": headers_json(&request.headers),
        "initialPriority": priority(resource_type(request.destination)),
        "referrerPolicy": referrer_policy,
        "mixedContentType": "none",
    });
    if let Some(map) = json.as_object_mut() {
        if let Some(fragment) = fragment {
            map.insert("urlFragment".into(), fragment.into());
        }
        if let Some(body) = request.body.as_ref().and_then(RequestBody::bytes) {
            map.insert("hasPostData".into(), true.into());
            if body.len() <= max_post_data_size {
                map.insert("postData".into(), String::from_utf8_lossy(&body).into());
            }
        }
    }
    json
}

/// `Network.Response` of a response's `head`.
pub fn response_json(head: &ResponseHead) -> Value {
    let mut json = json!({
        "url": head.url,
        "status": head.status,
        "statusText": head.status_text,
        "headers": headers_json(&head.headers),
        "mimeType": head.mime_type,
        "charset": head.charset.clone().unwrap_or_default(),
        "connectionReused": head.timing.is_some_and(|timing| timing.connect.is_none())
            && !head.protocol.is_empty()
            && head.remote_address.is_some(),
        "connectionId": 0,
        "fromDiskCache": head.cache_state.is_cached(),
        "fromServiceWorker": false,
        "fromPrefetchCache": false,
        "encodedDataLength": head.encoded_headers_length,
        "protocol": head.protocol,
        "securityState": security_state(&head.url),
    });
    if let Some(map) = json.as_object_mut() {
        if let Some(address) = head.remote_address {
            map.insert("remoteIPAddress".into(), address.ip().to_string().into());
            map.insert("remotePort".into(), address.port().into());
        }
        if let Some(timing) = head.timing {
            map.insert("timing".into(), timing_json(&timing));
            map.insert("responseTime".into(), (wall_time() * 1000.0).into());
        }
    }
    json
}

/// `Network.ResourceTiming` of `timing`: `requestTime` in seconds, the rest
/// milliseconds after it, -1 for what didn't happen.
pub fn timing_json(timing: &LoadTiming) -> Value {
    let start = timing.request_start;
    let ms = |at: TimeTicks| at.saturating_since(start).as_secs_f64() * 1000.0;
    let span =
        |span: Option<TimeSpan>| span.map_or((-1.0, -1.0), |span| (ms(span.start), ms(span.end)));
    let (dns_start, dns_end) = span(timing.dns);
    let (connect_start, connect_end) = span(timing.connect);
    // TLS ends with the connection.
    let ssl_start = timing.ssl_start.map_or(-1.0, ms);
    let ssl_end = if timing.ssl_start.is_some() {
        connect_end
    } else {
        -1.0
    };
    let send = ms(timing.send_start);
    let headers = ms(timing.receive_headers_end);
    json!({
        "requestTime": start.as_secs_f64(),
        "proxyStart": -1,
        "proxyEnd": -1,
        "dnsStart": dns_start,
        "dnsEnd": dns_end,
        "connectStart": connect_start,
        "connectEnd": connect_end,
        "sslStart": ssl_start,
        "sslEnd": ssl_end,
        "workerStart": -1,
        "workerReady": -1,
        "workerFetchStart": -1,
        "workerRespondWithSettled": -1,
        "sendStart": send,
        "sendEnd": send,
        "pushStart": 0,
        "pushEnd": 0,
        "receiveHeadersStart": headers,
        "receiveHeadersEnd": headers,
    })
}

/// `Security.SecurityState` of a response from `url`.
pub fn security_state(url: &str) -> &'static str {
    match url.split_once(':').map(|(scheme, _)| scheme) {
        Some("https" | "wss") => "secure",
        Some("http" | "ws") => "insecure",
        _ => "neutral",
    }
}
