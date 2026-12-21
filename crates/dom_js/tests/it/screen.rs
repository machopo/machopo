//! Stage 1 `Window` / `WorkerGlobalScope` additions: `window.screen`,
//! `screen.orientation` (read-only metrics, `change` event dispatch, rejected
//! `lock()`, and `unlock()`), legacy `clientInformation` / `status` / `BarProp`
//! reflectors, and `reportError(error)`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Instant;

use dom_api::{ClassicScript, EngineSettings, ScriptEngine};
use gfx::{RectF, SizeF};
use protocol::renderer::ScreenInfo;

#[derive(Clone, Default)]
struct DisplayState {
    viewport: SizeF,
    scroll: gfx::PointF,
    window_rect: Option<RectF>,
    screen_info: Option<ScreenInfo>,
    layout_updates: u32,
}

struct DisplayLayout {
    document: dom::NodeId,
    state: Rc<RefCell<DisplayState>>,
    attached: Rc<Cell<bool>>,
}

impl dom_api::FrameLayout for DisplayLayout {
    fn shows(&mut self, document: dom::NodeId) -> bool {
        self.attached.get() && document == self.document
    }
    fn update_style_and_layout(&mut self, _: &dom::Cx<'_, '_>) {
        self.state.borrow_mut().layout_updates += 1;
    }
    fn element_box(&self, _: dom::NodeId) -> Option<gfx::ElementBox> {
        None
    }
    fn client_rects(&self, _: dom::NodeId) -> Vec<RectF> {
        Vec::new()
    }
    fn viewport(&self) -> gfx::Viewport {
        let state = self.state.borrow();
        gfx::Viewport {
            size: state.viewport,
            device_scale_factor: 1.0,
            scroll: state.scroll,
            content_size: state.viewport,
        }
    }
    fn window_screen_rect(&self) -> Option<RectF> {
        self.state.borrow().window_rect
    }
    fn screen_info(&self) -> Option<ScreenInfo> {
        self.state.borrow().screen_info
    }
    fn computed_style<'gc>(
        &self,
        _: &dom::Cx<'_, 'gc>,
        _: dom::NodeRef<'gc>,
    ) -> Option<std::sync::Arc<computed_style::ComputedStyle>> {
        None
    }
    fn element_at(&mut self, _: gfx::PointF) -> Option<dom::NodeId> {
        None
    }
    fn elements_at(&mut self, _: gfx::PointF) -> Vec<dom::NodeId> {
        Vec::new()
    }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

struct ScreenPage {
    // Drop the persistent root before `engine` destroys the GC heap.
    document: dom::NodeRoot,
    engine: crate::TestEngine,
    state: Rc<RefCell<DisplayState>>,
    attached: Rc<Cell<bool>>,
}

impl ScreenPage {
    fn new(initial: DisplayState) -> Self {
        let mut engine = crate::TestEngine::new(EngineSettings { web_tests: true });
        let document = engine
            .create_window(
                engine.top_frame(),
                "https://example.test/page.html",
                Instant::now(),
            )
            .expect("a window");
        let id = engine.dom_mut().read(|cx| cx.node_id(document.get(cx.gc)));
        let state = Rc::new(RefCell::new(initial));
        let attached = Rc::new(Cell::new(true));
        engine.set_layout(Box::new(DisplayLayout {
            document: id,
            state: Rc::clone(&state),
            attached: Rc::clone(&attached),
        }));
        Self {
            engine,
            document,
            state,
            attached,
        }
    }

    fn eval(&mut self, source: &str) -> String {
        self.eval_at(source, "https://example.test/app.js")
    }

    fn eval_at(&mut self, source: &str, url: &str) -> String {
        let wrapped = format!(
            "testRunner.reportHarnessResults((() => {{ try {{ return String((() => {{ return {source}; }})()); }} \
             catch (e) {{ return '!' + e.name + ':' + e.message; }} }})())"
        );
        self.engine.run_classic_script(
            self.engine.top_frame(),
            &ClassicScript {
                source: &wrapped,
                url,
                base_url: None,
                line: 1,
                muted: false,
                use_credentials: false,
                referrer_policy: dom::ReferrerPolicy::Default,
                nonce: "",
                parser_inserted: false,
            },
        );
        self.engine.perform_microtask_checkpoint();
        self.engine.take_harness_results().unwrap_or_default()
    }

