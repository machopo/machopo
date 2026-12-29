//! What a thread asks the browser of what its site stores, for
//! `navigator.storage.estimate()` (Blink's `StorageManager`'s
//! `QuotaManagerHost`).

use std::sync::Arc;

use protocol::WorkerToken;
use protocol::control_channel::BrowserSender;
use protocol::renderer::RendererHostMsg;

use crate::task_queue::MainThreadScheduler;

/// A thread's sink: the main thread's, or that of `worker`, whose creator's
/// loader is with it.
pub(crate) fn sink(
    to_browser: BrowserSender,
    scheduler: Arc<MainThreadScheduler>,
    worker: Option<(WorkerToken, u64)>,
) -> dom_api::StorageEstimateSink {
    Box::new(move |loader| {
        let (worker, loader) = match worker {
            Some((token, creator)) => (Some(token), creator),
            // A document the browser gave no loader stores nothing.
            None => (None, loader.filter(|&loader| loader != 0)?),
        };
        let request_id = scheduler.next_request_id();
        match to_browser.send(RendererHostMsg::EstimateStorage {
            request_id,
            loader,
            worker,
        }) {
            Ok(()) => Some(request_id),
            Err(error) => {
                tracing::debug!(?error, "EstimateStorage was not sent");
                None
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use protocol::DedicatedWorkerToken;
    use protocol::renderer::Routed;

    use super::*;

    const WORKER: WorkerToken = WorkerToken::Dedicated(DedicatedWorkerToken([3; 16]));

    /// Each request is numbered from the renderer's count; a worker's says
    /// whose it is and its creator's loader, whatever document is given.
    #[test]
    fn a_thread_asks_by_its_loader() {
        let (_to_renderer, _compositor, renderer) = crate::task_queue::channel();
        let (to_browser, browser) = crossbeam_channel::unbounded::<Routed<RendererHostMsg>>();
        let sink_of = |worker| {
            sink(
                to_browser.clone().into(),
                renderer.scheduler.clone(),
                worker,
            )
        };
        let before = renderer.scheduler.next_request_id();
        assert_eq!(sink_of(None)(Some(7)), Some(before + 1));
        assert_eq!(sink_of(Some((WORKER, 9)))(None), Some(before + 2));
        // No document's, or one the browser doesn't know.
        assert_eq!(sink_of(None)(None), None);
        assert_eq!(sink_of(None)(Some(0)), None);
        let sent: Vec<_> = browser
            .try_iter()
            .map(|routed| match routed.msg {
                RendererHostMsg::EstimateStorage {
                    request_id,
                    loader,
                    worker,
                } => (request_id, loader, worker),
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(sent, [(before + 1, 7, None), (before + 2, 9, Some(WORKER))]);
    }

    #[test]
    fn a_browser_that_has_gone_is_not_asked() {
        let (_to_renderer, _compositor, renderer) = crate::task_queue::channel();
        let (to_browser, browser) = crossbeam_channel::unbounded::<Routed<RendererHostMsg>>();
        drop(browser);
        assert_eq!(
            sink(to_browser.into(), renderer.scheduler.clone(), None)(Some(7)),
            None
        );
    }
}
