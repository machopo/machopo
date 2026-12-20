//! The browser's side of Viz on the UI thread, for what isn't a tab's:
//! starting and ending Viz, the copies it asks Viz for, and the GPU Viz
//! draws with.

use std::collections::HashMap;
use std::thread::JoinHandle;

use base::SequenceNumber;
use crossbeam_channel::{Receiver, Sender};
use protocol::viz::{CopyOutputRequestId, CopyOutputResult, DisplayMsg, GpuInfo, VizInit, VizMsg};

/// How Viz is run (Chromium's `GpuProcessHost`, whose GPU side is a thread
/// of the browser's with `--in-process-gpu`, or a process of its own).
pub enum GpuLauncher {
    /// As threads of this process (`VizCompositorThread` and `CrGpuMain`):
    /// its messages are moved, not serialized. `make_renderer` runs on
    /// `CrGpuMain` and makes what Viz draws with, into the window it has
    /// taken (Chromium's Viz makes its own from the window's handle);
    /// `vsync` drives its `BeginFrame`s.
    InProcess {
        make_renderer: Box<dyn FnOnce() -> Result<viz::WgpuRenderer, String> + Send>,
        vsync: Box<dyn viz::VSyncSource>,
    },
}

/// What gets a copy Viz was asked for, on the UI thread: the copy, or
/// `None` if there is none (the output can't be read back, the answer
/// didn't hold together, or Viz went first).
pub type CopyOutputCallback = Box<dyn FnOnce(Option<CopyOutputResult>)>;

/// What Viz tells the browser of no tab ([`viz_host_event`] posts it to
/// the UI thread as `ContentsEvent::Gpu`, for [`GpuHost::on_event`]).
///
/// [`viz_host_event`]: crate::viz_host_event
#[derive(Debug)]
pub enum GpuHostEvent {
    /// The answer to the copy request with that number.
    CopyOutputResult(CopyOutputRequestId, Option<CopyOutputResult>),
    /// Viz has no GPU device that draws: machopo is to end.
    GpuFailed(String),
    /// The GPU Viz draws with now.
    GpuInfo(GpuInfo),
}

/// The browser's side of Viz on the UI thread (Chromium's
/// `GpuProcessHost`, which starts Viz and ends it, and `viz::GpuHostImpl`,
/// which hears the GPU process's `DidInitialize` and `DidFailInitialize`,
/// with the copy requests that Chromium sends with a pipe for each
/// result): it numbers the copies it asks Viz for and gives each answer to
/// its callback, once; and keeps what Viz last said of its GPU. The UI
/// thread's alone, so no lock.
pub struct GpuHost {
    viz: Sender<VizMsg>,
    /// The Viz it started, till it is shut down.
    viz_thread: Option<JoinHandle<()>>,
    copy_requests: HashMap<CopyOutputRequestId, CopyOutputCallback>,
    next_copy_request: SequenceNumber<u64>,
    gpu_info: Option<GpuInfo>,
}

impl GpuHost {
    /// Asks Viz by `viz`, a Viz it didn't start.
    pub fn new(viz: Sender<VizMsg>) -> Self {
        Self {
            viz,
            viz_thread: None,
            copy_requests: HashMap::new(),
            next_copy_request: SequenceNumber::starting_at(1),
            gpu_info: None,
        }
    }

    /// Starts Viz as `launcher` says, with `init` (Chromium's
    /// `GpuProcessHost::Init`), and asks it by `viz`: Viz reads what is
    /// sent by it from `from_browser`, its other end, so what was sent
    /// before waits for it. What Viz tells the browser goes to `client`.
    pub fn launch(
        launcher: GpuLauncher,
        viz: Sender<VizMsg>,
        from_browser: Receiver<VizMsg>,
        init: VizInit,
        client: viz::FrameSinkManagerClient,
    ) -> std::io::Result<Self> {
        let viz_thread = match launcher {
            GpuLauncher::InProcess {
                make_renderer,
                vsync,
            } => viz::spawn_viz_compositor_thread_with_vsync(
                from_browser,
                init,
                client,
                vsync,
                make_renderer,
            )?,
        };
        let mut host = Self::new(viz);
        host.viz_thread = Some(viz_thread);
        Ok(host)
    }

    /// The way to Viz.
    pub fn viz(&self) -> &Sender<VizMsg> {
        &self.viz
    }

    /// Whether the Viz it started still runs: it hasn't shut it down.
    pub fn runs_viz(&self) -> bool {
        self.viz_thread.is_some()
    }

    /// Ends the Viz it started, if it still runs, and is back once Viz has
    /// ended (what it drew is finished, its GPU device let go); the copies
    /// still waiting get none.
    pub fn shutdown(&mut self) {
        if let Some(viz_thread) = self.viz_thread.take() {
            // Viz that has gone already has nothing to be told, and one
            // that panicked has ended all the same.
            drop(self.viz.send(VizMsg::Display(DisplayMsg::Shutdown)));
            drop(viz_thread.join());
        }
        self.viz_gone();
    }