    fn run(&mut self, source: &str, url: &str) {
        self.engine.run_classic_script(
            self.engine.top_frame(),
            &ClassicScript {
                source,
                url,
                base_url: None,
                line: 1,
                muted: false,
                use_credentials: false,
                referrer_policy: dom::ReferrerPolicy::Default,
                nonce: "",
                parser_inserted: false,
            },
        );
        self.engine.perform_microtask_checkpoint();
    }
}

#[test]
fn screen_precedence_sanitization_and_orientation_change() {
    let mut page = ScreenPage::new(DisplayState {
        viewport: SizeF::new(640.0, 480.0),
        scroll: gfx::PointF::new(0.0, 0.0),
        window_rect: Some(RectF::new(10.0, 20.0, 500.0, 900.0)),
        screen_info: Some(ScreenInfo {
            rect: RectF::new(0.0, 0.0, 1920.0, 1080.0),
            color_depth: 30,
        }),
        layout_updates: 0,
    });

    // Firing before `screen.orientation` is accessed is a safe no-op.
    let top = page.engine.top_frame();
    page.engine.fire_screen_orientation_change(top);
    let materialized = page.engine.dom_mut().read(|cx| {
        let win = cx.window_of(page.document.get(cx.gc)).expect("top window");
        cx.existing_screen_orientation(win).is_some()
    });
    assert!(!materialized);

    // Explicit `ScreenInfo` overrides `window_screen_rect` and `viewport`.
    assert_eq!(
        page.eval(
            "[screen === window.screen, screen instanceof Screen, \
              screen.width, screen.height, screen.availWidth, screen.availHeight, \
              screen.availLeft, screen.availTop, \
              screen.colorDepth, screen.pixelDepth, \
              screen.orientation === screen.orientation, \
              screen.orientation instanceof ScreenOrientation, \
              screen.orientation instanceof EventTarget, \
              screen.orientation.type, screen.orientation.angle].join(',')"
        ),
        "true,true,1920,1080,1920,1080,0,0,30,30,true,true,true,landscape-primary,0"
    );

    // Secondary monitor origin flows through `availLeft` / `availTop`.
    page.state.borrow_mut().screen_info = Some(ScreenInfo {
        rect: RectF::new(-1920.0, 40.0, 1920.0, 1080.0),
        color_depth: 24,
    });
    assert_eq!(
        page.eval("[screen.availLeft, screen.availTop].join(',')"),
        "-1920,40"
    );

    // Reading screen getters never forces a layout flush.
    assert_eq!(page.state.borrow().layout_updates, 0);

    // Non-finite, negative, and zero colorDepth values sanitize safely.
    page.state.borrow_mut().screen_info = Some(ScreenInfo {
        rect: RectF::new(f32::NAN, 0.0, -50.0, f32::INFINITY),
        color_depth: 0,
    });
    assert_eq!(
        page.eval(
            "[screen.width, screen.height, screen.availWidth, screen.availHeight, \
              screen.availLeft, screen.availTop, \
              screen.colorDepth, screen.pixelDepth, screen.orientation.type].join(',')"
        ),
        "0,0,0,0,0,0,24,24,landscape-primary"
    );

    // Without `ScreenInfo`, fall back to `window_screen_rect` for size and `(0, 0)` for origin.
    page.state.borrow_mut().screen_info = None;
    assert_eq!(
        page.eval(
            "[screen.width, screen.height, screen.availWidth, screen.availHeight, \
              screen.availLeft, screen.availTop, \
              screen.colorDepth, screen.pixelDepth, screen.orientation.type].join(',')"
        ),
        "500,900,500,900,0,0,24,24,portrait-primary"
    );

    // Without either rect, fall back to viewport dimensions.
    page.state.borrow_mut().window_rect = None;
    assert_eq!(
        page.eval(
            "[screen.width, screen.height, screen.colorDepth, screen.orientation.type].join(',')"
        ),
        "640,480,24,landscape-primary"
    );

    // Orientation `change` fires non-bubbling, non-cancelable to listener and `onchange`.
    page.run(
        "globalThis.events = []; \
         screen.orientation.addEventListener('change', (e) => events.push('L:' + e.bubbles + ':' + e.cancelable + ':' + (e.target === screen.orientation))); \
         screen.orientation.onchange = (e) => events.push('H:' + e.type);",
        "https://example.test/app.js",
    );
    page.engine.fire_screen_orientation_change(top);
    assert_eq!(page.eval("events.join('|')"), "L:false:false:true|H:change");

    // Detached layout yields zero dimensions, 24-bit depth, and landscape-primary.
    page.attached.set(false);
    assert_eq!(
        page.eval(
            "[screen.width, screen.height, screen.availWidth, screen.availHeight, \
              screen.colorDepth, screen.pixelDepth, screen.orientation.type, screen.orientation.angle].join(',')"
        ),
        "0,0,0,0,24,24,landscape-primary,0"
    );
    assert_eq!(page.state.borrow().layout_updates, 0);

    // Screen members are read-only while `window.screen` itself is `[Replaceable]`.
    assert_eq!(
        page.eval(
            "(() => { 'use strict'; const out = []; \
             for (const fn of [() => { screen.width = 1; }, () => { screen.height = 1; }, () => { screen.orientation.type = 'x'; }, () => { screen.orientation.angle = 90; }]) { \
               try { fn(); out.push('ok'); } catch (e) { out.push(e.name); } \
             } \
             const orig = window.screen; window.screen = 42; out.push(window.screen === 42); out.push(orig instanceof Screen); \
             return out.join(','); })()"
        ),
        "TypeError,TypeError,TypeError,TypeError,true,true"
    );
}

