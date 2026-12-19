//! A load's response with all of its body, as the browser's clients and
//! the renderer's IO thread collect it: what the tests of what a load
//! answers read. The body is read off its pipe as it comes, on a thread of
//! its own, so a body longer than the pipe doesn't stop the load.

use std::thread::JoinHandle;
use std::time::Duration;

use crossbeam_channel::unbounded;
use ipc::data_pipe::{Consumer, Read};
use net::{
    AtRedirects, BlobPartition, LoadHandle, LoadOptions, NetworkContext, UploadBody,
    UploadBodyPart, UrlLoaderClient,
};
use protocol::network::{
    BodyPart, CompletionStatus, LoadResult, NetError, NetErrorCode, RedirectInfo, ResourceRequest,
    ResourceResponse, ResponseHead,
};

type Done = Box<dyn FnOnce(LoadResult) + Send>;
type OnRedirect = Box<dyn FnMut(RedirectInfo) + Send>;

/// Loads `request`, following its redirects, and gives `done` the response
/// with all of its body, or why there is none, on the `NetworkService`
/// thread.
pub(crate) fn fetch(
    network: &NetworkContext,
    request: ResourceRequest,
    done: impl FnOnce(LoadResult) + Send + 'static,
) -> LoadHandle {
    fetch_with_options(network, request, LoadOptions::default(), done)
}

/// The upload of the bytes `request`'s body has, as the browser makes it
/// of a renderer's: `net` sends that, and doesn't read `request.body`.
fn upload_of(request: &mut ResourceRequest) -> Option<UploadBody> {
    let body = request.body.take()?;
    let parts = body
        .parts()
        .map(|part| match part {
            BodyPart::Data(bytes) => UploadBodyPart::Bytes(bytes.into_bytes()),
            other => panic!("these tests send bytes, not {other:?}"),
        })
        .collect();
    UploadBody::from_parts(parts)
}

/// Like [`fetch`], with `options`.
pub(crate) fn fetch_with_options(
    network: &NetworkContext,
    mut request: ResourceRequest,
    mut options: LoadOptions,
    done: impl FnOnce(LoadResult) + Send + 'static,
) -> LoadHandle {
    if options.upload_body.is_none() {
        options.upload_body = upload_of(&mut request);
    }
    network.load_with_options(
        request,
        options,
        AtRedirects::Follow,
        Whole::new(None, Box::new(done)),
    )
}

/// Like [`fetch`], but the load waits at each redirect, which
/// `on_redirect` hears of, until its handle follows it.
pub(crate) fn fetch_with_redirects(
    network: &NetworkContext,
    mut request: ResourceRequest,
    on_redirect: impl FnMut(RedirectInfo) + Send + 'static,
    done: impl FnOnce(LoadResult) + Send + 'static,
) -> LoadHandle {
    let upload = upload_of(&mut request);
    network.load_with_body(
        request,
        upload,
        AtRedirects::Wait,
        Whole::new(Some(Box::new(on_redirect)), Box::new(done)),
    )
}

/// Like [`fetch_with_redirects`], with `options`, the load waiting at its
/// redirects as `at` says (`on_redirect` hearing of none that it doesn't).
pub(crate) fn fetch_with_options_at(
    network: &NetworkContext,
    request: ResourceRequest,
    options: LoadOptions,
    at: AtRedirects,
    on_redirect: impl FnMut(RedirectInfo) + Send + 'static,
    done: impl FnOnce(LoadResult) + Send + 'static,
) -> LoadHandle {
    network.load_with_options(
        request,
        options,
        at,
        Whole::new(Some(Box::new(on_redirect)), Box::new(done)),
    )
}

/// Loads the `blob:` URL `request` is for, for `requester`, and gives
/// `done` the response with all of its body, or why there is none.
pub(crate) fn fetch_blob(
    network: &NetworkContext,
    request: &ResourceRequest,
    requester: &BlobPartition,
    done: impl FnOnce(LoadResult) + Send + 'static,
) -> LoadHandle {
    network.load_blob_url(request, Some(requester), whole(done))
}

/// A client that gives `done` the response with all of its body, or why
/// there is none, for a load another way.
pub(crate) fn whole(done: impl FnOnce(LoadResult) + Send + 'static) -> impl UrlLoaderClient {
    Whole::new(None, Box::new(done))
}

struct Whole {
    on_redirect: Option<OnRedirect>,
    head: Option<ResponseHead>,
    reader: Option<JoinHandle<Vec<u8>>>,
    done: Option<Done>,
}

impl Whole {
    fn new(on_redirect: Option<OnRedirect>, done: Done) -> Self {
        Self {
            on_redirect,
            head: None,
            reader: None,
            done: Some(done),
        }
    }
}

impl UrlLoaderClient for Whole {
    fn on_receive_redirect(&mut self, redirect: RedirectInfo) {
        if let Some(tell) = &mut self.on_redirect {
            tell(redirect);
        }
    }

    fn on_receive_response(&mut self, head: ResponseHead, body: Consumer) {
        self.head = Some(head);
        self.reader = Some(std::thread::spawn(move || read_all(body)));
    }

    fn on_complete(&mut self, status: CompletionStatus) {
        // The pipe was closed before the end is told: its reader is done.
        let body = self.reader.take().map(|reader| reader.join().unwrap());
        let result = match (status.error, self.head.take(), body) {
            (Some(error), _, _) => Err(error),
            (None, Some(mut head), Some(body)) => {
                // Timed to the body's end, as the renderer's IO thread
                // times a body it collects.
                if let Some(timing) = &mut head.timing {
                    timing.response_end = status.completion_time;
                }
                Ok(ResourceResponse {
                    head,
                    encoded_body_length: status.encoded_body_length,
                    body: body.into(),
                })
            }
            (None, _, _) => Err(NetError::new(
                NetErrorCode::Failed,
                "a good end without a response",
            )),
        };
        if let Some(done) = self.done.take() {
            done(result);
        }
    }
}

/// All of a body, read as the watcher says there is more.
fn read_all(mut body: Consumer) -> Vec<u8> {
    let (readable, wait) = unbounded();
    body.watch(move || {
        let _ = readable.send(());
    });
    let mut all = Vec::new();
    loop {
        match body.read(usize::MAX) {
            Read::Data(bytes) => all.extend_from_slice(&bytes),
            Read::Empty => wait
                .recv_timeout(Duration::from_secs(30))
                .expect("told of more"),
            Read::Done => return all,
        }
    }
}