    /// Asks Viz for a copy of the next frame it draws, which goes to
    /// `callback` on this thread; `None` at once if Viz has gone.
    pub fn request_copy_of_output(
        &mut self,
        callback: impl FnOnce(Option<CopyOutputResult>) + 'static,
    ) {
        let request = CopyOutputRequestId(self.next_copy_request.get_next());
        if self
            .viz
            .send(VizMsg::Display(DisplayMsg::RequestCopyOfOutput(request)))
            .is_err()
        {
            callback(None);
            return;
        }
        self.copy_requests.insert(request, Box::new(callback));
    }

    /// What Viz told of no tab. A copy goes to its request's callback, if
    /// there is one waiting: an answer to no request (one answered
    /// already, or a number never given) is dropped; one whose pixels
    /// aren't as many as its size says is no copy. Viz's failure is
    /// returned, for the embedder to end machopo as closing it does.
    #[must_use]
    pub fn on_event(&mut self, event: GpuHostEvent) -> Option<String> {
        match event {
            GpuHostEvent::CopyOutputResult(request, copy) => {
                if let Some(callback) = self.copy_requests.remove(&request) {
                    callback(copy.filter(holds_together));
                }
                None
            }
            GpuHostEvent::GpuFailed(error) => Some(error),
            GpuHostEvent::GpuInfo(info) => {
                self.gpu_info = Some(info);
                None
            }
        }
    }

    /// The GPU Viz draws with, as it last said; `None` till it has said.
    pub fn gpu_info(&self) -> Option<&GpuInfo> {
        self.gpu_info.as_ref()
    }

    /// Viz has gone: the copies still waiting get none, as they would
    /// were their pipes closed.
    fn viz_gone(&mut self) {
        for (_, callback) in self.copy_requests.drain() {
            callback(None);
        }
    }
}