#[test]
fn screen_orientation_lock_unlock_and_detached_iframe() {
    let mut page = crate::history::Page::new("https://example.test/");
    page.eval(
        "globalThis.results = []; \
         Promise.all([ \
           screen.orientation.lock().then(() => 'ok', (e) => 'missing:' + (e instanceof TypeError)), \
           screen.orientation.lock('bogus').then(() => 'ok', (e) => 'bogus:' + (e instanceof TypeError)), \
           screen.orientation.lock(null).then(() => 'ok', (e) => 'null:' + (e instanceof TypeError)), \
           ...['any','natural','landscape','portrait','portrait-primary','portrait-secondary','landscape-primary','landscape-secondary'] \
             .map((v) => screen.orientation.lock(v).then(() => 'ok', (e) => v + ':' + e.name)), \
         ]).then((r) => { globalThis.results = r; }); 0",
    );
    page.engine.perform_microtask_checkpoint();
    assert_eq!(
        page.eval("results.join('|')"),
        "missing:true|bogus:true|null:true|any:NotSupportedError|natural:NotSupportedError|\
         landscape:NotSupportedError|portrait:NotSupportedError|portrait-primary:NotSupportedError|\
         portrait-secondary:NotSupportedError|landscape-primary:NotSupportedError|landscape-secondary:NotSupportedError"
    );
    assert_eq!(
        page.eval("String(screen.orientation.unlock())"),
        "undefined"
    );

    // Detached iframe: `lock()` rejects and `unlock()` throws with the iframe's `InvalidStateError`.
    page.eval(
        "const iframe = document.createElement('iframe'); \
         document.body.appendChild(iframe); \
         const iWin = iframe.contentWindow; \
         const iDomEx = iWin.DOMException; \
         const orient = iWin.screen.orientation; \
         globalThis.detachedLock = ''; \
         globalThis.detachedUnlock = ''; \
         globalThis.detachedScreen = ''; \
         iframe.remove(); \
         globalThis.detachedScreen = [iWin.screen.width, iWin.screen.height, iWin.screen.colorDepth, iWin.screen.pixelDepth].join(','); \
         orient.lock('portrait').then(() => { globalThis.detachedLock = 'ok'; }, (e) => { globalThis.detachedLock = e.name + ':' + (e instanceof iDomEx); }); \
         try { orient.unlock(); globalThis.detachedUnlock = 'ok'; } catch (e) { globalThis.detachedUnlock = e.name + ':' + (e instanceof iDomEx); } 0",
    );
    page.engine.perform_microtask_checkpoint();
    assert_eq!(
        page.eval("[detachedScreen, detachedLock, detachedUnlock].join('|')"),
        "0,0,24,24|InvalidStateError:true|InvalidStateError:true"
    );
}

