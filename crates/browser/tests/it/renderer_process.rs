//! A renderer in a process of its own: the test starts itself again as
//! the renderer (`child`, below), as an embedder starts its own
//! executable. The browser's side is the same `WebContents` as with a
//! renderer in its process.

use std::process::Command;
use std::sync::Arc;

use browser::RendererLauncher;

use ipc::core::frame::BadMessage;
use ipc::endpoint::{self, Handler, IoLoop, Received};
use ipc::platform::Channel;
use net::test_server::Route;
use protocol::LocalFrameToken;
use protocol::control_channel::{ChannelLink, config, to_browser, to_renderer};
use protocol::renderer::{CompositorMsg, RendererHostMsg, RendererMsg, Routed};
use protocol::viz::{CompositorFrameSinkMsg, FrameSinkId, SinkGrant, ToSink, VizMsg};

use crate::navigation::{
    DrivenViz, SCRIPT_ENGINES, TIMEOUT, TestTab, in_memory, next_commit, next_message,
    tab_launched, tab_with_launcher,
};

/// Set in the test run that is to be a renderer.
const RENDERER: &str = "MACHOPO_TEST_RENDERER";

/// The renderer's side: is a renderer when `RENDERER` says so, and exits
/// with how that ended. Without it (the test run itself) it does nothing.
#[test]
fn child() {
    let Some(role) = std::env::var_os(RENDERER) else {
        return;
    };
    // Whatever it is, it ends by itself in the end: one the browser's
    // side failed to end (the test of that failing) keeps the test run's
    // output open, and the run waits on it.
    std::thread::spawn(|| {
        std::thread::sleep(TIMEOUT * 3);
        std::process::exit(9);
    });
    match role.to_str() {
        // Not a renderer of ours: what no renderer sends, and then it
        // stays, whatever becomes of its channel.
        Some("garbage") => rogue(|link| {
            let _ = link.send(to_browser::HOST, "no message of a renderer's");
        }),
        Some("another's cookies") => rogue(|link| {
            let cookie = Routed {
                local_root: None,
                msg: RendererHostMsg::SetCookie {
                    loader: 999,
                    url: protocol::BoundedUrl::try_new("https://example.test/").unwrap(),
                    line: "a=b".into(),
                },
            };
            let _ = link.send(to_browser::HOST, &cookie);
        }),
        // Not a renderer of ours either: a shared image whose pixels are
        // in the message, where a compositor waits for a region.
        Some("a shared image in its message") => rogue(|link| {
            let _ = link.send(
                to_browser::FRAME_SINK,
                &InlineToSink {
                    frame_sink_id: FrameSinkId {
                        client_id: 1,
                        sink_id: 1,
                    },
                    msg: InlineMsg::CreateSharedImage {
                        mailbox: protocol::viz::Mailbox(1),
                        size: gfx::Size::new(2, 2),
                        format: protocol::viz::SharedImageFormat::Rgba8Premul,
                        pixels: bytes::Bytes::from(vec![0; 16]).into(),
                    },
                },
            );
        }),
        // A shared image's pixels in a region, as a compositor's are:
        // not those of its size, and more than a tile's.
        Some(role @ ("a shared image that can't be right" | "a shared image past a tile")) => {
            let (size, len) = match role {
                "a shared image that can't be right" => (gfx::Size::new(2, 2), 15),
                _ => (gfx::Size::new(257, 256), 257 * 256 * 4),
            };
            rogue_on_local_root(move |link, _, frame_sink_id| {
                // Not on the IO thread, which this is: it is what grants
                // the region waited for.
                let link = link.clone();
                std::thread::spawn(move || {
                    let Some(region) = link.wait_region(len) else {
                        return;
                    };
                    let msg = CompositorFrameSinkMsg::CreateSharedImage {
                        mailbox: protocol::viz::Mailbox(1),
                        size,
                        format: protocol::viz::SharedImageFormat::Rgba8Premul,
                        pixels: region.into(),
                    };
                    let _ = link.send(to_browser::FRAME_SINK, &ToSink { frame_sink_id, msg });
                });
            })
        }
        // A video's picture, in a region of a video's: its planes over one
        // another.
        Some("a video's picture that can't be right") => {
            rogue_on_local_root(move |link, _, frame_sink_id| {
                let link = link.clone();
                std::thread::spawn(move || {
                    let Some(region) = link.wait_region(protocol::viz::MAX_VIDEO_IMAGE_BYTES)
                    else {
                        return;
                    };
                    let size = gfx::Size::new(64, 64);
                    let color_space = protocol::viz::YuvColorSpace {
                        matrix: protocol::viz::YuvMatrix::Bt709,
                        range: protocol::viz::YuvRange::Limited,
                    };
                    let (mut layout, _) =
                        protocol::viz::I420Layout::for_size(size, color_space).unwrap();
                    layout.u.offset = layout.y.offset;
                    let msg = CompositorFrameSinkMsg::CreateSharedImage {
                        mailbox: protocol::viz::Mailbox(1),
                        size,
                        format: protocol::viz::SharedImageFormat::I420(layout),
                        pixels: region.into(),
                    };
                    let _ = link.send(to_browser::FRAME_SINK, &ToSink { frame_sink_id, msg });
                });
            })
        }
        // What Viz would be handed, as its compositor sends it: one that
        // can't be right, and one that can.
        Some(
            role @ ("a frame that can't be right"
            | "a frame that embeds another's"
            | "a frame that can be right"),
        ) => {
            let msg = frame_sink_msg(role);
            rogue_on_local_root(move |link, _, frame_sink_id| {
                let _ = link.send(
                    to_browser::FRAME_SINK,
                    &ToSink {
                        frame_sink_id,
                        msg: msg.clone(),
                    },
                );
            })
        }
        Some("told its grants again") => ends_with_its_grants_again(),
        Some("told what its videos show") => ends_with_what_its_video_shows(),
        Some("a renderer that plays") => crate::audio_output::plays(),
        Some("sound nobody asked for") => crate::audio_output::sends_what_nobody_asked_for(),
        Some("a second channel for its sound") => crate::audio_output::asks_twice(),
        Some("a renderer that plays a video") => crate::video_decoder::plays(),
        Some("a renderer that reads large pictures") => crate::video_decoder::measures(),
        Some("an unknown frame sink") => {
            let msg = frame_sink_msg("a frame that can be right");
            rogue(|link| {
                let _ = link.send(
                    to_browser::FRAME_SINK,
                    &ToSink {
                        frame_sink_id: FrameSinkId {
                            client_id: 999,
                            sink_id: 999,
                        },
                        msg,
                    },
                );
            })
        }
        // Its main thread's acknowledgement of the local roots it shut
        // down, for Viz, as it sends it after what its compositors sent.
        Some("an ack for Viz") => rogue(|link| {
            let _ = link.send(to_browser::ACK_RETIRED, &5_u64);
        }),
        // Takes its end of the channel and never reads it: what the
        // browser sends it waits.
        Some("a renderer that doesn't read") => {
            let _channel = ipc::platform::inherited();
            loop {
                std::thread::sleep(std::time::Duration::from_secs(60));
            }
        }
        // Takes its end of the channel, then more memory until it is
        // refused, and ends as a failed allocation ends a Rust program.
        Some("a renderer that runs out of memory") => {
            let _channel = ipc::platform::inherited();
            let mut held = Vec::new();
            loop {
                held.push(vec![1_u8; 64 << 20]);
            }
        }
        _ => {}
    }
    let exit = match ipc::platform::inherited() {
        Some(channel) => match renderer::run_child_process(channel, SCRIPT_ENGINES) {
            renderer::ChildExit::Ended => 0,
            renderer::ChildExit::NotStarted => 3,
            renderer::ChildExit::Crashed => 4,
        },
        None => 2,
    };
    std::process::exit(exit);
}

/// A process that takes a renderer's end of the channel, sends what
/// `send` does, and then goes on (far longer than a test waits): it reads
/// its channel and heeds nothing, as a renderer that was taken over
/// would.
fn rogue(send: impl FnOnce(&ChannelLink)) -> ! {
    struct Deaf;
    impl Handler<Channel> for Deaf {
        fn message(&mut self, _: Received<'_, Channel>) -> Result<(), BadMessage> {
            Ok(())
        }
    }
    let channel = ipc::platform::inherited().expect("its end of the channel");
    let (link, endpoint) = endpoint::endpoint(channel, config(false));
    let (io, io_handle) = IoLoop::new().expect("a way to wait");
    io_handle.serve(endpoint, Deaf);
    std::thread::spawn(move || io.run());
    send(&link);
    loop {
        std::thread::sleep(std::time::Duration::from_secs(60));
    }
}