/// Viz is gone with the host: the one it started is ended.
impl Drop for GpuHost {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Whether `copy`'s pixels are as many as its size says: RGBA, 4 bytes
/// each.
fn holds_together(copy: &CopyOutputResult) -> bool {
    u64::from(copy.size.width)
        .checked_mul(u64::from(copy.size.height))
        .and_then(|pixels| pixels.checked_mul(4))
        .and_then(|bytes| usize::try_from(bytes).ok())
        == Some(copy.pixels.len())
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use gfx::Size;
    use protocol::viz::{FrameSinkId, VizHostMsg};

    use super::*;

    /// What each callback got, by its name.
    type Answers = Rc<RefCell<Vec<(&'static str, Option<CopyOutputResult>)>>>;

    fn answer_to(
        answers: &Answers,
        name: &'static str,
    ) -> impl FnOnce(Option<CopyOutputResult>) + use<> {
        let answers = Rc::clone(answers);
        move |copy| answers.borrow_mut().push((name, copy))
    }

    fn copy(width: u32, height: u32, bytes: usize) -> CopyOutputResult {
        CopyOutputResult {
            size: Size::new(width, height),
            pixels: vec![7; bytes].into(),
        }
    }

    /// The request Viz is sent, by its number.
    fn sent(viz: &crossbeam_channel::Receiver<VizMsg>) -> CopyOutputRequestId {
        match viz.try_recv() {
            Ok(VizMsg::Display(DisplayMsg::RequestCopyOfOutput(request))) => request,
            other => panic!("{other:?}"),
        }
    }

    /// Each answer goes to the callback of the request it names, once;
    /// one naming no request waiting is dropped.
    #[test]
    fn a_copy_goes_to_its_requests_callback_once() {
        let (viz_tx, viz) = crossbeam_channel::unbounded();
        let mut host = GpuHost::new(viz_tx);
        let answers = Answers::default();
        host.request_copy_of_output(answer_to(&answers, "a"));
        host.request_copy_of_output(answer_to(&answers, "b"));
        let (a, b) = (sent(&viz), sent(&viz));
        assert_ne!(a, b);
        let answer = |host: &mut GpuHost, request| {
            host.on_event(GpuHostEvent::CopyOutputResult(request, Some(copy(1, 2, 8))))
        };
        assert_eq!(answer(&mut host, b), None);
        assert_eq!(answer(&mut host, b), None);
        assert_eq!(answer(&mut host, CopyOutputRequestId(u64::MAX)), None);
        assert_eq!(*answers.borrow(), [("b", Some(copy(1, 2, 8)))]);
        assert_eq!(host.on_event(GpuHostEvent::CopyOutputResult(a, None)), None);
        assert_eq!(answers.borrow().len(), 2);
        assert_eq!(answers.borrow()[1], ("a", None));
    }

    /// A copy whose pixels aren't 4 bytes each of its size is none.
    #[test]
    fn a_copy_that_doesnt_hold_together_is_none() {
        let (viz_tx, viz) = crossbeam_channel::unbounded();
        let mut host = GpuHost::new(viz_tx);
        let answers = Answers::default();
        for (width, height, bytes) in [(2, 2, 15), (2, 2, 17), (u32::MAX, u32::MAX, 0), (0, 5, 0)] {
            host.request_copy_of_output(answer_to(&answers, "copy"));
            let copy = copy(width, height, bytes);
            assert_eq!(
                host.on_event(GpuHostEvent::CopyOutputResult(
                    sent(&viz),
                    Some(copy.clone())
                )),
                None
            );
            let expected = (width == 0).then_some(copy);
            assert_eq!(answers.borrow_mut().pop(), Some(("copy", expected)));
        }
    }

    /// The copies still waiting as Viz goes, or the host, get none; with
    /// Viz gone, a request gets none at once.
    #[test]
    fn copies_waiting_as_viz_goes_get_none() {
        let (viz_tx, viz) = crossbeam_channel::unbounded();
        let mut host = GpuHost::new(viz_tx);
        let answers = Answers::default();
        host.request_copy_of_output(answer_to(&answers, "waiting"));
        host.viz_gone();
        assert_eq!(*answers.borrow(), [("waiting", None)]);
        host.request_copy_of_output(answer_to(&answers, "with the host"));
        drop(viz);
        host.request_copy_of_output(answer_to(&answers, "after Viz"));
        assert_eq!(answers.borrow()[1], ("after Viz", None));
        drop(host);
        assert_eq!(answers.borrow()[2], ("with the host", None));
    }

    /// Viz starts as the launcher says, and tells the client (here, that
    /// its renderer wasn't made); shut down, it has ended, and nothing
    /// reads what is sent it.
    #[test]
    fn the_host_starts_viz_as_the_launcher_says_and_ends_it() {
        let (viz_tx, from_browser) = crossbeam_channel::unbounded();
        let (to_test, told) = crossbeam_channel::unbounded();
        let mut host = GpuHost::launch(
            GpuLauncher::InProcess {
                make_renderer: Box::new(|| Err("no adapter".into())),
                vsync: Box::new(viz::SoftwareVSyncSource::default_60hz()),
            },
            viz_tx,
            from_browser,
            VizInit {
                root_frame_sink: FrameSinkId {
                    client_id: 0,
                    sink_id: 1,
                },
                shared_image_limits: Default::default(),
            },
            std::sync::Arc::new(move |msg| drop(to_test.send(msg))),
        )
        .unwrap();
        assert!(host.runs_viz());
        assert!(matches!(told.recv(), Ok(VizHostMsg::GpuFailed(error)) if error == "no adapter"));
        host.shutdown();
        assert!(!host.runs_viz());
        assert!(
            host.viz()
                .send(VizMsg::Display(DisplayMsg::ForceRedraw))
                .is_err()
        );
    }

    /// A host dropped ends the Viz it started, and is back only once Viz
    /// has: what Viz said before it ended has been said. Its renderer is
    /// let be made a while after the drop has begun; that the host waited
    /// doesn't hang on the while, which only gives one that didn't wait the
    /// time to be back first.
    #[test]
    fn a_host_dropped_waits_for_its_viz_to_end() {
        let (viz_tx, from_browser) = crossbeam_channel::unbounded();
        let (to_test, told) = crossbeam_channel::unbounded();
        let (open, gate) = crossbeam_channel::bounded::<()>(0);
        let host = GpuHost::launch(
            GpuLauncher::InProcess {
                make_renderer: Box::new(move || {
                    // Either way it may go on: the gate opened, or the
                    // opener gone.
                    let _ = gate.recv();
                    Err("no adapter".into())
                }),
                vsync: Box::new(viz::SoftwareVSyncSource::default_60hz()),
            },
            viz_tx,
            from_browser,
            VizInit {
                root_frame_sink: FrameSinkId {
                    client_id: 0,
                    sink_id: 1,
                },
                shared_image_limits: Default::default(),
            },
            std::sync::Arc::new(move |msg| drop(to_test.send(msg))),
        )
        .unwrap();
        let opener = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(50));
            drop(open);
        });
        drop(host);
        assert!(matches!(told.try_recv(), Ok(VizHostMsg::GpuFailed(_))));
        opener.join().unwrap();
    }

    /// The GPU is as Viz last said; its failure is the embedder's.
    #[test]
    fn the_gpu_is_as_viz_last_said() {
        let mut host = GpuHost::new(crossbeam_channel::unbounded().0);
        assert_eq!(host.gpu_info(), None);
        for id in [1, 2] {
            let info = GpuInfo {
                device_id: id,
                ..Default::default()
            };
            assert_eq!(host.on_event(GpuHostEvent::GpuInfo(info.clone())), None);
            assert_eq!(host.gpu_info(), Some(&info));
        }
        assert_eq!(
            host.on_event(GpuHostEvent::GpuFailed("lost".into()))
                .as_deref(),
            Some("lost")
        );
    }
}