#[test]
fn legacy_compat_client_information_status_and_bar_props() {
    let mut page = crate::history::Page::new("https://example.test/");
    assert_eq!(
        page.eval(
            "(() => { \
              const names = ['locationbar', 'menubar', 'personalbar', 'scrollbars', 'statusbar', 'toolbar']; \
              const objs = names.map((n) => window[n]); \
              const same = names.every((n, i) => window[n] === objs[i]); \
              const inst = objs.every((o) => o instanceof BarProp); \
              const vis = objs.every((o) => o.visible === true); \
              const distinct = new Set(objs).size === 6; \
              const initStatus = window.status; \
              window.status = 'ready'; \
              const updatedStatus = window.status; \
              const alias = window.clientInformation === window.navigator; \
              const iframe = document.createElement('iframe'); \
              document.body.appendChild(iframe); \
              const iWin = iframe.contentWindow; \
              const iBar = iWin.toolbar; \
              const beforeDetach = iBar.visible; \
              iframe.remove(); \
              const afterDetach = iBar.visible; \
              window.clientInformation = 'replaced'; \
              window.toolbar = 'replaced-bar'; \
              return [same, inst, vis, distinct, initStatus, updatedStatus, alias, beforeDetach, afterDetach, window.clientInformation, window.toolbar].join(','); \
            })()"
        ),
        "true,true,true,true,,ready,true,true,false,replaced,replaced-bar"
    );
}

#[test]
fn report_error_semantics_cross_realm_reentrancy_and_detached() {
    let mut page = crate::history::Page::new("https://example.test/");
    page.engine.run_classic_script(
        page.engine.top_frame(),
        &ClassicScript {
            source: "globalThis.seen = [];
                const errObj = new TypeError('boom');
                for (const val of [1, errObj, null, undefined]) {
                    let fired = false;
                    self.addEventListener('error', (e) => {
                        fired = true;
                        seen.push([
                            e.message.length > 0,
                            e.filename,
                            e.lineno > 0,
                            e.colno > 0,
                            e.bubbles,
                            e.cancelable,
                            Object.is(e.error, val),
                        ].join(':'));
                        e.preventDefault();
                    }, { once: true });
                    self.reportError(val);
                    seen.push('sync=' + fired);
                }",
            url: "https://example.test/reporter.js",
            base_url: None,
            line: 1,
            muted: false,
            use_credentials: false,
            referrer_policy: dom::ReferrerPolicy::Default,
            nonce: "",
            parser_inserted: false,
        },
    );
    let expected_row = "true:https://example.test/reporter.js:true:true:false:true:true";
    assert_eq!(
        page.eval("seen.join('|')"),
        format!(
            "{expected_row}|sync=true|{expected_row}|sync=true|{expected_row}|sync=true|{expected_row}|sync=true"
        )
    );

    // Metadata, validation, non-constructor, illegal receiver, and getter avoidance.
    assert_eq!(
        page.eval(
            "(() => { \
              const out = [window.reportError.name, window.reportError.length]; \
              try { self.reportError(); } catch (e) { out.push(e.name + ':' + e.message.includes(\"'Window'\")); } \
              try { window.reportError.call({}, 1); } catch (e) { out.push(e.name); } \
              try { new window.reportError(1); } catch (e) { out.push(e.name); } \
              let invoked = false; \
              self.addEventListener('error', (e) => e.preventDefault(), { once: true }); \
              self.reportError({ \
                get name() { invoked = true; return 'x'; }, \
                get message() { invoked = true; return 'y'; }, \
                get fileName() { invoked = true; return 'z'; }, \
                get lineNumber() { invoked = true; return 1; }, \
                toString() { invoked = true; return 's'; }, \
              }); \
              out.push('invoked=' + invoked); \
              let depth = 0; \
              self.addEventListener('error', (e) => { \
                depth++; \
                e.preventDefault(); \
                if (depth === 1) self.reportError('reentrant'); \
              }); \
              self.reportError('outer'); \
              out.push('depth=' + depth); \
              return out.join('|'); \
            })()"
        ),
        "reportError|1|TypeError:true|TypeError|TypeError|invoked=false|depth=1"
    );

    // Cross-realm receiver dispatches at `otherWindow` (never top window), and detached call stays safe.
    assert_eq!(
        page.eval(
            "(() => { \
              let topHit = false; \
              window.addEventListener('error', () => { topHit = true; }); \
              const iframe = document.createElement('iframe'); \
              document.body.appendChild(iframe); \
              const other = iframe.contentWindow; \
              const err = new RangeError('cross'); \
              let childInfo = 'none'; \
              other.addEventListener('error', (e) => { \
                childInfo = (e.error === err) + ':' + (e instanceof other.ErrorEvent); \
                e.preventDefault(); \
              }); \
              window.reportError.call(other, err); \
              iframe.remove(); \
              other.reportError('after-detach'); \
              return topHit + '|' + childInfo; \
            })()"
        ),
        "false|true:true"
    );
}

