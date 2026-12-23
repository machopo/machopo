//! `postMessage` to and from a window of another process: what the engine
//! hands its host to route (the poster's frame and origin, the proxy it is
//! for, the target origin, the message as it crosses), when (a task of the
//! poster's, after the script that posted), and what it makes of one the
//! host brings (a `message` event whose `source` is the remote window).

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

use dom_api::{
    ClassicScript, DevToolsFrameToken, EngineSettings, FrameClient, FrameId, FrameReplicationState,
    FrameToken, LocalFrameToken, RemoteFrameInit, RemoteFrameToken, RoutedMessage, ScriptEngine,
    TransferableMessage,
};

/// A navigation of a frame of another process a client was asked for: the
/// proxy, the frame that asked, the URL, and whether it replaces.
pub(crate) type RemoteNavigation = (RemoteFrameToken, LocalFrameToken, String, bool);

/// A client that keeps what it is given to route, and the navigations of
/// frames of other processes it is asked for.
#[derive(Clone, Default)]
pub(crate) struct Router(
    pub(crate) Rc<RefCell<Vec<RoutedMessage>>>,
    pub(crate) Rc<RefCell<Vec<RemoteNavigation>>>,
);

impl FrameClient for Router {
    fn child_frame_created(&mut self, _: &dom_api::ChildFrameMade<'_>, _: &dom::Dom) {}
    fn child_document_created(&mut self, _: DevToolsFrameToken, _: dom::NodeId) {}
    fn frame_detached(&mut self, _: FrameToken) {}
    fn navigate(&mut self, _: &dom_api::NavigationAsked<'_>, _: &dom::Dom) -> Option<u64> {
        None
    }
    fn navigate_child(
        &mut self,
        _: &dom_api::ChildNavigationAsked<'_>,
        _: &dom::Dom,
    ) -> Option<u64> {
        None
    }
    fn route_message_event(&mut self, message: RoutedMessage) {
        self.0.borrow_mut().push(message);
    }
    fn navigate_remote(
        &mut self,
        target: RemoteFrameToken,
        initiator: LocalFrameToken,
        url: &str,
        replace: bool,
        _: bool,
        _: protocol::network::ReferrerPolicy,
    ) {
        self.1
            .borrow_mut()
            .push((target, initiator, url.to_owned(), replace));
    }
}

pub(crate) fn eval(engine: &mut crate::TestEngine, frame: FrameId, expr: &str) -> String {
    let source = format!(
        "testRunner.reportHarnessResults((() => {{ try {{ return String({expr}) }} catch (e) {{ return 'threw ' + e.name }} }})())"
    );
    engine.run_classic_script(
        frame,
        &ClassicScript {
            source: &source,
            url: "https://b.test/frame",
            base_url: None,
            line: 1,
            muted: false,
            use_credentials: false,
            referrer_policy: dom::ReferrerPolicy::Default,
            nonce: "",
            parser_inserted: false,
        },
    );
    engine.perform_microtask_checkpoint();
    engine.take_harness_results().expect("reported")
}

pub(crate) const TOP: RemoteFrameToken = RemoteFrameToken([0x10; 16]);
pub(crate) const SIBLING: RemoteFrameToken = RemoteFrameToken([0x20; 16]);

/// A frame of `b.test` under a top-level page of another process, with a
/// sibling of another process before it: the engine, the frame, its token,
/// and what it is given to route.
pub(crate) fn subframe() -> (crate::TestEngine, FrameId, LocalFrameToken, Router) {
    let mut engine = crate::TestEngine::new(EngineSettings { web_tests: true });
    let top = engine.top_frame();
    let page = engine.page_of(top).expect("a page");
    for (token, parent, name) in [(TOP, None, ""), (SIBLING, Some(TOP), "sibling")] {
        engine.create_remote_frame(RemoteFrameInit {
            token,
            devtools_token: DevToolsFrameToken(token.0),
            page,
            parent: parent.map(FrameToken::Remote),
            previous_sibling: None,
            is_main_frame: parent.is_none(),
            replication: FrameReplicationState {
                name: dom_api::bounded_frame_name(name),
                ..Default::default()
            },
        });
    }
    let token = dom_api::new_frame_token();
    let root = engine.create_local_root(page, token, DevToolsFrameToken(token.0));
    engine.configure_local_root(
        root,
        false,
        Some(TOP),
        FrameReplicationState::default(),
        None,
    );
    let router = Router::default();
    engine
        .local_root(root)
        .expect("the local root")
        .bind_hosts(dom_api::LocalRootHostBundle {
            frame_client: Some(Box::new(router.clone())),
            ..Default::default()
        });
    engine
        .create_window(root, "https://b.test/frame", Instant::now())
        .expect("a window");
    (engine, root, token, router)
}

/// A window whose frame the browser took away has no one to hear it.
#[test]
fn a_message_to_a_remote_window_without_its_frame_goes_nowhere() {
    let (mut engine, root, _, router) = subframe();
    assert_eq!(
        eval(&mut engine, root, "(window.saved = parent[0], 0)"),
        "0"
    );
    assert!(engine.delete_remote_frame(SIBLING));
    assert_eq!(
        eval(&mut engine, root, "(saved.postMessage('x', '*'), 0)"),
        "0"
    );
    engine.run_all_due_tasks();
    assert!(router.0.borrow().is_empty());
}

#[test]
fn a_message_to_a_remote_window_is_routed_in_a_task_after_the_script() {
    let (mut engine, root, token, router) = subframe();
    // Posted, with what script does after it: nothing is routed while the
    // script runs, nor till the poster's task does.
    assert_eq!(
        eval(
            &mut engine,
            root,
            "(parent.postMessage({a: 1}, '*'), parent[0].postMessage('two', 'https://a.test/path'), \
             parent.postMessage('three', '/'), parent.postMessage('four'), 'posted')"
        ),
        "posted"
    );
    assert!(router.0.borrow().is_empty());
    engine.run_all_due_tasks();
    let routed = std::mem::take(&mut *router.0.borrow_mut());
    assert_eq!(routed.len(), 4);
    for message in &routed {
        assert_eq!(message.source, Some(token));
        assert_eq!(message.source_origin, "https://b.test");
        assert_eq!(message.message.ports.len(), 0);
        assert!(message.message.array_buffers.is_empty());
        assert!(!message.message.locked_to_agent_cluster);
        assert!(!message.message.data.is_empty());
    }
    // In the order posted: whom each is for, and the origin it is for (any;
    // an origin's serialization; the poster's own for `/` and by default).
    let whom: Vec<_> = routed
        .iter()
        .map(|message| (message.target, message.target_origin.as_deref()))
        .collect();
    assert_eq!(
        whom,
        [
            (TOP, None),
            (SIBLING, Some("https://a.test")),
            (TOP, Some("https://b.test")),
            (TOP, Some("https://b.test")),
        ]
    );
}

#[test]
fn a_remote_windows_post_message_checks_its_arguments_as_a_windows() {
    let (mut engine, root, _, router) = subframe();
    assert_eq!(
        eval(&mut engine, root, "parent.postMessage()"),
        "threw TypeError"
    );
    assert_eq!(
        eval(&mut engine, root, "parent.postMessage('x', 'not a url')"),
        "threw SyntaxError"
    );
    assert_eq!(
        eval(&mut engine, root, "parent.postMessage(() => 1, '*')"),
        "threw DataCloneError"
    );
    assert_eq!(
        eval(
            &mut engine,
            root,
            "parent.postMessage('x', {targetOrigin: '*'})"
        ),
        "undefined"
    );
    engine.run_all_due_tasks();
    let routed = std::mem::take(&mut *router.0.borrow_mut());
    assert_eq!(routed.len(), 1);
    assert_eq!(routed[0].target_origin, None);
}

#[test]
fn a_buffer_transferred_to_a_remote_window_goes_with_the_message_and_is_detached() {
    let (mut engine, root, _, router) = subframe();
    assert_eq!(
        eval(
            &mut engine,
            root,
            "(globalThis.buffer = new Uint8Array([1, 2, 3]).buffer, \
             globalThis.channel = new MessageChannel(), \
             parent.postMessage({buffer}, '*', [buffer, channel.port2]), buffer.byteLength)"
        ),
        "0"
    );
    engine.run_all_due_tasks();
    let routed = std::mem::take(&mut *router.0.borrow_mut());
    assert_eq!(routed.len(), 1);
    assert_eq!(
        routed[0].message.array_buffers,
        [dom_api::TransferredArrayBuffer::fixed(vec![1, 2, 3])]
    );
    // Its port is shipped: no pipe follows it to the other process.
    assert_eq!(routed[0].message.ports.len(), 1);
}

/// A message `root` posts to its parent, as the host would bring it back.
fn posted(
    engine: &mut crate::TestEngine,
    root: FrameId,
    router: &Router,
    script: &str,
) -> TransferableMessage {
    assert_eq!(eval(engine, root, &format!("({script}, 0)")), "0");
    engine.run_all_due_tasks();
    router.0.borrow_mut().pop().expect("routed").message
}

#[test]
fn a_message_from_a_remote_window_is_a_message_event_of_that_source() {
    let (mut engine, root, token, router) = subframe();
    let message = posted(
        &mut engine,
        root,
        &router,
        "parent.postMessage({text: 'hi', buffer: new Uint8Array([7, 8]).buffer}, '*')",
    );
    eval(
        &mut engine,
        root,
        "(globalThis.log = [], addEventListener('message', e => log.push([e.data.text, \
         new Uint8Array(e.data.buffer).join('/'), e.origin, e.source === parent[0], \
         e.source === parent, e.ports.length, e.isTrusted].join())), \
         addEventListener('messageerror', e => log.push('error ' + e.origin)), 0)",
    );
    assert!(engine.post_message_event(
        token,
        Some(SIBLING),
        "https://a.test".to_owned(),
        None,
        message.clone(),
    ));
    // A task of its own: not while the host's call is on the stack.
    assert_eq!(eval(&mut engine, root, "log.length"), "0");
    engine.run_all_due_tasks();
    assert_eq!(
        eval(&mut engine, root, "log.join(';')"),
        "hi,7/8,https://a.test,true,false,0,true"
    );
    // For this window's origin, and for another's: the second is lost.
    assert!(engine.post_message_event(
        token,
        Some(TOP),
        "https://a.test".to_owned(),
        Some("https://b.test".to_owned()),
        message.clone(),
    ));
    assert!(engine.post_message_event(
        token,
        Some(TOP),
        "https://a.test".to_owned(),
        Some("https://c.test".to_owned()),
        message.clone(),
    ));
    engine.run_all_due_tasks();
    assert_eq!(
        eval(&mut engine, root, "log.slice(1).join(';')"),
        "hi,7/8,https://a.test,false,true,0,true"
    );
    // Of a frame that is no more: no source. For a frame that isn't here:
    // nothing.
    assert!(engine.post_message_event(token, None, "null".to_owned(), None, message.clone(),));
    assert!(!engine.post_message_event(
        dom_api::new_frame_token(),
        Some(TOP),
        "https://a.test".to_owned(),
        None,
        message,
    ));
    engine.run_all_due_tasks();
    assert_eq!(eval(&mut engine, root, "log.length"), "3");
    assert_eq!(
        eval(&mut engine, root, "log[2]"),
        "hi,7/8,null,false,false,0,true"
    );
}

#[test]
fn a_message_from_another_process_brings_its_buffers_and_dead_ports() {
    let (mut engine, root, token, router) = subframe();
    let message = posted(
        &mut engine,
        root,
        &router,
        "globalThis.b = new Uint8Array([4, 5, 6]).buffer, globalThis.c = new MessageChannel(), \
         parent.postMessage({b, port: c.port1}, '*', [b, c.port1])",
    );
    assert_eq!(
        message.array_buffers,
        [dom_api::TransferredArrayBuffer::fixed(vec![4, 5, 6])]
    );
    eval(
        &mut engine,
        root,
        "(globalThis.log = [], addEventListener('message', e => { globalThis.got = e; \
         log.push([new Uint8Array(e.data.b).join('/'), e.ports.length, \
         e.ports[0] === e.data.port, e.ports[0] instanceof MessagePort].join()); }), 0)",
    );
    assert!(engine.post_message_event(
        token,
        Some(TOP),
        "https://a.test".to_owned(),
        None,
        message
    ));
    engine.run_all_due_tasks();
    assert_eq!(
        eval(&mut engine, root, "log.join(';')"),
        "4/5/6,1,true,true"
    );
    // The port is entangled with nothing: posting through it does nothing.
    assert_eq!(
        eval(
            &mut engine,
            root,
            "(got.ports[0].postMessage('lost'), got.ports[0].start(), 'ok')"
        ),
        "ok"
    );
    engine.run_all_due_tasks();
    assert_eq!(eval(&mut engine, root, "log.length"), "1");
}

#[test]
fn memory_shared_in_a_message_from_another_process_is_a_messageerror() {
    let (mut engine, root, token, router) = subframe();
    let mut message = posted(
        &mut engine,
        root,
        &router,
        "parent.postMessage('plain', '*')",
    );
    message.locked_to_agent_cluster = true;
    eval(
        &mut engine,
        root,
        "(globalThis.log = [], addEventListener('message', e => log.push('message')), \
         addEventListener('messageerror', e => log.push(['error', e.data, e.origin, \
         e.source === parent].join())), 0)",
    );
    assert!(engine.post_message_event(
        token,
        Some(TOP),
        "https://a.test".to_owned(),
        None,
        message
    ));
    engine.run_all_due_tasks();
    assert_eq!(
        eval(&mut engine, root, "log.join(';')"),
        "error,,https://a.test,true"
    );
}

#[test]
fn wasm_module_posted_to_a_remote_window_is_locked_to_agent_cluster() {
    let (mut engine, root, _, router) = subframe();
    let message = posted(
        &mut engine,
        root,
        &router,
        "parent.postMessage(new WebAssembly.Module(new Uint8Array([0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00])), '*')",
    );
    assert!(message.locked_to_agent_cluster);
}

#[test]
fn resizable_array_buffer_and_length_tracking_views_survive_cross_process_transfer() {
    let (mut engine, root, token, router) = subframe();
    let message = posted(
        &mut engine,
        root,
        &router,
        "(() => {
            const ab = new ArrayBuffer(4, { maxByteLength: 64 });
            new Uint8Array(ab).set([9, 8, 7, 6]);
            const ta = new Uint8Array(ab);
            const dv = new DataView(ab);
            const zero = new ArrayBuffer(0, { maxByteLength: 0 });
            parent.postMessage({ ab, ta, dv, zero }, '*', [ab, zero]);
        })()",
    );
    assert!(!message.locked_to_agent_cluster);
    assert_eq!(
        message.array_buffers,
        [
            dom_api::TransferredArrayBuffer {
                bytes: vec![9, 8, 7, 6],
                max_byte_length: Some(64),
            },
            dom_api::TransferredArrayBuffer {
                bytes: Vec::new(),
                max_byte_length: Some(0),
            },
        ]
    );
    eval(
        &mut engine,
        root,
        "(globalThis.log = [], addEventListener('message', e => {
            const { ab, ta, dv, zero } = e.data;
            const before = [ab.resizable, ab.byteLength, ab.maxByteLength, ta.join(','), dv.byteLength].join(':');
            ab.resize(12);
            const after = [ab.byteLength, ta.byteLength, dv.byteLength, zero.resizable, zero.maxByteLength].join(':');
            log.push(before + '|' + after);
        }), 0)",
    );
    assert!(engine.post_message_event(
        token,
        Some(TOP),
        "https://a.test".to_owned(),
        None,
        message
    ));
    engine.run_all_due_tasks();
    assert_eq!(
        eval(&mut engine, root, "log.join(';')"),
        "true:4:64:9,8,7,6:4|12:12:12:true:0"
    );
}

