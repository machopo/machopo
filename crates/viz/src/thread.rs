//! The Viz compositor thread ("VizCompositorThread" in Chromium).

use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, RecvTimeoutError, TryRecvError};
use protocol::viz::{CompositorFrameSinkMsg, DisplayMsg, FrameSinkId, VizMsg};

use crate::{BeginFrameSource, DirectRenderer, Display, HitTestObserver};

/// How often `BeginFrame`s go out: 60 per second, the display rate we
/// assume (there is no vsync signal to follow yet).
const BEGIN_FRAME_INTERVAL: Duration = Duration::from_micros(16_667);

/// How long a `BeginFrame` may go unanswered before it is logged.
const UNANSWERED: Duration = Duration::from_secs(1);

/// `by` after `instant`, an instant of now or just before: a second or a
/// frame later is well within the clock's range.
#[expect(
    clippy::arithmetic_side_effects,
    reason = "an instant near now plus a second at most: within any clock's range"
)]
fn after(instant: Instant, by: Duration) -> Instant {
    instant + by
}

/// Advances a periodic schedule (`scheduled`) by `interval` without compounding
/// timer overshoots (e.g. Windows' 15.625 ms default timer tick rounding a
/// 16.667 ms wait up to 31.25 ms, which would otherwise lock a 60 Hz cadence
/// to 32 Hz). If the schedule fell more than one interval behind `now` (such as
/// after an idle period), snaps forward to `now + interval` so no catch-up
/// burst fires.
fn advance_interval(scheduled: Instant, now: Instant, interval: Duration) -> Instant {
    let next = after(scheduled, interval);
    if next > now {
        next
    } else {
        after(now, interval)
    }
}

/// Spawns the Viz thread. `make_renderer` runs *on* that thread, so GPU
/// device creation and every draw happen there.
///
/// The loop blocks for a message, drains everything already queued (so a
/// burst of frames or resizes collapses into one draw), then draws once.
/// While a client of `begin_frames` asks for them, it also wakes every
/// `BEGIN_FRAME_INTERVAL` to send it a `BeginFrame` (their `frame_time` is
/// milliseconds since the thread started).
pub fn spawn_viz_compositor_thread<R, F>(
    rx: Receiver<VizMsg>,
    root_frame_sink: FrameSinkId,
    begin_frames: BeginFrameSource,
    shared_image_limits: protocol::viz::SharedImageLimits,
    make_renderer: F,
) -> std::io::Result<JoinHandle<()>>
where
    R: DirectRenderer,
    F: FnOnce() -> Result<R, String> + Send + 'static,
{
    spawn_viz_compositor_thread_with_hit_test(
        rx,
        root_frame_sink,
        begin_frames,
        shared_image_limits,
        None,
        make_renderer,
    )
}