#[test]
fn visual_viewport_metrics_resize_scroll_order_and_detached() {
    let mut page = ScreenPage::new(DisplayState {
        viewport: SizeF::new(640.5, 480.25),
        scroll: gfx::PointF::new(12.5, 34.75),
        window_rect: None,
        screen_info: None,
        layout_updates: 0,
    });
    let top = page.engine.top_frame();
    let doc_id = page
        .engine
        .dom_mut()
        .read(|cx| cx.node_id(page.document.get(cx.gc)));

    // Resize before `visualViewport` is materialized still fires on `window` without allocating `visualViewport`.
    page.run(
        "globalThis.log = []; \
         window.onresize = (e) => { log.push('win-pre:' + e.bubbles + ':' + e.cancelable); };",
        "https://example.test/app.js",
    );
    page.engine.fire_resize_event(top);
    let materialized = page.engine.dom_mut().read(|cx| {
        let win = cx.window_of(page.document.get(cx.gc)).expect("top window");
        cx.existing_visual_viewport(win).is_some()
    });
    assert!(!materialized);
    assert_eq!(page.eval("log.join('|')"), "win-pre:false:false");

    // Materializing `visualViewport` and attaching `onresize` inside `window.onresize` delivers in the same step.
    page.run(
        "log = []; \
         window.onresize = () => { \
           log.push('win-attr'); \
           if (!globalThis.boundVv) { \
             globalThis.boundVv = true; \
             visualViewport.onresize = (e) => log.push('vv-attr:' + e.bubbles + ':' + e.cancelable); \
             visualViewport.addEventListener('resize', () => log.push('vv-listener')); \
           } \
         }; \
         window.addEventListener('resize', () => log.push('win-listener'));",
        "https://example.test/app.js",
    );
    page.engine.fire_resize_event(top);
    assert_eq!(
        page.eval("log.join(',')"),
        "win-attr,win-listener,vv-attr:false:false,vv-listener"
    );

    // Metrics retain fractional CSS pixel coordinates and identity.
    assert_eq!(
        page.eval(
            "[visualViewport === window.visualViewport, visualViewport instanceof VisualViewport, \
              visualViewport instanceof EventTarget, visualViewport.toString(), \
              visualViewport.offsetLeft, visualViewport.offsetTop, \
              visualViewport.pageLeft, visualViewport.pageTop, \
              visualViewport.width, visualViewport.height, visualViewport.scale].join(',')"
        ),
        "true,true,true,[object VisualViewport],0,0,12.5,34.75,640.5,480.25,1"
    );

    // Document scroll fires window (bubbled) then visualViewport (non-bubbling); element scroll skips visualViewport.
    page.run(
        "log = []; \
         const root = document.createElement('html'); \
         const body = document.createElement('body'); \
         root.appendChild(body); \
         document.appendChild(root); \
         const div = document.createElement('div'); \
         body.appendChild(div); \
         globalThis.div = div; \
         div.addEventListener('scroll', () => log.push('div')); \
         window.onscroll = () => log.push('win-scroll'); \
         visualViewport.onscroll = (e) => log.push('vv-scroll:' + e.bubbles + ':' + e.cancelable);",
        "https://example.test/app.js",
    );
    let div_id = page.engine.dom_mut().read(|cx| {
        let body = cx.body(page.document.get(cx.gc)).expect("body");
        cx.node_id(cx.first_child(body).expect("div"))
    });
    page.engine.fire_scroll_event(div_id);
    page.engine.fire_scroll_event(doc_id);
    assert_eq!(
        page.eval("log.join(',')"),
        "div,win-scroll,vv-scroll:false:false"
    );

    // Detached layout zeroes all metrics including `scale`, and `window.visualViewport` is `[Replaceable]`.
    page.attached.set(false);
    assert_eq!(
        page.eval(
            "[visualViewport.offsetLeft, visualViewport.offsetTop, \
              visualViewport.pageLeft, visualViewport.pageTop, \
              visualViewport.width, visualViewport.height, visualViewport.scale].join(',')"
        ),
        "0,0,0,0,0,0,0"
    );
    assert_eq!(
        page.eval("(() => { const orig = window.visualViewport; window.visualViewport = 7; return (window.visualViewport === 7) + ':' + (orig instanceof VisualViewport); })()"),
        "true:true"
    );
}