#[test]
fn over_limit_cross_process_resizable_buffer_degrades_to_messageerror_and_keeps_ports() {
    let (mut engine, root, token, router) = subframe();
    // Single buffer exceeding 1 GiB maxByteLength (0 bytes committed).
    let single = posted(
        &mut engine,
        root,
        &router,
        "(() => {
            const ab = new ArrayBuffer(0, { maxByteLength: (1024 * 1024 * 1024) + 1 });
            const ch = new MessageChannel();
            parent.postMessage({ ab, port: ch.port1 }, '*', [ab, ch.port1]);
        })()",
    );
    assert!(single.locked_to_agent_cluster);
    assert!(single.data.is_empty());
    assert!(single.array_buffers.is_empty());
    assert_eq!(single.ports.len(), 1);

    // Two 513 MiB buffers whose combined maxByteLength exceeds 1 GiB.
    let combined = posted(
        &mut engine,
        root,
        &router,
        "(() => {
            const a = new ArrayBuffer(0, { maxByteLength: 513 * 1024 * 1024 });
            const b = new ArrayBuffer(0, { maxByteLength: 513 * 1024 * 1024 });
            parent.postMessage([a, b], '*', [a, b]);
        })()",
    );
    assert!(combined.locked_to_agent_cluster);
    assert!(combined.array_buffers.is_empty());

    eval(
        &mut engine,
        root,
        "(globalThis.log = [], addEventListener('message', () => log.push('msg')), \
          addEventListener('messageerror', e => log.push('err:' + e.ports.length)), 0)",
    );
    assert!(engine.post_message_event(token, Some(TOP), "https://a.test".to_owned(), None, single));
    assert!(engine.post_message_event(
        token,
        Some(TOP),
        "https://a.test".to_owned(),
        None,
        combined
    ));
    engine.run_all_due_tasks();
    assert_eq!(eval(&mut engine, root, "log.join(';')"), "err:1;err:0");
}