/// A process that takes a renderer's end of the channel and ends with 10
/// and how many grants the browser told the GPU process for it as the
/// second channel there was given ([`protocol::frame_sink_channel::FromBrowser::Channel`]):
/// the first is the one it starts with, the second the one to a GPU process
/// started again.
fn ends_with_its_grants_again() -> ! {
    use protocol::frame_sink_channel::FromBrowser;
    struct Channels(u32);
    impl Handler<Channel> for Channels {
        fn message(&mut self, mut received: Received<'_, Channel>) -> Result<(), BadMessage> {
            if received.destination() == to_renderer::VIZ
                && let Ok(FromBrowser::Channel { grants, .. }) = received.decode::<FromBrowser>()
            {
                self.0 = self.0.saturating_add(1);
                if self.0 == 2 {
                    std::process::exit(i32::try_from(grants).map_or(9, |grants| grants + 10));
                }
            }
            Ok(())
        }
    }
    let channel = ipc::platform::inherited().expect("its end of the channel");
    let (_link, endpoint) = endpoint::endpoint(channel, config(false));
    let (io, io_handle) = IoLoop::new().expect("a way to wait");
    io_handle.serve(endpoint, Channels(0));
    std::thread::spawn(move || io.run());
    loop {
        std::thread::sleep(std::time::Duration::from_secs(60));
    }
}

/// A process that takes a renderer's end of the channel and ends with 10
/// and the number of the picture its compositor is told a video shows.
fn ends_with_what_its_video_shows() -> ! {
    struct Shown;
    impl Handler<Channel> for Shown {
        fn message(&mut self, mut received: Received<'_, Channel>) -> Result<(), BadMessage> {
            if received.destination() == to_renderer::COMPOSITOR
                && let Ok(Routed {
                    local_root: Some(_),
                    msg: CompositorMsg::VideoFramesShown(shown),
                }) = received.decode::<Routed<CompositorMsg>>()
            {
                let image = shown.frames.first().map_or(0, |frame| frame.image.0);
                std::process::exit(i32::try_from(image).map_or(9, |image| image + 10));
            }
            Ok(())
        }
    }
    let channel = ipc::platform::inherited().expect("its end of the channel");
    let (_link, endpoint) = endpoint::endpoint(channel, config(false));
    let (io, io_handle) = IoLoop::new().expect("a way to wait");
    io_handle.serve(endpoint, Shown);
    std::thread::spawn(move || io.run());
    loop {
        std::thread::sleep(std::time::Duration::from_secs(60));
    }
}

/// [`rogue`], that sends what `send` does once the browser creates its first
/// local root (passing its `LocalFrameToken` and granted `FrameSinkId`).
fn rogue_on_local_root(
    send: impl Fn(&ChannelLink, LocalFrameToken, FrameSinkId) + Send + 'static,
) -> ! {
    struct OnLocalRoot<F> {
        link: ChannelLink,
        send: F,
    }
    impl<F: Fn(&ChannelLink, LocalFrameToken, FrameSinkId)> Handler<Channel> for OnLocalRoot<F> {
        fn message(&mut self, mut received: Received<'_, Channel>) -> Result<(), BadMessage> {
            if received.destination() == to_renderer::MAIN
                && let Ok(Routed {
                    msg:
                        RendererMsg::CreateLocalRoot {
                            local_root,
                            replaces: None,
                            frame_sink_id,
                            ..
                        },
                    ..
                }) = received.decode::<Routed<RendererMsg>>()
            {
                (self.send)(&self.link, local_root, frame_sink_id);
            }
            Ok(())
        }
    }
    let channel = ipc::platform::inherited().expect("its end of the channel");
    let (link, endpoint) = endpoint::endpoint(channel, config(false));
    let (io, io_handle) = IoLoop::new().expect("a way to wait");
    io_handle.serve(endpoint, OnLocalRoot { link, send });
    std::thread::spawn(move || io.run());
    loop {
        std::thread::sleep(std::time::Duration::from_secs(60));
    }
}

/// A [`ToSink`] as it crosses the channel, with a `CreateSharedImage`
/// whose pixels may be in the message: what a renderer of ours never
/// sends.
#[derive(serde::Serialize)]
struct InlineToSink {
    frame_sink_id: FrameSinkId,
    msg: InlineMsg,
}

/// [`CompositorFrameSinkMsg`], as far as its `CreateSharedImage`: the
/// same variant, the same fields, any buffer.
#[derive(serde::Serialize)]
enum InlineMsg {
    _SubmitCompositorFrame,
    _SetNeedsBeginFrame,
    _DidNotProduceFrame,
    CreateSharedImage {
        mailbox: protocol::viz::Mailbox,
        size: gfx::Size,
        format: protocol::viz::SharedImageFormat,
        pixels: protocol::SharedBuffer,
    },
}

/// What a renderer of `role` sends Viz ([`child`]).
fn frame_sink_msg(role: &str) -> CompositorFrameSinkMsg {
    use protocol::viz::{
        CompositorFrame, CompositorFrameMetadata, CompositorRenderPass, DrawQuad, LocalSurfaceId,
        Material, RenderPassId, ResourceId, SharedQuadState,
    };
    let area = gfx::RectF::new(0.0, 0.0, 200.0, 200.0);
    let material = match role {
        "a frame that can't be right" => Material::Texture {
            resource_id: ResourceId(7),
            tex_coord_rect: area,
            nearest_neighbor: true,
        },
        // The browser's UI's, say, whose sink is the first.
        "a frame that embeds another's" => Material::Surface {
            surface_range: protocol::viz::SurfaceRange::single(protocol::viz::SurfaceId {
                frame_sink_id: protocol::viz::FrameSinkId {
                    client_id: 0,
                    sink_id: 1,
                },
                local_surface_id: LocalSurfaceId::default(),
            }),
            default_background_color: gfx::Color::WHITE,
        },
        _ => Material::SolidColor {
            color: gfx::Color::WHITE,
        },
    };
    CompositorFrameSinkMsg::SubmitCompositorFrame {
        local_surface_id: LocalSurfaceId::default(),
        frame: CompositorFrame {
            metadata: CompositorFrameMetadata {
                device_scale_factor: 1.0,
                frame_token: 1,
                root_background_color: gfx::Color::WHITE,
                ..Default::default()
            },
            resource_list: Vec::new(),
            render_pass_list: vec![CompositorRenderPass {
                filters: Vec::new(),
                backdrop_filters: Vec::new(),
                backdrop_filter_bounds: None,
                backdrop_mask: None,
                id: RenderPassId(1),
                output_rect: area,
                damage_rect: area,
                shared_quad_state_list: vec![SharedQuadState::default()],
                quad_list: vec![DrawQuad {
                    rect: area,
                    shared_quad_state: 0,
                    material,
                }],
            }],
            hit_test: None,
        },
    }
}

/// Starts this test binary again as a renderer.
pub(crate) fn as_a_process() -> RendererLauncher {
    launching("a renderer")
}

/// Starts this test binary again as what `role` says ([`child`]).
pub(crate) fn launching(role: &'static str) -> RendererLauncher {
    launching_in(role, None)
}

/// [`launching`], in `sandbox` when there is one.
fn launching_in(role: &'static str, sandbox: Option<ipc::platform::Sandbox>) -> RendererLauncher {
    RendererLauncher::Process {
        start: Arc::new(move || {
            let mut process = process_as(role);
            process.sandbox.clone_from(&sandbox);
            process
        }),
        wasm_engine: false,
    }
}