#[test]
fn window_stop_scopes_to_local_subtree_and_cancels_planned_form_navigation() {
    struct StopRecorder {
        stopped: Rc<RefCell<Vec<dom_api::LocalFrameToken>>>,
        next_begin: Cell<u64>,
    }

    impl dom_api::FrameClient for StopRecorder {
        fn child_frame_created(&mut self, _: &dom_api::ChildFrameMade<'_>, _: &dom::Dom) {}

        fn child_document_created(&mut self, _: dom_api::DevToolsFrameToken, _: dom::NodeId) {}

        fn frame_detached(&mut self, _: dom_api::FrameToken) {}

        fn navigate(&mut self, _: &dom_api::NavigationAsked<'_>, _: &dom::Dom) -> Option<u64> {
            let id = self.next_begin.get() + 1;
            self.next_begin.set(id);
            Some(id)
        }

        fn navigate_child(
            &mut self,
            asked: &dom_api::ChildNavigationAsked<'_>,
            _dom: &dom::Dom,
        ) -> Option<u64> {
            match asked.navigation {
                dom_api::ChildNavigation::Src(src) if src.starts_with("javascript:") => None,
                _ => {
                    let id = self.next_begin.get() + 1;
                    self.next_begin.set(id);
                    Some(id)
                }
            }
        }

        fn stop_loading(&mut self, frame: dom_api::LocalFrameToken) {
            self.stopped.borrow_mut().push(frame);
        }
    }

    let mut page = crate::history::Page::new("https://example.test/");
    let stopped = Rc::new(RefCell::new(Vec::new()));
    let top = page.engine.top_frame();
    page.engine
        .local_root(top)
        .expect("local root")
        .bind_hosts(dom_api::LocalRootHostBundle {
            frame_client: Some(Box::new(StopRecorder {
                stopped: Rc::clone(&stopped),
                next_begin: Cell::new(0),
            })),
            ..Default::default()
        });

    page.eval(
        "const a = document.createElement('iframe'); \
         const b = document.createElement('iframe'); \
         document.body.append(a, b); \
         const grand = a.contentDocument.createElement('iframe'); \
         a.contentDocument.body.appendChild(grand); \
         globalThis.a = a; globalThis.b = b; globalThis.grand = grand; \
         a.src = 'https://example.test/slow-a'; \
         grand.src = 'https://example.test/slow-grand'; \
         b.src = 'https://example.test/slow-b'; \
         const fa = a.contentDocument.createElement('form'); \
         fa.action = 'https://example.test/form-a'; \
         a.contentDocument.body.appendChild(fa); \
         const fb = b.contentDocument.createElement('form'); \
         fb.action = 'https://example.test/form-b'; \
         b.contentDocument.body.appendChild(fb); \
         fa.submit(); fb.submit(); 0",
    );

    let frames = page
        .engine
        .local_root(top)
        .expect("local root")
        .frames_in_tree_order();
    assert_eq!(frames.len(), 4);
    let (frame_a, frame_grand, frame_b) = (frames[1], frames[2], frames[3]);
    let token_a = page.engine.frame_token(frame_a).expect("token a");
    let token_b = page.engine.frame_token(frame_b).expect("token b");
    assert!(page.engine.navigation(frame_a).is_some());
    assert!(page.engine.navigation(frame_grand).is_some());
    assert!(page.engine.navigation(frame_b).is_some());

    // Stopping iframe A clears A and its grandchild and notifies browser for A only; sibling B remains pending.
    page.eval("a.contentWindow.stop(); 0");
    assert_eq!(*stopped.borrow(), vec![token_a]);
    assert!(page.engine.navigation(frame_a).is_none());
    assert!(page.engine.navigation(frame_grand).is_none());
    assert!(page.engine.navigation(frame_b).is_some());

    // Stopping iframe B via `stop_frame_loading` (ancestor in another process) clears B without echoing `stop_loading`.
    page.engine.stop_frame_loading(token_b);
    assert_eq!(*stopped.borrow(), vec![token_a]);
    assert!(page.engine.navigation(frame_b).is_none());

    // Re-submit form on B only (not stopped again), then drain tasks: A's queued form submission stays cancelled while B's submits.
    page.eval("const fb2 = b.contentDocument.querySelector('form'); fb2.submit(); 0");
    while page.engine.run_due_tasks() {}
    assert!(page.engine.navigation(frame_a).is_none());
    assert!(page.engine.navigation(frame_b).is_some());

    // Detached iframe `stop()` is a silent no-op and never reports to the browser.
    page.eval("const w = a.contentWindow; a.remove(); w.stop(); 0");
    assert_eq!(*stopped.borrow(), vec![token_a]);
}