#[test]
fn receiver_defensively_rejects_invalid_resizable_metadata_with_messageerror() {
    let (mut engine, root, token, router) = subframe();
    let valid = posted(
        &mut engine,
        root,
        &router,
        "(() => { const ab = new ArrayBuffer(4, { maxByteLength: 16 }); parent.postMessage(ab, '*', [ab]); })()",
    );
    let mut bad_len = valid.clone();
    bad_len.array_buffers[0].max_byte_length = Some(2);
    let mut bad_cap = valid;
    bad_cap.array_buffers[0].max_byte_length = Some(dom_api::MAX_RESIZABLE_ARRAY_BUFFER_BYTES + 1);

    eval(
        &mut engine,
        root,
        "(globalThis.log = [], addEventListener('message', () => log.push('msg')), \
          addEventListener('messageerror', () => log.push('err')), 0)",
    );
    assert!(engine.post_message_event(
        token,
        Some(TOP),
        "https://a.test".to_owned(),
        None,
        bad_len
    ));
    assert!(engine.post_message_event(
        token,
        Some(TOP),
        "https://a.test".to_owned(),
        None,
        bad_cap
    ));
    engine.run_all_due_tasks();
    assert_eq!(eval(&mut engine, root, "log.join(';')"), "err;err");
}

#[test]
fn same_process_resizable_transfer_is_not_capped_by_cross_process_limit() {
    let (mut engine, root, _, _) = subframe();
    eval(
        &mut engine,
        root,
        "(() => {
            globalThis.got = '';
            const ch = new MessageChannel();
            ch.port2.onmessage = e => {
                globalThis.got = [e.data.resizable, e.data.byteLength, e.data.maxByteLength].join(':');
            };
            const ab = new ArrayBuffer(0, { maxByteLength: 80 * 1024 * 1024 });
            ch.port1.postMessage(ab, [ab]);
        })()",
    );
    engine.run_all_due_tasks();
    assert_eq!(eval(&mut engine, root, "got"), "true:0:83886080");
}

