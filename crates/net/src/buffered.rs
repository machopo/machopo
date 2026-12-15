//! Reading a body for a load that hands on a short one whole and a long
//! one as its first part and a data pipe for the rest
//! ([`NetworkContext::load_buffered`](crate::NetworkContext::load_buffered)),
//! and writing a body into a pipe as it comes.

use base::budget::Charge;
use bytes::Bytes;
use ipc::TimeTicks;
use ipc::data_pipe;
use protocol::network::{
    CompletionStatus, LoadResult, NetError, NetErrorCode, ResourceResponse, ResponseHead,
};

use crate::{BODY_PIPE_CAPACITY, past_the_budget, url_loader};

/// What came of reading a body up to [`BODY_PIPE_CAPACITY`].
pub(crate) enum Filling {
    /// It ended within it: the whole response. Or how the load failed
    /// first.
    Whole(LoadResult),
    /// It went past it: the response's head, the body's first
    /// [`BODY_PIPE_CAPACITY`] bytes, the rest of the piece that went past
    /// them, and the rest of the body.
    Filled {
        head: ResponseHead,
        first: Bytes,
        over: Bytes,
        body: url_loader::Body,
    },
}

/// `response`'s body read until it ends or goes past
/// [`BODY_PIPE_CAPACITY`], each piece kept charged to `charge` as it
/// comes; one past the charge's budget fails as it gets there. No more
/// than [`BODY_PIPE_CAPACITY`] is kept: the piece that goes past it is
/// split there (not copied).
pub(crate) async fn fill(
    response: url_loader::Response,
    mut charge: Option<&mut Charge>,
) -> Filling {
    let url_loader::Response {
        mut head,
        mut body,
        local,
    } = response;
    let mut pieces = Vec::new();
    // No more than `BODY_PIPE_CAPACITY`: each piece kept is no more than
    // the room left.
    let mut kept: usize = 0;
    loop {
        let mut piece = match body.next().await {
            Ok(Some(piece)) => piece,
            Ok(None) => break,
            Err(err) => return Filling::Whole(Err(err)),
        };
        let room = BODY_PIPE_CAPACITY.saturating_sub(kept);
        let over = (piece.len() > room).then(|| piece.split_off(room));
        if let Some(charge) = charge.as_deref_mut()
            && charge
                .grow(u64::try_from(piece.len()).unwrap_or(u64::MAX))
                .is_err()
        {
            return Filling::Whole(Err(past_the_budget(head.url.as_str())));
        }
        kept = kept.saturating_add(piece.len());
        if !piece.is_empty() {
            pieces.push(piece);
        }
        if let Some(over) = over {
            return Filling::Filled {
                head,
                first: url_loader::concat(pieces),
                over,
                body,
            };
        }
    }
    let end = TimeTicks::now();
    if let Some(timing) = &mut head.timing {
        // A local scheme's response is timed whole: no head before the body.
        if local {
            timing.receive_headers_end = end;
        }
        timing.response_end = end;
    }
    Filling::Whole(Ok(ResourceResponse {
        head,
        encoded_body_length: body.encoded_length(),
        body: url_loader::concat(pieces).into(),
    }))
}

/// Writes `first`, then the rest of `body` as it comes, into `producer`;
/// how that ended.
pub(crate) async fn pump(
    url: &str,
    first: Bytes,
    body: &mut url_loader::Body,
    mut producer: data_pipe::Producer,
) -> CompletionStatus {
    let mut first = (!first.is_empty()).then_some(first);
    let error = loop {
        let piece = match first.take() {
            Some(first) => first,
            None => match body.next().await {
                Ok(Some(piece)) => piece,
                Ok(None) => break None,
                Err(err) => break Some(err),
            },
        };
        // A reader that went stops the load (Chromium's `URLLoader` fails it
        // as the body's consumer closes).
        if let Err(data_pipe::Closed) = producer.write(piece).await {
            break Some(NetError::new(
                NetErrorCode::Failed,
                format!("{url}: the body's reader went"),
            ));
        }
    };
    // The body is over: the reader finds the pipe's end before the end is
    // told.
    drop(producer);
    CompletionStatus {
        error,
        encoded_body_length: body.encoded_length(),
        completion_time: TimeTicks::now(),
    }
}