/// This test binary, to be started again as what `role` says ([`child`]).
pub(crate) fn process_as(role: &'static str) -> browser::ChildProcess {
    let mut command = Command::new(std::env::current_exe().expect("the test's own path"));
    command
        .args([
            "--exact",
            "renderer_process::child",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(RENDERER, role);
    browser::ChildProcess::new(command)
}

/// What a renderer the test starts by itself (not a tab's) is given.
fn flags() -> browser::RendererFlags {
    browser::RendererFlags {
        test_fonts: false,
        web_tests: false,
        hide_scrollbars: false,
        autoplay_without_gesture: false,
        wait_for_all_pipeline_stages_before_draw: false,
        automation: false,
        user_agent: browser::user_agent(),
        accept_languages: Default::default(),
        system_colors: gfx::SystemColors::DEFAULT,
        num_raster_threads: None,
        num_style_threads: None,
        num_image_decode_threads: None,
        tile_memory_limit: None,
        caret_blink_interval: None,
        parser_budget: Default::default(),
        new_content_rendering_delay: browser::NEW_CONTENT_RENDERING_DELAY,
    }
}

#[test]
fn a_document_loads_in_a_renderer_process() {
    let (mut web_contents, host_rx) = tab_launched(
        as_a_process(),
        false,
        gfx::SystemColors::DEFAULT,
        in_memory(),
    );
    let renderer = web_contents.renderer_pid().expect("a process of its own");
    assert_ne!(renderer, std::process::id());
    // Its messages come over the channel, and the browser's go by it: a
    // navigation commits, and the document the renderer parsed says its
    // title. (A document this short is in the commit itself.)
    web_contents.navigate("about:blank");
    let (_, committed, title) = next_commit(&mut web_contents, &host_rx);
    assert_eq!((committed.as_str(), title.as_str()), ("about:blank", ""));
    web_contents.navigate("data:text/html,<title>from a process</title><p>hello");
    let (_, committed, title) = next_commit(&mut web_contents, &host_rx);
    assert!(committed.starts_with("data:text/html,"), "{committed}");
    assert_eq!(title, "from a process");
    // The same process served both.
    assert_eq!(web_contents.renderer_pid(), Some(renderer));
    web_contents.shutdown();
}

#[test]
fn a_document_longer_than_its_commit_carries_loads_in_a_renderer_process() {
    // Most of the body comes after the commit, by the body's pipe, which
    // crosses with the commit: the title is the last thing in it, past
    // more than the pipe holds at once, so the renderer says it only if
    // every byte came, in order, as the renderer read.
    let mut page = String::from("<!DOCTYPE html><p>");
    let mut n = 0u32;
    while page.len() < 1_500_000 {
        page.push_str(&format!("{n} "));
        n += 1;
    }
    page.push_str(&format!("<title>after {n} numbers</title>"));
    let server = crate::navigation::server(&[("/long", Route::ok("text/html", page.as_str()))]);
    let (mut web_contents, host_rx) = tab_launched(
        as_a_process(),
        false,
        gfx::SystemColors::DEFAULT,
        in_memory(),
    );
    let url = server.url("/long");
    web_contents.navigate(&url);
    // The document commits with its first bytes, with no title yet; the
    // title comes when the parser reaches it.
    let mut committed = None;
    let title = loop {
        let msg = next_message(&mut web_contents, &host_rx, TIMEOUT).expect("the renderer says");
        web_contents.on_renderer_message(&msg);
        match msg {
            RendererHostMsg::DidCommitNavigation { url, .. } => committed = Some(url),
            RendererHostMsg::UpdateTitle(title) if !title.is_empty() => break title,
            RendererHostMsg::RendererGone => panic!("the renderer went"),
            _ => {}
        }
    };
    assert_eq!(committed.as_deref(), Some(url.as_str()));
    assert_eq!(title, format!("after {n} numbers"));
    web_contents.shutdown();
}

/// A tab with a renderer process and a Viz played by the test.
fn tab_in_a_process() -> (
    TestTab,
    crossbeam_channel::Receiver<browser::ContentsEvent>,
    DrivenViz,
) {
    let (mut web_contents, host_rx, viz_rx, begin_frames) = tab_with_launcher(
        as_a_process(),
        true,
        false,
        gfx::SystemColors::DEFAULT,
        Default::default(),
        browser::NEW_CONTENT_RENDERING_DELAY,
        in_memory(),
    );
    web_contents.resize(gfx::Size::new(600, 600), 1.0);
    (web_contents, host_rx, DrivenViz::new(viz_rx, begin_frames))
}

/// The tile memory the browser gives a renderer process is what its
/// compositor keeps: given none, it rasters no tile and makes no shared
/// image, and draws its frames all the same (each visible tile in the
/// page's background color).
#[test]
fn a_renderer_process_keeps_the_tile_memory_it_is_given() {
    let (mut web_contents, host_rx, viz_rx, begin_frames) =
        crate::navigation::tab_with_renderer_flags(
            as_a_process(),
            browser::RendererFlags {
                test_fonts: false,
                web_tests: false,
                hide_scrollbars: false,
                autoplay_without_gesture: false,
                wait_for_all_pipeline_stages_before_draw: true,
                automation: false,
                user_agent: browser::user_agent(),
                accept_languages: Default::default(),
                system_colors: gfx::SystemColors::DEFAULT,
                num_raster_threads: None,
                num_style_threads: None,
                num_image_decode_threads: None,
                tile_memory_limit: Some(1),
                caret_blink_interval: None,
                parser_budget: Default::default(),
                new_content_rendering_delay: browser::NEW_CONTENT_RENDERING_DELAY,
            },
            in_memory(),
        );
    web_contents.resize(gfx::Size::new(600, 600), 1.0);
    let mut viz = DrivenViz::new(viz_rx, begin_frames);
    web_contents.navigate(TILES);
    viz.until_loaded(&mut web_contents, &host_rx);
    // Once it wants no more frames, it has drawn what it would: its
    // tiles would have been made by then.
    viz.run_until(&mut web_contents, &host_rx, "the page drawn", |viz, _| {
        !viz.frames.is_empty() && viz.idle()
    });
    assert_eq!(
        (viz.pixels_shared, viz.pixels_own),
        (0, 0),
        "a tile's shared image"
    );
    web_contents.shutdown();
}

/// A page with more than one tile of text.
const TILES: &str = "data:text/html,<p style='font-size:80px'>tiles tiles tiles tiles tiles";

#[test]
fn a_renderer_processs_tiles_go_to_the_gpu_in_shared_memory() {
    // The renderer is told Viz has a GPU, so its compositor sends each
    // tile's pixels as a shared image as soon as they are drawn, and its
    // frames name them, from the renderer's sink. The pixels aren't in
    // the messages: each tile is drawn in shared memory the browser gave
    // the renderer when it started it, which is what Viz is handed, to
    // copy to the GPU, once.
    let (mut web_contents, host_rx, mut viz) = tab_in_a_process();
    viz.keep_pixels = true;
    web_contents.navigate(TILES);
    viz.until_loaded(&mut web_contents, &host_rx);
    viz.run_until(&mut web_contents, &host_rx, "a frame of tiles", |viz, _| {
        viz.shared_images.len() >= 2 && !viz.frames.is_empty()
    });
    assert_eq!(viz.pixels_own, 0, "a tile's pixels copied into its message");
    assert!(viz.pixels_shared >= 2);
    // What is read there is what was drawn: tiles of a page of text, of
    // more than one color each (a tile of one is sent as its color).
    for pixels in &viz.kept_pixels {
        assert!(pixels.as_bytes().is_none());
        let mut read = vec![0; pixels.len()];
        assert!(pixels.copy_to(0, &mut read));
        assert!(read.chunks(4).any(|pixel| pixel != &read[..4]));
    }
    web_contents.shutdown();
}

/// A page of more tiles than the renderer starts with shared memory for:
/// 1600 pixels each way, every tile with text in it.
fn many_tiles() -> String {
    let line = "tiles ".repeat(60);
    let lines = format!("<div>{line}</div>").repeat(60);
    format!("data:text/html,<body style='margin:0;font-size:30px;white-space:nowrap'>{lines}")
}

#[test]
fn a_renderer_process_out_of_shared_memory_waits_and_is_given_more() {
    // A Viz that never lets go of a tile's pixels: the renderer has no
    // shared memory to draw the next in once what it started with is all
    // out. It waits, asking for more, which the browser gives: later
    // tiles are in shared memory too, past what it started with, and
    // none of them in its message.
    let (mut web_contents, host_rx, mut viz) = tab_in_a_process();
    viz.keep_pixels = true;
    web_contents.resize(gfx::Size::new(1600, 1600), 1.0);
    web_contents.navigate(many_tiles());
    viz.until_loaded(&mut web_contents, &host_rx);
    viz.run_until(
        &mut web_contents,
        &host_rx,
        "more tiles in shared memory than the renderer started with",
        |viz, _| viz.pixels_shared > 16,
    );
    assert_eq!(viz.pixels_own, 0, "a tile's pixels copied into its message");
    // Every one of them whole, wherever it came.
    for pixels in &viz.kept_pixels {
        let mut read = vec![0; pixels.len()];
        assert!(pixels.copy_to(0, &mut read));
        assert!(read.chunks(4).any(|pixel| pixel != &read[..4]));
    }
    web_contents.shutdown();
}

/// Viz, on threads of the browser's, says what a tab's video shows by the
/// tab's end, which tells the renderer's compositor over the channel.
#[test]
fn a_renderer_process_is_told_what_its_videos_show() {
    use protocol::viz::{CompositorFrameSinkClientMsg, Mailbox, ShownVideoFrame, VideoFramesShown};
    let (mut web_contents, host_rx) = tab_launched(
        launching("told what its videos show"),
        false,
        gfx::SystemColors::DEFAULT,
        in_memory(),
    );
    let shown = ShownVideoFrame {
        stream: protocol::viz::VideoStreamId(1),
        image: Mailbox(3),
    };
    web_contents
        .frame_sink_client()
        .send(CompositorFrameSinkClientMsg::VideoFramesShown(
            VideoFramesShown {
                frames: protocol::BoundedVec::try_new(vec![shown]).unwrap(),
                at: ipc::TimeTicks::now(),
            },
        ));
    loop {
        let msg = next_message(&mut web_contents, &host_rx, TIMEOUT).expect("the renderer goes");
        web_contents.on_renderer_message(&msg);
        if matches!(msg, RendererHostMsg::RendererGone) {
            break;
        }
    }
    let exit = web_contents.renderer_exit().expect("ended");
    assert_eq!(exit.status.and_then(|status| status.code()), Some(13));
}

#[test]
fn losing_the_gpu_has_a_renderer_process_make_its_tiles_again() {
    let (mut web_contents, host_rx, mut viz) = tab_in_a_process();
    web_contents.navigate(TILES);
    viz.until_loaded(&mut web_contents, &host_rx);
    viz.run_until(&mut web_contents, &host_rx, "tiles on the GPU", |viz, _| {
        !viz.shared_images.is_empty()
    });
    let before = viz.shared_images.clone();
    // Viz tells the tab's end, which tells the renderer's compositor over
    // the channel.
    web_contents
        .frame_sink_client()
        .send(protocol::viz::CompositorFrameSinkClientMsg::ContextLost);
    viz.run_until(
        &mut web_contents,
        &host_rx,
        "the lost GPU's shared images to go and new ones to come",
        |viz, _| before.is_disjoint(&viz.shared_images) && !viz.shared_images.is_empty(),
    );
    web_contents.shutdown();
}

#[test]
fn what_the_browser_sends_a_renderer_process_that_is_large_goes_by_shared_memory() {
    // A value of 300 KiB the page keeps in IndexedDB and reads back, which
    // the browser sends whole: by a region the browser makes for this
    // renderer, not in the message.
    let server = crate::navigation::server(&[(
        "/page",
        Route::ok(
            "text/html",
            "<!DOCTYPE html><script>
            const LEN = 300 << 10;
            const open = indexedDB.open('big', 1);
            open.onupgradeneeded = () => open.result.createObjectStore('values');
            open.onsuccess = () => {
              const db = open.result;
              const put = db.transaction('values', 'readwrite');
              put.objectStore('values').put('x'.repeat(LEN), 'value');
              put.oncomplete = () => {
                const get = db.transaction('values').objectStore('values').get('value');
                get.onsuccess = () => {
                  document.title = get.result.length === LEN ? 'ran' : 'wrong';
                };
              };
            };
            </script>",
        ),
    )]);
    let (mut web_contents, host_rx) = tab_launched(
        as_a_process(),
        false,
        gfx::SystemColors::DEFAULT,
        in_memory(),
    );
    assert_eq!(web_contents.renderer_shared_memory(), Some((0, 0)));
    web_contents.navigate(server.url("/page"));
    loop {
        let msg = next_message(&mut web_contents, &host_rx, TIMEOUT).expect("the renderer says");
        web_contents.on_renderer_message(&msg);
        if matches!(&msg, RendererHostMsg::UpdateTitle(title) if title == "ran") {
            break;
        }
    }
    // One region, long enough for it.
    let (bytes, _free) = web_contents
        .renderer_shared_memory()
        .expect("a process of its own");
    assert_eq!(bytes, 512 << 10);
    web_contents.shutdown();
}

#[test]
fn each_tab_has_a_renderer_process_of_its_own() {
    // Both on the browser's one IO thread, each heard as itself.
    let mut tabs: Vec<_> = (0..2)
        .map(|_| {
            tab_launched(
                as_a_process(),
                false,
                gfx::SystemColors::DEFAULT,
                in_memory(),
            )
        })
        .collect();
    assert_ne!(tabs[0].0.renderer_pid(), tabs[1].0.renderer_pid());
    for (n, (web_contents, _)) in tabs.iter_mut().enumerate() {
        web_contents.navigate(format!("data:text/html,<title>tab {n}</title>"));
    }
    for (n, (web_contents, host_rx)) in tabs.iter_mut().enumerate() {
        let (_, _, title) = next_commit(web_contents, host_rx);
        assert_eq!(title, format!("tab {n}"));
    }
    for (web_contents, _) in &mut tabs {
        web_contents.shutdown();
    }
}

#[test]
fn a_renderer_processs_frames_are_its_tabs_sinks() {
    let (mut web_contents, host_rx, viz_rx, mut begin_frames) = tab_with_launcher(
        as_a_process(),
        true,
        false,
        gfx::SystemColors::DEFAULT,
        Default::default(),
        browser::NEW_CONTENT_RENDERING_DELAY,
        in_memory(),
    );
    web_contents.resize(gfx::Size::new(200, 200), 1.0);
    web_contents.navigate("data:text/html,<title>drawn</title><p>hello");
    // The test is Viz: it sends `BeginFrame`s (over the channel, to the
    // renderer's compositor) and takes what the renderer's compositor
    // sends back, which names no sink: the browser says whose it is.
    let sink = web_contents.frame_sink_id();
    let deadline = std::time::Instant::now() + TIMEOUT;
    let mut frame_time = 0.0;
    let mut submitted = false;
    while !submitted {
        assert!(std::time::Instant::now() < deadline, "no frame came");
        if begin_frames.wants_begin_frame() {
            begin_frames.issue(frame_time);
            frame_time += 1000.0 / 60.0;
        }
        while let Ok(event) = host_rx.try_recv() {
            if let browser::ContentsEvent::Renderer { msg, .. } = &event {
                web_contents.on_renderer_message(msg);
            } else {
                web_contents.on_navigation_event(event);
            }
        }
        if let Ok(VizMsg::FrameSink(from, msg)) =
            viz_rx.recv_timeout(std::time::Duration::from_millis(20))
        {
            assert_eq!(from, sink);
            begin_frames.did_receive(from, &msg);
            submitted = matches!(msg, CompositorFrameSinkMsg::SubmitCompositorFrame { .. });
        }
    }
    web_contents.shutdown();
}

/// Ends the process `pid` at once, as a crash does.
#[cfg(unix)]
fn end_at_once(pid: u32) {
    let killed = Command::new("kill")
        .args(["-9", &pid.to_string()])
        .status()
        .expect("kill runs");
    assert!(killed.success());
}

#[cfg(unix)]
#[test]
fn a_renderer_process_that_dies_is_reported_gone() {
    let (mut web_contents, host_rx) = tab_launched(
        as_a_process(),
        false,
        gfx::SystemColors::DEFAULT,
        in_memory(),
    );
    web_contents.navigate("data:text/html,<title>alive</title>");
    let (_, _, title) = next_commit(&mut web_contents, &host_rx);
    assert_eq!(title, "alive");
    end_at_once(web_contents.renderer_pid().expect("a process of its own"));
    // Its channel is over: the tab hears it once, after what it sent.
    loop {
        match next_message(&mut web_contents, &host_rx, TIMEOUT).expect("the tab hears") {
            RendererHostMsg::RendererGone => break,
            msg => web_contents.on_renderer_message(&msg),
        }
    }
    web_contents.on_renderer_message(&RendererHostMsg::RendererGone);
    assert!(web_contents.is_crashed());
    web_contents.shutdown();
}

#[test]
fn a_renderer_in_the_browsers_process_has_no_process() {
    let (mut web_contents, _host_rx) = crate::navigation::tab_in(in_memory());
    assert_eq!(web_contents.renderer_pid(), None);
    web_contents.shutdown();
}

/// How the system has the process: its state's letters (`Z` for one that
/// ended and nobody waited for), or none once it is gone.
#[cfg(unix)]
fn state_of(pid: u32) -> Option<String> {
    let out = Command::new("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
        .expect("ps runs");
    let state = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    (!state.is_empty()).then_some(state)
}

/// A sandbox that lets a renderer process commit 256 MiB.
#[cfg(windows)]
fn limited_memory(name: &str) -> ipc::platform::Sandbox {
    let mut sandbox =
        ipc::platform::Sandbox::new(format!("machopo.test.{}.{name}", std::process::id()));
    sandbox.limit_memory(256 << 20);
    sandbox
}

/// Waits for the tab's renderer to go by itself.
#[cfg(windows)]
fn gone(web_contents: &mut TestTab, host_rx: &crossbeam_channel::Receiver<browser::ContentsEvent>) {
    loop {
        let msg = next_message(web_contents, host_rx, TIMEOUT).expect("the renderer goes");
        web_contents.on_renderer_message(&msg);
        if matches!(msg, RendererHostMsg::RendererGone) {
            return;
        }
    }
}

#[cfg(windows)]
#[test]
fn a_renderer_process_that_ran_out_of_its_memory_is_told_apart() {
    let (mut web_contents, host_rx) = tab_launched(
        launching_in(
            "a renderer that runs out of memory",
            Some(limited_memory("out")),
        ),
        false,
        gfx::SystemColors::DEFAULT,
        in_memory(),
    );
    gone(&mut web_contents, &host_rx);
    assert!(web_contents.is_crashed());
    let exit = web_contents.renderer_exit().expect("ended");
    assert!(exit.out_of_memory, "{exit:?}");
    assert!(
        exit.status.is_some_and(|status| !status.success()),
        "{exit:?}"
    );
    web_contents.shutdown();

    // One under the same limit that crashed for another reason didn't.
    let (mut web_contents, host_rx) = tab_launched(
        launching_in("a renderer", Some(limited_memory("crash"))),
        false,
        gfx::SystemColors::DEFAULT,
        in_memory(),
    );
    web_contents.navigate("data:text/html,<title>one</title>");
    assert_eq!(next_commit(&mut web_contents, &host_rx).2, "one");
    web_contents.navigate("about:crash");
    assert!(web_contents.is_crashed());
    let exit = web_contents.renderer_exit().expect("ended");
    assert!(!exit.out_of_memory, "{exit:?}");
    web_contents.shutdown();
}

/// The signal `abort` ends a process with, and the one that kills it.
#[cfg(unix)]
const ABORTED: i32 = 6;
#[cfg(unix)]
const KILLED: i32 = 9;

/// The signal that ended the tab's renderer process, if one did.
#[cfg(unix)]
fn ended_by(web_contents: &TestTab) -> Option<i32> {
    use std::os::unix::process::ExitStatusExt;
    web_contents
        .renderer_exit()
        .and_then(|exit| exit.status)
        .and_then(|status| status.signal())
}

#[cfg(unix)]
#[test]
fn a_renderer_process_told_to_crash_does_and_another_is_started_for_a_reload() {
    let (mut web_contents, host_rx) = tab_launched(
        as_a_process(),
        false,
        gfx::SystemColors::DEFAULT,
        in_memory(),
    );
    web_contents.navigate("data:text/html,<title>one</title>");
    assert_eq!(next_commit(&mut web_contents, &host_rx).2, "one");
    let first = web_contents.renderer_pid().expect("a process of its own");
    // The renderer ends itself (abnormally: the system says it aborted,
    // not that it was killed), and has by the time the tab is asked
    // anything more.
    web_contents.navigate("about:crash");
    assert!(web_contents.is_crashed());
    assert_eq!(ended_by(&web_contents), Some(ABORTED));
    // Seen to its end: nothing is left of the process, not even what
    // waits to be waited for.
    assert_eq!(state_of(first), None);
    assert_eq!(web_contents.renderer_pid(), None);
    assert_eq!(web_contents.renderer_shared_memory(), None);
    // A reload starts another.
    web_contents.reload();
    assert_eq!(next_commit(&mut web_contents, &host_rx).2, "one");
    assert!(!web_contents.is_crashed());
    let second = web_contents.renderer_pid().expect("a process of its own");
    assert_ne!(second, first);
    web_contents.shutdown();
    assert_eq!(state_of(second), None);
}

#[cfg(unix)]
#[test]
fn a_renderer_process_that_hangs_crashes_when_told_to() {
    let (mut web_contents, host_rx) = tab_launched(
        as_a_process(),
        false,
        gfx::SystemColors::DEFAULT,
        in_memory(),
    );
    // Its main thread never comes back from this script.
    web_contents.navigate("data:text/html,<title>stuck</title><script>for(;;){}</script>");
    assert_eq!(next_commit(&mut web_contents, &host_rx).2, "stuck");
    let pid = web_contents.renderer_pid().expect("a process of its own");
    std::thread::sleep(std::time::Duration::from_millis(300));
    web_contents.navigate("about:crash");
    assert!(web_contents.is_crashed());
    assert_eq!(ended_by(&web_contents), Some(ABORTED));
    assert_eq!(state_of(pid), None);
    web_contents.shutdown();
}

/// What the tab is told was wrong with what its renderer sent: the tab
/// ends the renderer for it, as an embedder has it do.
pub(crate) fn bad_message_of(
    web_contents: &mut TestTab,
    host_rx: &crossbeam_channel::Receiver<browser::ContentsEvent>,
) -> browser::BadMessageReason {
    loop {
        match host_rx.recv_timeout(TIMEOUT).expect("the tab hears") {
            browser::ContentsEvent::BadMessage { renderer, reason } => {
                assert!(web_contents.is_current_renderer(renderer));
                web_contents.received_bad_message(reason);
                return reason;
            }
            browser::ContentsEvent::Renderer { msg, .. } => {
                assert!(
                    !matches!(msg, RendererHostMsg::RendererGone),
                    "gone, with nothing said of a bad message"
                );
            }
            _ => {}
        }
    }
}

#[cfg(unix)]
#[test]
fn a_process_that_sends_what_no_renderer_does_is_killed() {
    // What the channel itself refuses, and what the browser's checks do:
    // either way the process, which goes on running, is ended, and the
    // tab shows that its renderer is gone.
    for (role, reason) in [
        ("garbage", browser::BadMessageReason::Channel),
        (
            "another's cookies",
            browser::BadMessageReason::UnknownLoader,
        ),
        (
            "a shared image in its message",
            browser::BadMessageReason::Channel,
        ),
    ] {
        let (mut web_contents, host_rx) = tab_launched(
            launching(role),
            false,
            gfx::SystemColors::DEFAULT,
            in_memory(),
        );
        let pid = web_contents.renderer_pid().expect("a process of its own");
        assert_eq!(
            bad_message_of(&mut web_contents, &host_rx),
            reason,
            "{role}"
        );
        assert!(web_contents.is_crashed(), "{role}");
        assert_eq!(ended_by(&web_contents), Some(KILLED), "{role}");
        // Why, for whoever watches the tab, kept with how it ended.
        let exit = web_contents.crashed_info().expect("crashed");
        assert_eq!(exit.bad_message, Some(reason), "{role}");
        assert_eq!(Some(exit), web_contents.renderer_exit(), "{role}");
        assert_eq!(state_of(pid), None, "{role}: still there");
        assert_eq!(web_contents.renderer_pid(), None, "{role}");
        web_contents.shutdown();
    }
}

#[cfg(unix)]
#[test]
fn a_process_that_doesnt_read_is_ended_as_not_responding() {
    use protocol::control_channel::SendError;
    let (mut web_contents, host_rx) = tab_launched(
        launching("a renderer that doesn't read"),
        false,
        gfx::SystemColors::DEFAULT,
        in_memory(),
    );
    let pid = web_contents.renderer_pid().expect("a process of its own");
    // More than the queue's limit (256 MiB) waits for it by the third, the
    // system's buffer taking a little of the first.
    web_contents.devtools_attach("S");
    let long = "x".repeat(90 << 20);
    let sent: Vec<_> = (0..3)
        .map(|_| web_contents.devtools_message("S", long.clone(), false))
        .collect();
    assert_eq!(sent, [Ok(()), Ok(()), Err(SendError::Gone)]);
    // The tab hears it gone, and of no bad message: it may be another's
    // doing that so much waits for it.
    loop {
        match host_rx.recv_timeout(TIMEOUT).expect("the tab hears") {
            browser::ContentsEvent::BadMessage { reason, .. } => {
                panic!("told of a bad message: {reason:?}")
            }
            browser::ContentsEvent::Renderer {
                msg: RendererHostMsg::RendererGone,
                ..
            } => break,
            browser::ContentsEvent::Renderer { msg, .. } => web_contents.on_renderer_message(&msg),
            _ => {}
        }
    }
    web_contents.on_renderer_message(&RendererHostMsg::RendererGone);
    assert!(web_contents.is_crashed());
    // Ended there and then, as one that sent a bad message is, and why
    // is kept with how.
    assert_eq!(ended_by(&web_contents), Some(KILLED));
    let exit = web_contents.crashed_info().expect("crashed");
    assert!(exit.queue_full, "{exit:?}");
    assert_eq!(exit.bad_message, None);
    assert_eq!(state_of(pid), None, "still there");
    web_contents.shutdown();
}

/// What a renderer sends Viz is checked as the browser's IO thread reads
/// it: what can't be right whatever Viz holds (a quad of a resource its
/// frame hasn't, a shared image's pixels that aren't of its size, a
/// surface embedded, which a renderer's compositor never does) is its
/// bad message, which ends it, and Viz never has it; what can goes on to
/// Viz.
#[test]
fn what_viz_is_sent_that_cant_be_right_ends_its_renderer() {
    use protocol::viz::InvalidFrameSinkMsg;
    let tab = |role| {
        let (mut web_contents, host_rx, viz_rx, _) = tab_with_launcher(
            launching(role),
            true,
            false,
            gfx::SystemColors::DEFAULT,
            Default::default(),
            browser::NEW_CONTENT_RENDERING_DELAY,
            in_memory(),
        );
        web_contents.resize(gfx::Size::new(200, 200), 1.0);
        (web_contents, host_rx, viz_rx)
    };
    let to_viz = |viz_rx: &crossbeam_channel::Receiver<VizMsg>| {
        viz_rx
            .try_iter()
            .filter_map(|msg| match msg {
                VizMsg::FrameSink(_, msg) => Some(format!("{msg:?}")),
                _ => None,
            })
            .filter(|msg| !msg.starts_with("SetNeedsBeginFrame"))
            .collect::<Vec<_>>()
    };
    for (role, bad) in [
        (
            "a frame that can't be right",
            InvalidFrameSinkMsg::UnknownResource,
        ),
        (
            "a shared image that can't be right",
            InvalidFrameSinkMsg::SharedImagePixels,
        ),
        (
            "a shared image past a tile",
            InvalidFrameSinkMsg::SharedImagePixels,
        ),
        (
            "a video's picture that can't be right",
            InvalidFrameSinkMsg::SharedImagePixels,
        ),
        (
            "a frame that embeds another's",
            InvalidFrameSinkMsg::EmbedsSurface,
        ),
    ] {
        let (mut web_contents, host_rx, viz_rx) = tab(role);
        #[cfg(unix)]
        let pid = web_contents.renderer_pid().expect("a process of its own");
        assert_eq!(
            bad_message_of(&mut web_contents, &host_rx),
            browser::BadMessageReason::FrameSink(bad),
            "{role}"
        );
        assert!(web_contents.is_crashed(), "{role}");
        #[cfg(unix)]
        {
            assert_eq!(ended_by(&web_contents), Some(KILLED), "{role}");
            assert_eq!(state_of(pid), None, "{role}: still there");
        }
        // Checked before it went on: Viz would have had it by now.
        assert_eq!(to_viz(&viz_rx), Vec::<String>::new(), "{role}");
        web_contents.shutdown();
    }
    // One that can be right gets to Viz, from the sink the renderer was
    // bound to, and the renderer goes on.
    let (mut web_contents, _host_rx, viz_rx) = tab("a frame that can be right");
    let sink = web_contents.frame_sink_id();
    let from = loop {
        if let VizMsg::FrameSink(from, CompositorFrameSinkMsg::SubmitCompositorFrame { .. }) =
            viz_rx.recv_timeout(TIMEOUT).expect("Viz hears")
        {
            break from;
        }
    };
    assert_eq!(from, sink);
    assert!(!web_contents.is_crashed());
    web_contents.shutdown();
}

/// A new tab's main frame's sink, and a new window's, is registered with
/// Viz before its renderer process is granted it, by the same way: what the
/// process sends the sink once it is granted (straight to a GPU process,
/// as soon as the grant is there) never comes before Viz knows the sink,
/// which would drop it.
#[test]
fn a_new_tabs_sink_is_registered_before_its_process_is_granted_it() {
    let (viz_tx, viz_rx) = crossbeam_channel::unbounded();
    let registered_first = |sink: FrameSinkId| {
        let mut registered = false;
        for msg in viz_rx.try_iter() {
            match msg {
                VizMsg::RegisterFrameSinkId(s, ..) if s == sink => registered = true,
                VizMsg::Grant(_, SinkGrant::Own(s)) if s == sink => return registered,
                _ => {}
            }
        }
        panic!("{sink:?} wasn't granted");
    };
    let mut hosts = browser::RenderProcessHosts::new();
    let (host_tx, host_rx) = crossbeam_channel::unbounded();
    let host_tx = Arc::new(host_tx);
    let viz_host = Arc::downgrade(&host_tx);
    let contents = browser::WebContents::new(
        crate::navigation::next_tab_id(),
        &mut hosts,
        flags(),
        as_a_process(),
        viz_tx.clone(),
        in_memory(),
        Box::new(move |_tab, msg| {
            let _ = host_tx.send(msg);
        }),
    )
    .expect("the renderer starts");
    assert!(registered_first(contents.frame_sink_id()), "the tab's");

    // A window opened by the tab's document, in the tab's process.
    let mut opener = TestTab {
        contents,
        hosts,
        viz_host,
    };
    opener.set_opens_windows(true);
    opener.navigate("about:blank");
    next_commit(&mut opener, &host_rx);
    let opener_token = opener.frame_tree().root_local_token();
    opener.on_renderer_message(&RendererHostMsg::CreateNewWindow {
        request_id: 1,
        opener: opener_token,
        url: protocol::BoundedUrl::new(),
        name: protocol::bounded_frame_name(""),
        user_gesture: true,
        noopener: false,
        noreferrer: false,
        referrer_policy: Default::default(),
        post_data: None,
        form_submission: false,
    });
    let [params] = <[_; 1]>::try_from(opener.take_new_windows()).expect("one new window");
    let (mut opened, _) = browser::WebContents::new_window_in(
        &mut opener.hosts,
        crate::navigation::next_tab_id(),
        &opener.contents,
        &params,
        flags(),
        as_a_process(),
        viz_tx,
        Box::new(|_, _| {}),
    )
    .expect("the new window");
    assert!(registered_first(opened.frame_sink_id()), "the new window's");
    drop(opened.shutdown(&mut opener.hosts));
    opener.shutdown();
}

/// With Viz threads of the browser's, what a renderer process acknowledges
/// for Viz of the sinks it shut down comes by its channel to the browser,
/// and the browser's IO thread passes it on as the process's, by the way
/// what it sent the sinks went: Viz lets go of them by it.
#[test]
fn a_renderers_ack_for_viz_goes_on_as_its_processs() {
    let (viz_tx, viz_rx) = crossbeam_channel::unbounded();
    let host = browser::RenderProcessHost::launch_worker_only(
        flags(),
        &launching("an ack for Viz"),
        viz_tx,
        in_memory(),
        Box::new(|_, _| {}),
    )
    .expect("the renderer starts");
    let mut hosts = browser::RenderProcessHosts::new();
    let process = hosts.add_worker_host(host).child_process_id();
    match viz_rx.recv_timeout(TIMEOUT).expect("Viz hears") {
        VizMsg::RetiredAckFrom(p, 5) if p == process => {}
        msg => panic!("Viz was sent {msg:?}"),
    }
    // The rogue renderer is ended as the browser lets go of it.
    drop(hosts);
}

/// With Viz in a GPU process, what a renderer sends Viz goes by its own
/// channel there: a frame or an ack on its channel to the browser is sent
/// where nothing takes it, the channel's bad message.
#[test]
fn with_a_gpu_process_a_renderers_frames_to_the_browser_are_bad_messages() {
    let (gpu, _from_viz) = crate::gpu_process::launched("viz", gfx::Size::new(1, 1));
    for role in ["an unknown frame sink", "an ack for Viz"] {
        let (told, refused) = crossbeam_channel::unbounded();
        let host = browser::RenderProcessHost::launch_worker_only(
            flags(),
            &launching(role),
            gpu.viz().clone(),
            in_memory(),
            Box::new(move |_, msg| {
                // Heard after the test is over, it goes nowhere.
                if let Err(reason) = msg {
                    let _ = told.send(reason);
                }
            }),
        )
        .expect("the renderer starts");
        let mut hosts = browser::RenderProcessHosts::new();
        hosts.add_worker_host(host);
        assert_eq!(
            refused.recv_timeout(TIMEOUT),
            Ok(browser::BadMessageReason::Channel),
            "{role}"
        );
        drop(hosts);
    }
}

/// A GPU process started in place of one gone gives each renderer process
/// a channel there with how many grants the browser told it for the
/// process: the renderer sends what it draws once the GPU process has had
/// them, not before. Here the tab's renderer has its main frame's sink,
/// told the new GPU process again: one.
#[test]
fn a_renderer_is_given_a_channel_to_a_gpu_process_started_again_with_its_grants() {
    let (mut gpu, from_viz) = crate::gpu_process::launched("viz", gfx::Size::new(1, 1));
    let info = crate::gpu_process::next(&from_viz, |msg| match msg {
        protocol::viz::VizHostMsg::GpuInfo(info) => Some(info),
        _ => None,
    });
    drop(gpu.on_event(browser::GpuHostEvent::GpuInfo(info)));
    let (host_tx, host_rx) = crossbeam_channel::unbounded();
    let host_tx = Arc::new(host_tx);
    let viz_host = Arc::downgrade(&host_tx);
    let mut hosts = browser::RenderProcessHosts::new();
    let contents = browser::WebContents::new(
        crate::navigation::next_tab_id(),
        &mut hosts,
        flags(),
        launching("told its grants again"),
        gpu.viz().clone(),
        in_memory(),
        Box::new(move |_tab, msg| {
            let _ = host_tx.send(msg);
        }),
    )
    .expect("the renderer starts");
    let mut web_contents = TestTab {
        contents,
        hosts,
        viz_host,
    };

    gpu.viz()
        .debug_gpu_process(protocol::gpu_channel::GpuDebug::Crash)
        .unwrap();
    let failed = crate::gpu_process::next(&from_viz, |msg| match msg {
        protocol::viz::VizHostMsg::GpuFailed(error) => Some(error.into_inner()),
        _ => None,
    });
    assert_eq!(
        gpu.on_event(browser::GpuHostEvent::GpuFailed(failed)),
        browser::GpuHostOutcome::StartedAgain
    );
    web_contents.contents.gpu_process_started_again();
    web_contents.hosts.gpu_process_started_again();
    loop {
        let msg = next_message(&mut web_contents, &host_rx, TIMEOUT).expect("the renderer goes");
        web_contents.on_renderer_message(&msg);
        if matches!(msg, RendererHostMsg::RendererGone) {
            break;
        }
    }
    let exit = web_contents.renderer_exit().expect("ended");
    assert_eq!(exit.status.and_then(|status| status.code()), Some(11));
}

/// A GPU process none can start again in place of falls back to Viz
/// threads of the browser's, and a renderer process with a channel to it
/// sends what it draws by its channel to the browser from then on: Viz
/// was told its grants again first, so it takes what the renderer sends.
/// The page the renderer drew in the GPU process is drawn all again (it
/// has nothing more to draw there, and its tiles went with the GPU
/// process: its context is lost), its tiles in shared memory the browser
/// gives it. A renderer launched after sends by the browser from the
/// start. What Viz refuses would end the renderer. One that ends, Viz
/// hears its channel is over (that to the browser, what it sent by).
#[test]
fn once_no_gpu_process_runs_renderers_send_by_the_browser() {
    let (fallen_back_to, sent) = crossbeam_channel::unbounded();
    let (mut gpu, from_viz) = crate::gpu_process::launched_falling_back_to(
        "viz",
        gfx::Size::new(1, 1),
        fallen_back_to,
        None,
    );
    // Viz's queue, noting each process whose channel it hears is over.
    let (sent, channels_gone) = {
        let (to_check, checked) = crossbeam_channel::unbounded();
        let (gone, channels_gone) = crossbeam_channel::unbounded();
        std::thread::spawn(move || {
            for msg in sent {
                if let VizMsg::Grant(process, protocol::viz::SinkGrant::ChannelGone) = &msg {
                    let _ = gone.send(*process);
                }
                if to_check.send(msg).is_err() {
                    break;
                }
            }
        });
        (checked, channels_gone)
    };
    let info = crate::gpu_process::next(&from_viz, |msg| match msg {
        protocol::viz::VizHostMsg::GpuInfo(info) => Some(info),
        _ => None,
    });
    drop(gpu.on_event(browser::GpuHostEvent::GpuInfo(info)));
    let mut hosts = browser::RenderProcessHosts::new();
    let to_viz = gpu.viz().clone();
    let tab = |hosts: &mut browser::RenderProcessHosts| {
        let (host_tx, host_rx) = crossbeam_channel::unbounded();
        let host_tx = Arc::new(host_tx);
        let viz_host = Arc::downgrade(&host_tx);
        let mut contents = browser::WebContents::new(
            crate::navigation::next_tab_id(),
            hosts,
            browser::RendererFlags {
                wait_for_all_pipeline_stages_before_draw: true,
                ..flags()
            },
            as_a_process(),
            to_viz.clone(),
            in_memory(),
            Box::new(move |_tab, msg| {
                let _ = host_tx.send(msg);
            }),
        )
        .expect("the renderer starts");
        contents.resize(gfx::Size::new(600, 600), 1.0);
        (contents, host_rx, viz_host)
    };
    let (contents, host_rx, viz_host) = tab(&mut hosts);
    let process = contents.frame_sink_process();
    let sink = contents.frame_sink_id();
    let mut web_contents = TestTab {
        contents,
        hosts,
        viz_host,
    };
    // Drawn in the GPU process: the renderer has nothing more to draw. The
    // frame is shown as Viz there says it has it.
    web_contents.navigate(TILES);
    let latest = web_contents.latest_navigation_id();
    let deadline = std::time::Instant::now() + TIMEOUT;
    let mut drawn = false;
    while !drawn {
        crossbeam_channel::select! {
            recv(host_rx) -> event => {
                let event = event.expect("the tab's events");
                match crate::navigation::renderer_message(&mut web_contents, event) {
                    Some(RendererHostMsg::VisualStateReady { request_id: 1, frame_token }) => {
                        assert!(frame_token.is_some(), "a frame drawn");
                        drawn = true;
                    }
                    Some(msg) => {
                        web_contents.on_renderer_message(&msg);
                        if let RendererHostMsg::DidFinishLoad { navigation_id, .. } = msg
                            && navigation_id == latest
                        {
                            web_contents.request_visual_state(1);
                        }
                    }
                    None => {}
                }
            }
            recv(from_viz) -> msg => {
                if let Ok(protocol::viz::VizHostMsg::FrameTokenChanged(of, token, id)) = msg
                    && of == sink
                {
                    web_contents.on_navigation_event(browser::ContentsEvent::FrameTokenChanged(
                        of, token, id,
                    ));
                }
            }
            default(deadline.saturating_duration_since(std::time::Instant::now())) => {
                panic!("the page drawn in the GPU process");
            }
        }
    }

    gpu.viz()
        .debug_gpu_process(protocol::gpu_channel::GpuDebug::Crash)
        .unwrap();
    let failed = crate::gpu_process::next(&from_viz, |msg| match msg {
        protocol::viz::VizHostMsg::GpuFailed(error) => Some(error.into_inner()),
        _ => None,
    });
    assert_eq!(
        gpu.on_event(browser::GpuHostEvent::GpuFailed(failed)),
        browser::GpuHostOutcome::FellBack
    );
    assert!(!gpu.viz().is_process());
    web_contents.contents.gpu_process_started_again();
    web_contents.hosts.gpu_process_started_again();
    let (refused, refusals) = crossbeam_channel::unbounded();
    let mut viz = crate::navigation::DrivenViz::new(
        crate::navigation::checked_by_viz(sent, move |msg| {
            let _ = refused.send(msg);
        }),
        viz::BeginFrameSource::new(),
    );
    viz.run_until(
        &mut web_contents,
        &host_rx,
        "the page drawn again",
        |viz, _| viz.pixels_shared >= 1 && !viz.frames.is_empty(),
    );
    assert_eq!(viz.pixels_own, 0, "a tile's pixels copied into its message");
    assert!(!web_contents.is_crashed());

    let TestTab {
        contents: mut first,
        mut hosts,
        viz_host: _,
    } = web_contents;
    let (later, later_rx, later_host) = tab(&mut hosts);
    assert_ne!(later.frame_sink_process(), process);
    let mut later = TestTab {
        contents: later,
        hosts,
        viz_host: later_host,
    };
    let frames = viz.frames.len();
    later.navigate(TILES);
    viz.until_loaded(&mut later, &later_rx);
    assert!(viz.frames.len() > frames, "the later renderer's frames");
    assert!(!later.is_crashed());
    assert!(refusals.try_recv().is_err(), "refused: {refusals:?}");
    first.shutdown(&mut later.hosts).join();
    assert_eq!(channels_gone.recv_timeout(TIMEOUT), Ok(process));
    later.shutdown();
}

/// With Viz in a GPU process, a renderer the browser can make no channel
/// there for (here the GPU process has gone, as when machopo ends) doesn't
/// start, and the process started for it is ended: it could draw nothing.
#[test]
fn a_renderer_with_no_channel_to_the_gpu_process_doesnt_start() {
    let (mut gpu, from_viz) = crate::gpu_process::launched("gone", gfx::Size::new(1, 1));
    let failed = crate::gpu_process::next(&from_viz, |msg| match msg {
        protocol::viz::VizHostMsg::GpuFailed(error) => Some(error.into_inner()),
        _ => None,
    });
    drop(gpu.on_event(browser::GpuHostEvent::GpuFailed(failed)));
    let (started, pid) = crossbeam_channel::unbounded();
    let launcher = RendererLauncher::Process {
        start: Arc::new(move || {
            let mut process = process_as("a renderer");
            let started = started.clone();
            process.started = Some(Box::new(move |pid| {
                started.send(pid).expect("the test hears");
            }));
            process
        }),
        wasm_engine: false,
    };
    let launched = browser::RenderProcessHost::launch(
        flags(),
        &launcher,
        gpu.viz().clone(),
        in_memory(),
        Box::new(|_, _| {}),
    );
    assert!(
        launched.is_err(),
        "a renderer with no channel to Viz started"
    );
    let _pid = pid.try_recv().expect("its process was started");
    #[cfg(unix)]
    assert_eq!(state_of(_pid), None, "its process is there still");
}

/// A renderer process sending a Viz frame on a `FrameSinkId` that was not
/// granted to it is killed with `BadMessageReason::UnknownFrameSink`.
#[test]
fn a_renderer_process_sending_to_an_unknown_frame_sink_is_killed() {
    let (mut web_contents, host_rx, viz_rx, _) = tab_with_launcher(
        launching("an unknown frame sink"),
        true,
        false,
        gfx::SystemColors::DEFAULT,
        Default::default(),
        browser::NEW_CONTENT_RENDERING_DELAY,
        in_memory(),
    );
    assert_eq!(
        bad_message_of(&mut web_contents, &host_rx),
        browser::BadMessageReason::UnknownFrameSink
    );
    assert!(web_contents.is_crashed());
    let forwarded_to_viz: Vec<_> = viz_rx
        .try_iter()
        .filter(|msg| matches!(msg, VizMsg::FrameSink(..)))
        .collect();
    assert!(forwarded_to_viz.is_empty(), "{forwarded_to_viz:?}");
    web_contents.shutdown();
}

/// A worker-only renderer process (`RenderProcessHost::launch_worker_only`, no
/// `LocalRoot`, no GPU, no system fonts) starts cleanly (`RendererReady`), does
/// not touch Viz or fonts, shuts down cleanly via two-phase
/// `RenderProcessHosts` shutdown before `StoragePartition::close()`, and when
/// a tabless worker-only process sends a bad message, `kill_renderer` kills
/// its OS process and removes it from the table.
#[test]
fn a_worker_only_renderer_process_starts_handles_bad_message_and_shuts_down() {
    let flags = || browser::RendererFlags {
        test_fonts: false,
        web_tests: false,
        hide_scrollbars: false,
        autoplay_without_gesture: false,
        wait_for_all_pipeline_stages_before_draw: false,
        automation: false,
        user_agent: browser::user_agent(),
        accept_languages: Default::default(),
        system_colors: gfx::SystemColors::DEFAULT,
        num_raster_threads: None,
        num_style_threads: None,
        num_image_decode_threads: None,
        tile_memory_limit: None,
        caret_blink_interval: None,
        parser_budget: Default::default(),
        new_content_rendering_delay: browser::NEW_CONTENT_RENDERING_DELAY,
    };

    // 1. Clean startup & two-phase shutdown without any tab / LocalRoot.
    let partition = in_memory();
    let (viz_tx, viz_rx) = crossbeam_channel::unbounded();
    let (msg_tx, msg_rx) = crossbeam_channel::unbounded();
    let host = browser::RenderProcessHost::launch_worker_only(
        flags(),
        &as_a_process(),
        viz_tx,
        partition.clone(),
        Box::new(move |id, msg| {
            let _ = msg_tx.send((id, msg));
        }),
    )
    .expect("worker-only renderer starts");
    let _pid = host.pid().expect("a process of its own");
    let mut hosts = browser::RenderProcessHosts::new();
    let renderer = hosts.add_worker_host(host);
    let (from, ready) = msg_rx.recv_timeout(TIMEOUT).expect("RendererReady arrives");
    assert_eq!(from, renderer);
    let ready = ready.expect("not a bad message");
    assert!(matches!(ready.msg, RendererHostMsg::RendererReady));
    assert_eq!(
        hosts.route(renderer, ready.local_root, &ready.msg),
        browser::Route::Renderer(Vec::new())
    );
    assert!(viz_rx.try_iter().next().is_none(), "no Viz traffic");

    let asked = std::time::Instant::now();
    hosts.ask_all_to_shut_down();
    let deadline = asked + browser::shutdown::LIMIT;
    assert_eq!(hosts.wait_for_remaining_shutdown(asked, deadline), None);
    assert!(hosts.is_empty());
    #[cfg(unix)]
    assert_eq!(state_of(_pid), None, "worker-only process exited cleanly");
    // Viz lets go of what it let the process do once the browser let go
    // of it and its channel is over: it hears both, and nothing else.
    let process = renderer.child_process_id();
    let mut ends = Vec::new();
    while ends.len() < 2 {
        match viz_rx
            .recv_timeout(TIMEOUT)
            .expect("Viz hears the process's ends")
        {
            VizMsg::Grant(p, grant) if p == process => ends.push(grant),
            msg => panic!("Viz was sent {msg:?}"),
        }
    }
    ends.sort_by_key(|grant| format!("{grant:?}"));
    assert_eq!(
        ends,
        [
            protocol::viz::SinkGrant::ChannelGone,
            protocol::viz::SinkGrant::HostGone
        ]
    );
    partition.close();

    // 2. Rogue tabless worker-only process sending a bad message is killed.
    let partition = in_memory();
    let (viz_tx, _viz_rx) = crossbeam_channel::unbounded();
    let (bad_tx, bad_rx) = crossbeam_channel::unbounded();
    let rogue_host = browser::RenderProcessHost::launch_worker_only(
        flags(),
        &launching("another's cookies"),
        viz_tx,
        partition.clone(),
        Box::new(move |id, msg| {
            let _ = bad_tx.send((id, msg));
        }),
    )
    .expect("rogue worker-only process starts");
    let _rogue_pid = rogue_host.pid().expect("a process of its own");
    let rogue_id = hosts.add_worker_host(rogue_host);
    let (from, bad) = bad_rx.recv_timeout(TIMEOUT).expect("bad message arrives");
    assert_eq!(from, rogue_id);
    let reason = bad.expect_err("expected UnknownLoader bad message");
    assert_eq!(reason, browser::BadMessageReason::UnknownLoader);
    assert!(hosts.tabs_of(rogue_id).is_empty());
    assert!(hosts.kill_renderer(rogue_id, reason));
    assert!(hosts.is_empty());
    #[cfg(unix)]
    assert_eq!(
        state_of(_rogue_pid),
        None,
        "rogue worker-only process killed"
    );
    partition.close();
}