/// Like [`spawn_viz_compositor_thread`], also notifying `hit_test_observer`
/// whenever [`Display::draw_and_swap`] emits a changed aggregated hit-test
/// snapshot.
pub fn spawn_viz_compositor_thread_with_hit_test<R, F>(
    rx: Receiver<VizMsg>,
    root_frame_sink: FrameSinkId,
    mut begin_frames: BeginFrameSource,
    shared_image_limits: protocol::viz::SharedImageLimits,
    hit_test_observer: Option<HitTestObserver>,
    make_renderer: F,
) -> std::io::Result<JoinHandle<()>>
where
    R: DirectRenderer,
    F: FnOnce() -> Result<R, String> + Send + 'static,
{
    std::thread::Builder::new()
        .name("VizCompositorThread".into())
        .spawn(move || {
            let renderer = match make_renderer() {
                Ok(r) => r,
                Err(e) => {
                    tracing::error!("viz: failed to create renderer: {e}");
                    return;
                }
            };
            let mut display = Display::new(renderer, root_frame_sink);
            display.set_shared_image_limits(shared_image_limits);
            if let Some(observer) = hit_test_observer {
                display.set_hit_test_observer(observer);
            }
            // The clients, for what Viz tells each besides its
            // `BeginFrame`s.
            let mut clients: std::collections::HashMap<
                FrameSinkId,
                protocol::viz::BeginFrameObserver,
            > = std::collections::HashMap::new();
            // Those whose first frame has come.
            let mut first_frames: std::collections::HashSet<FrameSinkId> =
                std::collections::HashSet::new();
            let start = Instant::now();
            let mut next_begin_frame = start;
            let mut deadline_tick_at: Option<Instant> = None;
            // When the last `BeginFrame` went out, and whether it has been
            // reported as unanswered: a client that never answers stops
            // every frame after it.
            let mut sent = start;
            let mut reported = false;
            let notify_activated =
                |clients: &std::collections::HashMap<
                    FrameSinkId,
                    protocol::viz::BeginFrameObserver,
                >,
                 first_frames: &mut std::collections::HashSet<FrameSinkId>,
                 activated: Vec<crate::ActivatedSurface>| {
                    for item in activated {
                        if let Some(client) = clients.get(&item.sink) {
                            if first_frames.insert(item.sink) {
                                client.on_first_frame();
                            }
                            client.on_frame_token(item.frame_token, item.local_surface_id);
                        }
                    }
                };
            'run: loop {
                let now = Instant::now();
                let mut wait: Option<Duration> = None;
                let mut cap = |d: Duration| {
                    wait = Some(wait.map_or(d, |cur| cur.min(d)));
                };
                if begin_frames.wants_begin_frame() {
                    cap(next_begin_frame.saturating_duration_since(now));
                } else if begin_frames.is_pending() && !reported {
                    cap(after(sent, UNANSWERED).saturating_duration_since(now));
                }
                if let Some(tick_at) = deadline_tick_at {
                    cap(tick_at.saturating_duration_since(now));
                }
                let first = if let Some(wait) = wait {
                    match rx.recv_timeout(wait) {
                        Ok(msg) => Some(msg),
                        Err(RecvTimeoutError::Timeout) => None,
                        Err(RecvTimeoutError::Disconnected) => break 'run,
                    }
                } else {
                    match rx.recv() {
                        Ok(msg) => Some(msg),
                        Err(_) => break 'run,
                    }
                };
                let mut next = first;
                while let Some(msg) = next.take() {
                    if let VizMsg::FrameSink(sink, msg) = &msg {
                        begin_frames.did_receive(*sink, msg);
                    }
                    match msg {
                        VizMsg::FrameSink(
                            sink,
                            CompositorFrameSinkMsg::SubmitCompositorFrame {
                                local_surface_id,
                                frame,
                            },
                        ) => {
                            let activated =
                                display.submit_compositor_frame(sink, local_surface_id, frame);
                            notify_activated(&clients, &mut first_frames, activated);
                        }
                        VizMsg::FrameSink(_, CompositorFrameSinkMsg::SetNeedsBeginFrame(_))
                        | VizMsg::FrameSink(_, CompositorFrameSinkMsg::DidNotProduceFrame) => {}
                        VizMsg::FrameSink(
                            sink,
                            CompositorFrameSinkMsg::CreateSharedImage {
                                mailbox,
                                size,
                                pixels,
                            },
                        ) => {
                            display.create_shared_image(sink, mailbox, size, &pixels);
                            // The buffer is the client's again, whether or
                            // not an image came of it: let go here before
                            // the client hears.
                            drop(pixels);
                            if let Some(client) = clients.get(&sink) {
                                client.on_pixels_returned(mailbox);
                            }
                        }
                        VizMsg::FrameSink(
                            sink,
                            CompositorFrameSinkMsg::DestroySharedImage { mailbox },
                        ) => {
                            display.destroy_shared_image(sink, mailbox);
                        }
                        VizMsg::Display(DisplayMsg::Resize(size)) => display.resize(size),
                        VizMsg::Display(DisplayMsg::ForceRedraw) => display.set_needs_draw(),
                        VizMsg::Display(DisplayMsg::LoseContext) => display.lose_context(),
                        VizMsg::Display(DisplayMsg::RequestCopyOfOutput(request)) => {
                            display.request_copy_of_output(request)
                        }
                        VizMsg::Display(DisplayMsg::Shutdown) => break 'run,
                        VizMsg::RegisterFrameSinkId(sink, observer) => {
                            display.add_frame_sink(sink);
                            clients.insert(sink, observer.clone());
                            begin_frames.add_client(
                                sink,
                                Box::new(move |args| observer.on_begin_frame(args)),
                            );
                        }
                        VizMsg::InvalidateFrameSinkId(sink) => {
                            begin_frames.remove_client(sink);
                            clients.remove(&sink);
                            first_frames.remove(&sink);
                            let activated = display.remove_frame_sink(sink);
                            notify_activated(&clients, &mut first_frames, activated);
                        }
                        VizMsg::RegisterFrameSinkHierarchy { parent, child } => {
                            display.register_frame_sink_hierarchy(parent, child);
                        }
                        VizMsg::UnregisterFrameSinkHierarchy { parent, child } => {
                            let activated = display.unregister_frame_sink_hierarchy(parent, child);
                            notify_activated(&clients, &mut first_frames, activated);
                        }
                    }
                    next = match rx.try_recv() {
                        Ok(m) => Some(m),
                        Err(TryRecvError::Empty) => None,
                        Err(TryRecvError::Disconnected) => break 'run,
                    };
                }
                display.flush_shared_images();
                let now = Instant::now();
                if let Some(tick_at) = deadline_tick_at
                    && now >= tick_at
                {
                    let activated = display.tick_deadlines();
                    notify_activated(&clients, &mut first_frames, activated);
                    deadline_tick_at = display
                        .has_pending_surfaces()
                        .then(|| advance_interval(tick_at, now, BEGIN_FRAME_INTERVAL));
                } else if display.has_pending_surfaces() {
                    deadline_tick_at.get_or_insert_with(|| after(now, BEGIN_FRAME_INTERVAL));
                } else {
                    deadline_tick_at = None;
                }
                if display.needs_draw() {
                    display.draw_and_swap();
                }
                if begin_frames.wants_begin_frame() && now >= next_begin_frame {
                    begin_frames.issue(now.saturating_duration_since(start).as_secs_f64() * 1000.0);
                    next_begin_frame =
                        advance_interval(next_begin_frame, now, BEGIN_FRAME_INTERVAL);
                    sent = now;
                    reported = false;
                }
                if begin_frames.is_pending() && !reported && now >= after(sent, UNANSWERED) {
                    tracing::warn!(
                        waited = ?now.saturating_duration_since(sent),
                        "viz: a BeginFrame is still unanswered; no other goes out until it is"
                    );
                    reported = true;
                }
            }
            // Before the thread ends, so the process exits with nothing
            // on the GPU and no device.
            display.shutdown();
            tracing::debug!("viz: thread exiting");
        })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU32, Ordering};

    use crossbeam_channel::unbounded;
    use gfx::Size;

    use gfx::{Color, RectF};
    use protocol::viz::{
        BeginFrameObserver, CompositorFrame, CompositorFrameMetadata, CompositorRenderPass,
        CopyOutputRequest, CopyOutputResult, LocalSurfaceId, RenderPassId, SharedQuadState,
    };

    use super::*;
    use crate::AggregatedFrame;

    /// Counts the times its device is lost.
    struct Renderer(Arc<AtomicU32>);

    impl DirectRenderer for Renderer {
        fn resize(&mut self, _: Size) {}
        fn draw_frame(&mut self, _: &AggregatedFrame<'_>) {}
        fn lose_context(&mut self) {
            #[expect(
                clippy::disallowed_methods,
                reason = "a test's count: far from wrapping"
            )]
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Reads back a 1×1 output of the frame's background colour: what the
    /// thread does with copies, not how a frame is drawn.
    struct Copying;

    impl DirectRenderer for Copying {
        fn resize(&mut self, _: Size) {}
        fn draw_frame(&mut self, _: &AggregatedFrame<'_>) {}
        fn draw_frame_and_copy(
            &mut self,
            frame: &AggregatedFrame<'_>,
        ) -> Result<CopyOutputResult, crate::CopyFailure> {
            Ok(CopyOutputResult {
                size: Size::new(1, 1),
                pixels: frame.background_color.premultiplied().to_vec(),
            })
        }
    }

    /// Counts the times it is shut down.
    struct ShutDown(Arc<AtomicU32>);

    impl DirectRenderer for ShutDown {
        fn resize(&mut self, _: Size) {}
        fn draw_frame(&mut self, _: &AggregatedFrame<'_>) {}
        fn shutdown(&mut self) {
            #[expect(
                clippy::disallowed_methods,
                reason = "a test's count: far from wrapping"
            )]
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Counts the shared images it makes.
    struct Making(Arc<AtomicU32>);

    impl DirectRenderer for Making {
        fn resize(&mut self, _: Size) {}
        fn draw_frame(&mut self, _: &AggregatedFrame<'_>) {}
        fn create_shared_image(
            &mut self,
            _: Size,
            _: crate::display::Pixels<'_>,
        ) -> Option<crate::display::SharedImageHandle> {
            #[expect(
                clippy::disallowed_methods,
                reason = "a test's count: far from wrapping"
            )]
            self.0.fetch_add(1, Ordering::Relaxed);
            Some(Arc::new(()))
        }
    }

    /// The thread's display keeps the shared image limits it is started
    /// with: the client's second image isn't made.
    #[test]
    fn the_thread_keeps_the_shared_image_limits_it_is_given() {
        let made = Arc::new(AtomicU32::new(0));
        let (tx, rx) = unbounded();
        let renderer = Making(made.clone());
        let root = FrameSinkId {
            client_id: 0,
            sink_id: 1,
        };
        let limits = protocol::viz::SharedImageLimits {
            images_per_client: 1,
            ..Default::default()
        };
        let thread =
            spawn_viz_compositor_thread(rx, root, BeginFrameSource::new(), limits, move || {
                Ok(renderer)
            })
            .unwrap();
        for mailbox in [1, 2] {
            tx.send(VizMsg::FrameSink(
                root,
                CompositorFrameSinkMsg::CreateSharedImage {
                    mailbox: protocol::viz::Mailbox(mailbox),
                    size: Size::new(1, 1),
                    pixels: protocol::SharedBuffer::from(bytes::Bytes::from_static(&[0; 4])),
                },
            ))
            .unwrap();
        }
        tx.send(VizMsg::Display(DisplayMsg::Shutdown)).unwrap();
        thread.join().unwrap();
        assert_eq!(made.load(Ordering::Relaxed), 1);
    }

    /// The renderer is shut down as the thread ends, told to or with no
    /// one left to send it anything.
    #[test]
    fn the_renderer_is_shut_down_as_viz_ends() {
        let root = FrameSinkId {
            client_id: 0,
            sink_id: 1,
        };
        let shut_down = Arc::new(AtomicU32::new(0));
        for told in [true, false] {
            let (tx, rx) = unbounded();
            let renderer = ShutDown(shut_down.clone());
            let thread = spawn_viz_compositor_thread(
                rx,
                root,
                BeginFrameSource::new(),
                Default::default(),
                move || Ok(renderer),
            )
            .unwrap();
            if told {
                tx.send(VizMsg::Display(DisplayMsg::Shutdown)).unwrap();
            } else {
                drop(tx);
            }
            thread.join().unwrap();
        }
        assert_eq!(shut_down.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn losing_the_context_reaches_the_renderer() {
        let lost = Arc::new(AtomicU32::new(0));
        let (tx, rx) = unbounded();
        let renderer = Renderer(lost.clone());
        let root = FrameSinkId {
            client_id: 0,
            sink_id: 1,
        };
        let thread = spawn_viz_compositor_thread(
            rx,
            root,
            BeginFrameSource::new(),
            Default::default(),
            move || Ok(renderer),
        )
        .unwrap();
        tx.send(VizMsg::Display(DisplayMsg::LoseContext)).unwrap();
        tx.send(VizMsg::Display(DisplayMsg::Shutdown)).unwrap();
        thread.join().unwrap();
        assert_eq!(lost.load(Ordering::Relaxed), 1);
    }

    /// A tab registered while Viz runs gets `BeginFrame`s once it asks for
    /// them; invalidated, it gets no more, though it would answer.
    #[test]
    fn frame_sinks_come_and_go_while_viz_runs() {
        let (tx, rx) = unbounded();
        let root = FrameSinkId {
            client_id: 0,
            sink_id: 1,
        };
        let thread = spawn_viz_compositor_thread(
            rx,
            root,
            BeginFrameSource::new(),
            Default::default(),
            || Ok(Copying),
        )
        .unwrap();
        let tab = FrameSinkId {
            client_id: 2,
            sink_id: 1,
        };
        // It answers each at once, so another follows every interval.
        let (frames_tx, frames) = unbounded();
        let answer = tx.clone();
        let observer = BeginFrameObserver::new(move |args| {
            let _ = frames_tx.send(args);
            let _ = answer.send(VizMsg::FrameSink(
                tab,
                CompositorFrameSinkMsg::DidNotProduceFrame,
            ));
        });
        tx.send(VizMsg::RegisterFrameSinkId(tab, observer)).unwrap();
        tx.send(VizMsg::FrameSink(
            tab,
            CompositorFrameSinkMsg::SetNeedsBeginFrame(true),
        ))
        .unwrap();
        for _ in 0..3 {
            frames
                .recv_timeout(Duration::from_secs(10))
                .expect("BeginFrames come");
        }
        tx.send(VizMsg::InvalidateFrameSinkId(tab)).unwrap();
        // One may have gone out before Viz had the message.
        std::thread::sleep(BEGIN_FRAME_INTERVAL * 3);
        while frames.try_recv().is_ok() {}
        std::thread::sleep(BEGIN_FRAME_INTERVAL * 6);
        assert!(frames.try_recv().is_err(), "no BeginFrame after it went");
        tx.send(VizMsg::Display(DisplayMsg::Shutdown)).unwrap();
        thread.join().unwrap();
    }

    /// The pixels a client sends for a shared image come back to it once
    /// Viz has done with them, taken or not: by then Viz holds the buffer
    /// no more, and the client may draw into it again.
    #[test]
    fn a_shared_images_pixels_come_back_to_its_client() {
        use protocol::viz::Mailbox;
        let (tx, rx) = unbounded();
        let root = FrameSinkId {
            client_id: 0,
            sink_id: 1,
        };
        let thread = spawn_viz_compositor_thread(
            rx,
            root,
            BeginFrameSource::new(),
            Default::default(),
            || Ok(Copying),
        )
        .unwrap();
        let tab = FrameSinkId {
            client_id: 2,
            sink_id: 1,
        };
        let pixels: Arc<[u8]> = Arc::from([0u8; 4]);
        struct Shared(Arc<[u8]>);
        impl AsRef<[u8]> for Shared {
            fn as_ref(&self) -> &[u8] {
                &self.0
            }
        }
        // How many hold the buffer as the client is told: its own alone,
        // so it may draw into it again.
        let (returned_tx, returned) = unbounded();
        let held = Arc::downgrade(&pixels);
        let observer = BeginFrameObserver::new(|_| {}).with_pixels_returned(move |mailbox| {
            let _ = returned_tx.send((mailbox, held.strong_count()));
        });
        tx.send(VizMsg::RegisterFrameSinkId(tab, observer)).unwrap();
        for mailbox in [Mailbox(1), Mailbox(2)] {
            tx.send(VizMsg::FrameSink(
                tab,
                CompositorFrameSinkMsg::CreateSharedImage {
                    mailbox,
                    size: gfx::Size::new(1, 1),
                    pixels: bytes::Bytes::from_owner(Shared(pixels.clone())).into(),
                },
            ))
            .unwrap();
            assert_eq!(
                returned.recv_timeout(Duration::from_secs(10)),
                Ok((mailbox, 1))
            );
        }
        tx.send(VizMsg::Display(DisplayMsg::Shutdown)).unwrap();
        thread.join().unwrap();
    }

    /// A copy request reaches the display, which draws for it.
    #[test]
    fn a_copy_request_is_answered_with_the_next_frame() {
        let (tx, rx) = unbounded();
        let root = FrameSinkId {
            client_id: 0,
            sink_id: 1,
        };
        let thread = spawn_viz_compositor_thread(
            rx,
            root,
            BeginFrameSource::new(),
            Default::default(),
            || Ok(Copying),
        )
        .unwrap();
        let rect = RectF::new(0.0, 0.0, 1.0, 1.0);
        let frame = CompositorFrame {
            metadata: CompositorFrameMetadata {
                device_scale_factor: 1.0,
                frame_token: 1,
                root_background_color: Color::BLACK,
                ..Default::default()
            },
            resource_list: Vec::new(),
            render_pass_list: vec![CompositorRenderPass {
                filters: Vec::new(),
                id: RenderPassId(1),
                output_rect: rect,
                damage_rect: rect,
                shared_quad_state_list: vec![SharedQuadState::default()],
                quad_list: Vec::new(),
            }],
            hit_test: None,
        };
        tx.send(VizMsg::FrameSink(
            root,
            CompositorFrameSinkMsg::SubmitCompositorFrame {
                local_surface_id: LocalSurfaceId::default(),
                frame,
            },
        ))
        .unwrap();
        let (copy_tx, copy_rx) = unbounded();
        let request = CopyOutputRequest::new(move |result| {
            let _ = copy_tx.send(result);
        });
        tx.send(VizMsg::Display(DisplayMsg::RequestCopyOfOutput(request)))
            .unwrap();
        let copy = copy_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("the copy comes")
            .expect("read back");
        assert_eq!(copy.pixels, [0, 0, 0, 255]);
        tx.send(VizMsg::Display(DisplayMsg::Shutdown)).unwrap();
        thread.join().unwrap();
    }

    /// A client is told its first frame has come, once: what showed in its
    /// place may go. One registered again (a new sink) is told again.
    #[test]
    fn a_client_is_told_its_first_frame_once() {
        let (tx, rx) = unbounded();
        let root = FrameSinkId {
            client_id: 0,
            sink_id: 1,
        };
        let thread = spawn_viz_compositor_thread(
            rx,
            root,
            BeginFrameSource::new(),
            Default::default(),
            || Ok(Copying),
        )
        .unwrap();
        let tab = FrameSinkId {
            client_id: 2,
            sink_id: 1,
        };
        let rect = RectF::new(0.0, 0.0, 1.0, 1.0);
        let submit_to = |sink, frame_token| {
            tx.send(VizMsg::FrameSink(
                sink,
                CompositorFrameSinkMsg::SubmitCompositorFrame {
                    local_surface_id: LocalSurfaceId::default(),
                    frame: CompositorFrame {
                        metadata: CompositorFrameMetadata {
                            device_scale_factor: 1.0,
                            frame_token,
                            root_background_color: Color::BLACK,
                            ..Default::default()
                        },
                        resource_list: Vec::new(),
                        render_pass_list: vec![CompositorRenderPass {
                            filters: Vec::new(),
                            id: RenderPassId(1),
                            output_rect: rect,
                            damage_rect: rect,
                            shared_quad_state_list: vec![SharedQuadState::default()],
                            quad_list: Vec::new(),
                        }],
                        hit_test: None,
                    },
                },
            ))
            .unwrap();
        };
        let submit = |frame_token| submit_to(tab, frame_token);
        let (first_tx, first) = unbounded();
        let (token_tx, tokens) = unbounded();
        let register = || {
            let first_tx = first_tx.clone();
            let token_tx = token_tx.clone();
            let observer = BeginFrameObserver::new(|_| {})
                .with_first_frame(move || {
                    let _ = first_tx.send(());
                })
                .with_frame_token(move |token, _| {
                    let _ = token_tx.send(token);
                });
            tx.send(VizMsg::RegisterFrameSinkId(tab, observer)).unwrap();
        };
        register();
        submit(1);
        submit(2);
        first
            .recv_timeout(Duration::from_secs(10))
            .expect("told of the first");
        assert_eq!(
            tokens
                .recv_timeout(Duration::from_secs(10))
                .expect("first token reported"),
            1
        );
        assert_eq!(
            tokens
                .recv_timeout(Duration::from_secs(10))
                .expect("second token reported"),
            2
        );
        // What came after it was handled before the root's frame is drawn
        // and read back.
        submit_to(root, 1);
        let (copy_tx, copy_rx) = unbounded();
        tx.send(VizMsg::Display(DisplayMsg::RequestCopyOfOutput(
            CopyOutputRequest::new(move |_| {
                let _ = copy_tx.send(());
            }),
        )))
        .unwrap();
        copy_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("the root drawn");
        assert!(first.try_recv().is_err(), "once");
        tx.send(VizMsg::InvalidateFrameSinkId(tab)).unwrap();
        register();
        submit(3);
        first
            .recv_timeout(Duration::from_secs(10))
            .expect("told again, registered again");
        assert_eq!(
            tokens
                .recv_timeout(Duration::from_secs(10))
                .expect("token reported after re-register"),
            3
        );
        tx.send(VizMsg::Display(DisplayMsg::Shutdown)).unwrap();
        thread.join().unwrap();
    }

    /// Pending frames defer `on_first_frame` / `on_frame_token` until
    /// activation, unblock immediately when dependencies arrive, and still
    /// advance their activation deadlines when zero clients request
    /// `BeginFrame`.
    #[test]
    fn viz_thread_ticks_deadlines_without_begin_frame_clients_and_notifies_on_activation() {
        use protocol::viz::{EmbedToken, SurfaceId};

        let (tx, rx) = unbounded();
        let root = FrameSinkId {
            client_id: 0,
            sink_id: 1,
        };
        let parent = FrameSinkId {
            client_id: 2,
            sink_id: 1,
        };
        let child = FrameSinkId {
            client_id: 3,
            sink_id: 1,
        };
        let probe = FrameSinkId {
            client_id: 4,
            sink_id: 1,
        };
        let thread = spawn_viz_compositor_thread(
            rx,
            root,
            BeginFrameSource::new(),
            Default::default(),
            || Ok(Copying),
        )
        .unwrap();

        let (parent_first_tx, parent_first) = unbounded();
        let (parent_tok_tx, parent_tokens) = unbounded();
        let (child_tok_tx, child_tokens) = unbounded();
        let (probe_tok_tx, probe_tokens) = unbounded();

        tx.send(VizMsg::RegisterFrameSinkId(
            parent,
            BeginFrameObserver::new(|_| {})
                .with_first_frame(move || {
                    let _ = parent_first_tx.send(());
                })
                .with_frame_token(move |t, lsid| {
                    let _ = parent_tok_tx.send((t, lsid));
                }),
        ))
        .unwrap();
        tx.send(VizMsg::RegisterFrameSinkId(
            child,
            BeginFrameObserver::new(|_| {}).with_frame_token(move |t, lsid| {
                let _ = child_tok_tx.send((t, lsid));
            }),
        ))
        .unwrap();
        tx.send(VizMsg::RegisterFrameSinkId(
            probe,
            BeginFrameObserver::new(|_| {}).with_frame_token(move |t, lsid| {
                let _ = probe_tok_tx.send((t, lsid));
            }),
        ))
        .unwrap();
        tx.send(VizMsg::RegisterFrameSinkHierarchy { parent, child })
            .unwrap();

        let lsid = |seq: u32, tok: u8| LocalSurfaceId {
            parent_sequence_number: seq,
            child_sequence_number: 0,
            embed_token: EmbedToken([tok; 16]),
        };
        let submit = |sink, id, frame_token, deps: Vec<SurfaceId>, deadline: u32| {
            let rect = RectF::new(0.0, 0.0, 1.0, 1.0);
            tx.send(VizMsg::FrameSink(
                sink,
                CompositorFrameSinkMsg::SubmitCompositorFrame {
                    local_surface_id: id,
                    frame: CompositorFrame {
                        metadata: CompositorFrameMetadata {
                            device_scale_factor: 1.0,
                            frame_token,
                            root_background_color: Color::BLACK,
                            activation_dependencies: deps,
                            deadline_in_frames: deadline,
                            ..Default::default()
                        },
                        resource_list: Vec::new(),
                        render_pass_list: vec![CompositorRenderPass {
                            filters: Vec::new(),
                            id: RenderPassId(1),
                            output_rect: rect,
                            damage_rect: rect,
                            shared_quad_state_list: vec![SharedQuadState::default()],
                            quad_list: Vec::new(),
                        }],
                        hit_test: None,
                    },
                },
            ))
            .unwrap();
        };

        // 1. Pending frame must NOT fire on_first_frame/on_frame_token at submit time.
        let child_v1 = SurfaceId {
            frame_sink_id: child,
            local_surface_id: lsid(1, 0x22),
        };
        submit(parent, lsid(1, 0x11), 10, vec![child_v1], 16);
        // Causal barrier: probe is processed in-order after parent's submit.
        submit(probe, lsid(1, 0x33), 99, vec![], 0);
        assert_eq!(
            probe_tokens
                .recv_timeout(Duration::from_secs(10))
                .expect("probe processed"),
            (99, lsid(1, 0x33))
        );
        assert!(
            parent_first.try_recv().is_err(),
            "first_frame deferred while pending"
        );
        assert!(
            parent_tokens.try_recv().is_err(),
            "frame_token deferred while pending"
        );

        // Satisfying dependency cascades immediate activation and fires callbacks.
        submit(child, lsid(1, 0x22), 20, vec![], 0);
        assert_eq!(
            child_tokens
                .recv_timeout(Duration::from_secs(10))
                .expect("child token"),
            (20, lsid(1, 0x22))
        );
        parent_first
            .recv_timeout(Duration::from_secs(10))
            .expect("parent first frame on activation");
        assert_eq!(
            parent_tokens
                .recv_timeout(Duration::from_secs(10))
                .expect("parent token on activation"),
            (10, lsid(1, 0x11))
        );

        // 2. Zero SetNeedsBeginFrame clients: Viz thread still ticks deadlines and forces activation.
        let missing_child = SurfaceId {
            frame_sink_id: child,
            local_surface_id: lsid(2, 0x22),
        };
        submit(parent, lsid(2, 0x11), 11, vec![missing_child], 2);
        assert_eq!(
            parent_tokens
                .recv_timeout(Duration::from_secs(10))
                .expect("deadline tick activates pending frame without BeginFrame clients"),
            (11, lsid(2, 0x11))
        );

        tx.send(VizMsg::Display(DisplayMsg::Shutdown)).unwrap();
        thread.join().unwrap();
    }

    #[test]
    fn advance_interval_absorbs_coarse_timer_overshoot_without_bursting() {
        let interval = BEGIN_FRAME_INTERVAL;
        let t0 = Instant::now();
        // Simulate Windows' 15.625 ms OS clock tick rounding 16.667 ms up to
        // 31.25 ms on the first wake: the next target stays on the fixed grid
        // (33.334 ms, only 2.084 ms ahead) so subsequent ticks land every
        // 15.625 ms and hold ~60 Hz instead of drifting to 32 Hz.
        let scheduled = after(t0, interval);
        let woke_late = after(t0, Duration::from_micros(31_250));
        let next = advance_interval(scheduled, woke_late, interval);
        assert_eq!(next.duration_since(t0), Duration::from_micros(33_334));

        // After a long idle gap (> 1 full interval behind), snap forward to
        // `now + interval` instead of firing a catch-up burst.
        let after_idle = after(t0, Duration::from_millis(500));
        let snapped = advance_interval(scheduled, after_idle, interval);
        assert_eq!(snapped.duration_since(after_idle), interval);
    }
}