#[test]
fn cross_process_image_bitmap_and_offscreen_canvas_transfer_and_limits() {
    let (mut engine, root, token, router) = subframe();

    // Cross-process clone + transfer of ImageBitmap and unattached OffscreenCanvas.
    let valid_off = posted(
        &mut engine,
        root,
        &router,
        "(() => {
            const c = new OffscreenCanvas(321, 9007199254740991);
            parent.postMessage(c, '*', [c]);
        })()",
    );
    assert!(!valid_off.locked_to_agent_cluster);
    assert_eq!(valid_off.offscreen_canvases.len(), 1);
    assert_eq!(valid_off.offscreen_canvases[0].width, 321);
    assert_eq!(
        valid_off.offscreen_canvases[0].height,
        dom_api::MAX_OFFSCREEN_CANVAS_DIMENSION
    );

    let valid_bmp = posted(
        &mut engine,
        root,
        &router,
        "(() => {
            const src = new OffscreenCanvas(3, 2);
            src.getContext('2d', { alpha: false });
            const t = src.transferToImageBitmap();
            const c = src.transferToImageBitmap();
            parent.postMessage({ t, c }, '*', [t]);
        })()",
    );
    assert!(!valid_bmp.locked_to_agent_cluster);
    assert_eq!(valid_bmp.image_bitmaps.len(), 2);
    assert_eq!(valid_bmp.image_bitmaps[0].bytes.len(), 3 * 2 * 4);
    assert_eq!(valid_bmp.image_bitmaps[0].bytes[0..4], [0, 0, 0, 255]);

    // Placeholder-linked OffscreenCanvas cannot cross processes: degrades to
    // locked_to_agent_cluster (messageerror on receiver) while keeping ports.
    let placeholder_msg = posted(
        &mut engine,
        root,
        &router,
        "(() => {
            const el = document.createElement('canvas');
            const off = el.transferControlToOffscreen();
            const ch = new MessageChannel();
            parent.postMessage({ off, port: ch.port1 }, '*', [off, ch.port1]);
        })()",
    );
    assert!(placeholder_msg.locked_to_agent_cluster);
    assert!(placeholder_msg.data.is_empty());
    assert!(placeholder_msg.offscreen_canvases.is_empty());
    assert_eq!(placeholder_msg.ports.len(), 1);

    // Oversized combined ImageBitmap payload (> 64 MiB) degrades cleanly too.
    let huge_bmp = posted(
        &mut engine,
        root,
        &router,
        "(() => {
            const a = new OffscreenCanvas(4096, 2560);
            a.getContext('2d');
            const ba = a.transferToImageBitmap();
            const ch = new MessageChannel();
            parent.postMessage({ ba, port: ch.port1, clone: ba }, '*', [ch.port1]);
        })()",
    );
    // `ba` appears twice in one message -> V8 deduplicates host object (40 MiB);
    // send two distinct 40 MiB bitmaps to exceed the 64 MiB combined cap.
    assert!(!huge_bmp.locked_to_agent_cluster);
    let over_cap = posted(
        &mut engine,
        root,
        &router,
        "(() => {
            const a = new OffscreenCanvas(4096, 2560);
            a.getContext('2d');
            const b1 = a.transferToImageBitmap();
            const b2 = a.transferToImageBitmap();
            const ch = new MessageChannel();
            parent.postMessage({ b1, b2, port: ch.port1 }, '*', [b1, b2, ch.port1]);
        })()",
    );
    assert!(over_cap.locked_to_agent_cluster);
    assert!(over_cap.image_bitmaps.is_empty());
    assert_eq!(over_cap.ports.len(), 1);

    // Forged wire metadata is defensively rejected with `messageerror`.
    let mut bad_bmp_len = valid_bmp.clone();
    bad_bmp_len.image_bitmaps[0].bytes.truncate(4);
    let mut bad_bmp_side = valid_bmp.clone();
    let over_side = dom_api::MAX_TRANSFERRED_IMAGE_BITMAP_SIDE + 1;
    bad_bmp_side.image_bitmaps[0].width = over_side;
    bad_bmp_side.image_bitmaps[0].height = 1;
    bad_bmp_side.image_bitmaps[0].bytes = vec![0; (over_side as usize) * 4];
    let mut bad_off_dim = valid_off.clone();
    bad_off_dim.offscreen_canvases[0].width = dom_api::MAX_OFFSCREEN_CANVAS_DIMENSION + 1;
    // Unreferenced forged OffscreenCanvas (value is `null`): only
    // `from_transferable`'s upfront `offscreen_canvases_within_limit` catches it.
    let mut bad_unreferenced_off = posted(
        &mut engine,
        root,
        &router,
        "(() => {
            const c = new OffscreenCanvas(10, 10);
            parent.postMessage(null, '*', [c]);
        })()",
    );
    bad_unreferenced_off.offscreen_canvases[0].width = dom_api::MAX_OFFSCREEN_CANVAS_DIMENSION + 1;

    eval(
        &mut engine,
        root,
        "(globalThis.log = [],
          addEventListener('message', e => {
              if (e.data instanceof OffscreenCanvas) {
                  log.push('off:' + e.data.width + 'x' + e.data.height);
              } else {
                  log.push('bmp:' + e.data.t.width + 'x' + e.data.t.height + ':' + e.data.c.width + 'x' + e.data.c.height);
              }
          }),
          addEventListener('messageerror', e => log.push('err:' + e.ports.length)), 0)",
    );
    for msg in [
        valid_off,
        valid_bmp,
        placeholder_msg,
        over_cap,
        bad_bmp_len,
        bad_bmp_side,
        bad_off_dim,
        bad_unreferenced_off,
    ] {
        assert!(engine.post_message_event(
            token,
            Some(TOP),
            "https://a.test".to_owned(),
            None,
            msg
        ));
    }
    engine.run_all_due_tasks();
    assert_eq!(
        eval(&mut engine, root, "log.join(';')"),
        "off:321x9007199254740991;bmp:3x2:3x2;err:1;err:1;err:0;err:0;err:0;err:0"
    );
}

#[test]
fn window_close_flushes_queued_remote_post_message_before_request_close() {
    #[derive(Clone, Default)]
    struct OrderedClient(Rc<RefCell<Vec<&'static str>>>);

    impl FrameClient for OrderedClient {
        fn child_frame_created(&mut self, _: &dom_api::ChildFrameMade<'_>, _: &dom::Dom) {}
        fn child_document_created(&mut self, _: DevToolsFrameToken, _: dom::NodeId) {}
        fn frame_detached(&mut self, _: FrameToken) {}
        fn navigate(&mut self, asked: &dom_api::NavigationAsked<'_>, _: &dom::Dom) -> Option<u64> {
            if matches!(asked.navigation, dom::FrameNavigation::Close) {
                self.0.borrow_mut().push("close");
            }
            None
        }
        fn navigate_child(
            &mut self,
            _: &dom_api::ChildNavigationAsked<'_>,
            _: &dom::Dom,
        ) -> Option<u64> {
            None
        }
        fn route_message_event(&mut self, _: RoutedMessage) {
            self.0.borrow_mut().push("route");
        }
    }

    let mut engine = crate::TestEngine::new(EngineSettings { web_tests: true });
    let opener_page = engine.create_page();
    engine.create_remote_frame(RemoteFrameInit {
        token: TOP,
        devtools_token: DevToolsFrameToken(TOP.0),
        page: opener_page,
        parent: None,
        previous_sibling: None,
        is_main_frame: true,
        replication: FrameReplicationState::default(),
    });
    let popup_page = engine.create_page();
    let popup_token = dom_api::new_frame_token();
    let popup_root =
        engine.create_local_root(popup_page, popup_token, DevToolsFrameToken(popup_token.0));
    engine.configure_local_root(
        popup_root,
        true,
        None,
        FrameReplicationState::default(),
        None,
    );
    engine.set_opened_by_script(popup_root);
    engine.set_frame_opener(
        FrameToken::Local(popup_token),
        Some(FrameToken::Remote(TOP)),
    );
    let client = OrderedClient::default();
    engine
        .local_root(popup_root)
        .expect("popup local root")
        .bind_hosts(dom_api::LocalRootHostBundle {
            frame_client: Some(Box::new(client.clone())),
            ..Default::default()
        });
    engine
        .create_window(popup_root, "https://b.test/popup", Instant::now())
        .expect("popup window");

    assert_eq!(
        eval(
            &mut engine,
            popup_root,
            "(globalThis.localFired = 0, addEventListener('message', () => localFired++), \
              window.postMessage('self', '*'), window.opener.postMessage('bye', '*'), \
              window.close(), localFired)"
        ),
        "0"
    );
    // Remote postMessage was flushed strictly before `FrameNavigation::Close`,
    // while local `window.postMessage` remained queued (no re-entrant JS).
    assert_eq!(*client.0.borrow(), vec!["route", "close"]);
    // Subsequent task turn delivers the local message once and does not duplicate `route`.
    engine.run_all_due_tasks();
    assert_eq!(*client.0.borrow(), vec!["route", "close"]);
    assert_eq!(eval(&mut engine, popup_root, "localFired"), "1");
}

#[test]
fn opaque_origin_remote_post_message_never_matches_slash_or_null() {
    let mut engine = crate::TestEngine::new(EngineSettings { web_tests: true });
    let top = engine.top_frame();
    let page = engine.page_of(top).expect("a page");
    engine.create_remote_frame(RemoteFrameInit {
        token: TOP,
        devtools_token: DevToolsFrameToken(TOP.0),
        page,
        parent: None,
        previous_sibling: None,
        is_main_frame: true,
        replication: FrameReplicationState::default(),
    });
    let token = dom_api::new_frame_token();
    let root = engine.create_local_root(page, token, DevToolsFrameToken(token.0));
    engine.configure_local_root(
        root,
        false,
        Some(TOP),
        FrameReplicationState::default(),
        None,
    );
    let router = Router::default();
    engine
        .local_root(root)
        .expect("the local root")
        .bind_hosts(dom_api::LocalRootHostBundle {
            frame_client: Some(Box::new(router.clone())),
            ..Default::default()
        });
    engine
        .create_sandboxed_window(
            root,
            "https://b.test/sandboxed",
            Instant::now(),
            dom_api::SandboxFlags::ORIGIN,
            false,
            true,
            true,
            None,
        )
        .expect("sandboxed opaque window");

    // `targetOrigin: "/"` and opaque URL targets must neuter transferred buffers
    // without routing any cross-process message; `"*"` still routes with `"null"`.
    assert_eq!(
        eval(
            &mut engine,
            root,
            "(globalThis.b1 = new Uint8Array([1, 2]).buffer, \
              globalThis.b2 = new Uint8Array([3, 4]).buffer, \
              parent.postMessage('slash', '/', [b1]), \
              parent.postMessage('default'), \
              parent.postMessage('data-target', 'data:text/html,x', [b2]), \
              parent.postMessage('wild', '*'), \
              [window.origin, b1.byteLength, b2.byteLength].join(','))"
        ),
        "null,0,0"
    );
    engine.run_all_due_tasks();
    let routed = std::mem::take(&mut *router.0.borrow_mut());
    assert_eq!(routed.len(), 1);
    assert_eq!(routed[0].source_origin, "null");
    assert_eq!(routed[0].target_origin, None);

    // Receiving side must also refuse `target_origin: Some("null")` even when the
    // target document itself has an opaque origin.
    eval(
        &mut engine,
        root,
        "(globalThis.got = [], addEventListener('message', e => got.push(e.data + '@' + e.origin)), 0)",
    );
    let msg = routed[0].message.clone();
    assert!(engine.post_message_event(
        token,
        Some(TOP),
        "null".to_owned(),
        Some("null".to_owned()),
        msg.clone(),
    ));
    assert!(engine.post_message_event(token, Some(TOP), "null".to_owned(), None, msg,));
    engine.run_all_due_tasks();
    assert_eq!(eval(&mut engine, root, "got.join(';')"), "wild@null");
}
