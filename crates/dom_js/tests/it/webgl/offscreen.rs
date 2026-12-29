//! WebGL on an `OffscreenCanvas`, of a page's and of a worker's.

use std::time::Duration;

use dom_api::{ScriptEngine, WorkerEngine, WorkerGlobalHost};
use dom_js::V8WorkerEngine;

use super::*;

/// A dedicated worker, whose GPU process is as [`Page`]'s.
struct Worker {
    engine: V8WorkerEngine,
    tasks: dom::TaskTokens,
    gpu: Fake,
}

struct Alone;

impl WorkerGlobalHost for Alone {
    fn post_to_owner(&self, _: dom::SerializedMessage) {}
    fn close(&self) {}
    fn report_error(&self, _: dom_api::WorkerError) {}
    fn fetch_script(&self, _: &url::Url) -> dom_api::FetchedScript {
        dom_api::FetchedScript {
            script: None,
            csp_violations: Vec::new(),
        }
    }
    fn start_fetch(&self, _: &dom::FetchRequest) {}
    fn cancel_fetch(&self, _: u64) {}
    fn register_blob_url(&self, _: &str, _: &dom::BlobData) {}
    fn revoke_blob_url(&self, _: &str) {}
    fn start_module_fetch(
        &self,
        _: &url::Url,
        _: dom::ModuleType,
        _: dom::ScriptCors,
        _: bool,
        _: Option<&url::Url>,
        _: dom::ReferrerPolicy,
    ) -> u64 {
        0
    }
}

impl Worker {
    fn new() -> Self {
        let kind = dom::WorkerKind::Dedicated;
        let mut engine = V8WorkerEngine::new(EngineSettings { web_tests: true }, kind);
        let (tasks, gpu) = (dom::TaskTokens::default(), Fake::default());
        engine.bind_hosts(dom_api::WorkerHostBundle {
            common: dom_api::CommonThreadHosts {
                task_waker: Some(tasks.waker()),
                ..Default::default()
            },
            canvas_layout: Some(Box::new(Layout {
                document: None,
                gpu: Some(gpu.clone()),
            })),
        });
        let url = url::Url::parse("https://example.test/worker.js").unwrap();
        engine.create_global(
            dom_api::WorkerGlobalParams {
                url: url.clone(),
                origin: url.origin(),
                name: String::new(),
                time_origin: Instant::now(),
                user_agent: "Machopo/1".to_owned(),
                webdriver: false,
                module: false,
                cross_origin_isolated: false,
                is_secure_context: true,
                prohibits_mixed_security_contexts: false,
                insecure_requests_policy:
                    site::mixed_content::InsecureRequestPolicy::LEAVE_INSECURE_REQUESTS_ALONE,
                agent_cluster: dom::AgentCluster::origin_keyed(0, url.origin()),
                referrer_policy: dom::ReferrerPolicy::Default,
                content_security_policies: Arc::default(),
            },
            Box::new(Alone),
        );
        Self { engine, tasks, gpu }
    }

    /// As [`Page::eval`].
    fn eval(&mut self, source: &str) -> String {
        self.engine.run_classic_script(&script(&reporting(source)));
        self.engine.send_webgl_commands();
        self.engine.take_harness_results().expect("reported")
    }

    /// What is written in `log` since the last time, once the tasks are done that are due by
    /// so long from now.
    fn hears_in(&mut self, time: Duration) -> String {
        let at = Instant::now() + time;
        loop {
            let due = self.tasks.take_due_by(at);
            if due.is_empty() {
                return self.eval("log.splice(0).join()");
            }
            for number in due {
                self.engine.run_dom_task(number);
            }
        }
    }
}

/// `listens(canvas)` has it write in `log` what it hears of its context `gl`, which it wants
/// back.
const LISTENS: &str = "var log = [], listens = canvas => {
     for (const what of ['lost', 'restored', 'creationerror'])
         canvas.addEventListener('webglcontext' + what, event => {
             log.push([what, event instanceof WebGLContextEvent, event.target === canvas,
                       event.isTrusted, event.statusMessage, gl && gl.isContextLost()].join(' '));
             event.preventDefault();
         });
 }; 0";

#[test]
fn an_offscreen_canvas_has_one_kind_of_context() {
    let mut page = Page::new(true);
    page.does(
        "var o = new OffscreenCanvas(3, 2), gl = o.getContext('webgl', { alpha: false });
         [gl instanceof WebGLRenderingContext, gl.canvas === o, o.getContext('webgl') === gl,
          o.getContext('webgl2'), o.getContext('2d'), o.getContext('bitmaprenderer'),
          gl.getContextAttributes().alpha, gl.drawingBufferWidth, gl.drawingBufferHeight].join()",
        "true,true,true,,,,false,3,2",
        &[],
    );
    page.does(
        "var o = new OffscreenCanvas(0, 2 ** 40), gl = o.getContext('webgl2');
         [gl instanceof WebGL2RenderingContext, o.getContext('webgl'), o.getContext('webgl2') === gl,
          gl.drawingBufferWidth, gl.drawingBufferHeight].join()",
        "true,,true,1,1024",
        &[],
    );
    page.does(
        "['2d', 'bitmaprenderer'].map(kind => {
             const o = new OffscreenCanvas(1, 1);
             return !!o.getContext(kind) && [o.getContext('webgl'), o.getContext('webgl2')].join();
         }).join()",
        ",,,",
        &[],
    );
    // The name is no value of this enumeration, though it is one of an element's.
    let wrong = page.eval("o.getContext('experimental-webgl')");
    assert!(wrong.starts_with("!TypeError"), "{wrong}");
    page.does(
        "o.getContext('webgl2', { powerPreference: 1 })",
        "!TypeError: Failed to execute 'getContext' on 'OffscreenCanvas': The provided value '1' is not a valid enum value of type WebGLPowerPreference.",
        &[],
    );
    let created = std::mem::take(&mut page.gpu.0.lock().unwrap().created);
    let sizes = created.iter().map(|wanted| {
        let gfx::Size { width, height } = wanted.size;
        (wanted.version, wanted.buffer.alpha, width, height)
    });
    let sizes: Vec<_> = sizes.collect();
    let all = [
        (WebGlVersion::One, false, 3, 2),
        (WebGlVersion::Two, true, 0, u32::MAX),
    ];
    assert_eq!(sizes, all);
    // Once its canvas has gone to someone else, there is none.
    page.does(
        "var o = new OffscreenCanvas(1, 1); structuredClone(o, { transfer: [o] }); o.getContext('webgl')",
        "!InvalidStateError: OffscreenCanvas object is detached.",
        &[],
    );
    page.does(
        "var o = new OffscreenCanvas(1, 1); o.getContext('webgl');
         structuredClone(o, { transfer: [o] })",
        "!InvalidStateError: OffscreenCanvas at index 0 already has a rendering context.",
        &[],
    );
}

/// Those of the canvas of an element that isn't in charge of it any more, too.
#[test]
fn an_offscreen_canvas_changes_its_size() {
    let mut page = Page::new(true);
    for canvas in [
        "new OffscreenCanvas(3, 2)",
        "(e => { e.width = 3; e.height = 2; return e.transferControlToOffscreen(); })(canvas())",
    ] {
        page.eval(&format!(
            "var o = {canvas}, gl = o.getContext('webgl'); gl.clear(1); 0"
        ));
        page.does(
            "o.width = 7; o.height = 2; gl.clear(2); [gl.drawingBufferWidth, gl.drawingBufferHeight].join()",
            "7,2",
            &["Resize { width: 7, height: 2 }", "Clear { mask: 2 }"],
        );
    }
}

const READ: &str = "CanvasPixels(PixelsOf { x: 0, y: 0, width: 3, height: 2, format: 6408, kind: 5121, bytes: 24 })";

/// It isn't on the canvas any more then, even if what is drawn is to stay.
#[test]
fn what_was_drawn_becomes_an_image_bitmap() {
    let mut page = Page::new(true);
    page.eval(
        "var to = canvas(), shown = to.getContext('bitmaprenderer');
         var gives = options => {
             const o = new OffscreenCanvas(3, 2);
             return (o.getContext('webgl', options), o);
         }; 0",
    );
    let cleared = "Resize { width: 3, height: 2 }";
    for options in ["{}", "{ preserveDrawingBuffer: true }"] {
        page.eval(&format!("var o = gives({options}); 0"));
        page.does(
            "var bitmap = o.transferToImageBitmap(); [bitmap, bitmap.width, bitmap.height].join()",
            "[object ImageBitmap],3,2",
            &[READ, cleared],
        );
    }
    // The top row first, with the colors as they are to be used.
    let bytes: Vec<u8> = (13..=24).chain(1..=12).collect();
    page.does(
        "shown.transferFromImageBitmap(bitmap); atob(to.toDataURL().split(',')[1])",
        &format!("Png (3, 2) Premultiplied {bytes:?}"),
        &[],
    );
    page.does(
        "var o = gives({ premultipliedAlpha: false }); shown.transferFromImageBitmap(o.transferToImageBitmap());
         atob(to.toDataURL().split(',')[1])",
        "Png (3, 2) Premultiplied [1, 1, 1, 16, 1, 1, 1, 20, 2, 2, 2, 24, 0, 0, 0, 4, 0, 0, 0, 8, 0, 0, 1, 12]",
        &[READ, cleared],
    );
    page.gpu.0.lock().unwrap().has_no_pixels = true;
    let lost = "!InvalidStateError: Cannot transfer an ImageBitmap from an OffscreenCanvas whose WebGL context is lost.";
    page.does("o.transferToImageBitmap()", lost, &[]);
}

/// Whoever may read an `OffscreenCanvas` has what its context drew, and nothing once that is
/// lost.
#[test]
fn an_image_of_what_was_drawn_offscreen() {
    let mut page = Page::with_context();
    page.eval(
        "gl.bindTexture(gl.TEXTURE_2D, gl.createTexture());
         var image = source => {
             gl.texImage2D(gl.TEXTURE_2D, 1, gl.RGB, gl.RGBA, gl.UNSIGNED_BYTE, source);
             return gl.getError();
         };
         var o = new OffscreenCanvas(3, 2), its = o.getContext('webgl'); 0",
    );
    page.told();
    page.eval("image(o)");
    let told = page.told();
    assert_eq!(told[0], READ);
    assert!(
        told[1].starts_with("Pixels { size: (3, 2), premultiplied: true"),
        "{told:?}"
    );
    for source in [
        "canvas().getContext('2d').drawImage(o, 0, 0)",
        "canvas().getContext('2d').createPattern(o, 'repeat')",
        "o.convertToBlob()",
        "createImageBitmap(o)",
    ] {
        page.does(&format!("{source}; 0"), "0", &[READ]);
    }
    page.gpu.0.lock().unwrap().has_no_pixels = true;
    page.does(
        "canvas().getContext('2d').drawImage(o, 0, 0); o.convertToBlob(); createImageBitmap(o); 0",
        "0",
        &[],
    );
    page.does("image(o)", "1282", &[]);
}

/// The canvas hears of it, as an element does: in its page, and in a worker, where nothing
/// is a document's.
#[test]
fn an_offscreen_canvas_loses_its_context_and_has_it_back() {
    let start = "var gl, o = new OffscreenCanvas(3, 2); listens(o); gl = o.getContext('webgl');
                 var x = gl.getExtension('WEBGL_lose_context'); 0";
    let hears = [
        "lost true true true  true",
        "restored true true true  false",
    ];
    let mut page = Page::new(true);
    page.eval(LISTENS);
    page.eval(start);
    let page_hears = |page: &mut Page| {
        let at = Instant::now() + Duration::from_secs(5);
        while page.engine.run_tasks_due_by(at) {}
        page.eval("log.splice(0).join()")
    };
    page.eval("x.loseContext()");
    assert_eq!(page_hears(&mut page), hears[0]);
    page.eval("o.width = 5; x.restoreContext()");
    assert_eq!(page_hears(&mut page), hears[1]);
    page.does(
        "[gl.drawingBufferWidth, gl.getError(), o.getContext('webgl') === gl].join()",
        "5,0,true",
        &[],
    );
    page.gpu.0.lock().unwrap().loss = Some(Loss::TooMany);
    page.engine.dom_mut().mutate(|cx| cx.webgl_news());
    assert_eq!(page_hears(&mut page), hears.join(","));
    let notes = page.engine.dom_mut().take_console_notes();
    let [note] = &notes[..] else {
        panic!("{notes:?}");
    };
    assert!(note.document.is_some());
    drop(page);

    let mut worker = Worker::new();
    worker.eval(LISTENS);
    worker.eval(start);
    worker.eval("x.loseContext()");
    assert_eq!(worker.hears_in(Duration::ZERO), hears[0]);
    worker.eval("x.restoreContext()");
    assert_eq!(worker.hears_in(Duration::ZERO), hears[1]);
    worker.engine.webgl_news();
    assert_eq!(worker.hears_in(Duration::ZERO), "", "nothing of it is news");
    worker.gpu.0.lock().unwrap().loss = Some(Loss::TooMany);
    worker.gpu.0.lock().unwrap().refuses = Some(NoContext::Failed);
    worker.engine.webgl_news();
    assert_eq!(worker.hears_in(Duration::from_secs(5)), hears[0]);
    let notes = worker.engine.take_console_notes();
    let [note] = &notes[..] else {
        panic!("{notes:?}");
    };
    assert_eq!(note.level, dom::ConsoleLevel::Warning);
    assert_eq!(note.document, None);
    worker.gpu.0.lock().unwrap().refuses = None;
    worker.engine.webgl_news();
    assert_eq!(worker.hears_in(Duration::ZERO), hears[1]);
}

/// Script hears why there is none before the call returns, and may have changed the canvas
/// by then.
#[test]
fn there_is_no_context_for_an_offscreen_canvas() {
    let mut page = Page::new(true);
    page.gpu.0.lock().unwrap().refuses = Some(NoContext::Failed);
    page.eval(LISTENS);
    page.does(
        "var gl = null, o = new OffscreenCanvas(3, 2); listens(o); [o.getContext('webgl'), log.join()].join()",
        ",creationerror true true true Could not create a WebGL context. ",
        &[],
    );
    page.does("!!o.getContext('2d')", "true", &[]);
}

/// What a worker's script draws goes to the GPU process at its task's end, and what it reads
/// there comes back.
#[test]
fn a_worker_draws() {
    let mut worker = Worker::new();
    let has_all = worker.eval(
        "var o = new OffscreenCanvas(3, 2), gl = o.getContext('webgl2');
         [gl instanceof WebGL2RenderingContext, gl.canvas === o, typeof WebGLRenderingContext,
          typeof WebGLContextEvent].join()",
    );
    assert_eq!(has_all, "true,true,function,function");
    let told = |worker: &Worker| std::mem::take(&mut worker.gpu.0.lock().unwrap().told);
    assert!(told(&worker).is_empty());
    let size = "gl.clear(1); o.width = 5; [gl.drawingBufferWidth, gl.drawingBufferHeight].join()";
    assert_eq!(worker.eval(size), "5,2");
    assert_eq!(
        told(&worker),
        ["Clear { mask: 1 }", "Resize { width: 5, height: 2 }"]
    );
    let read = "o.width = 3; var p = new Uint8Array(4);
                gl.readPixels(0, 0, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, p); p.join()";
    assert_eq!(worker.eval(read), "1,2,3,4");
    told(&worker);
    let bitmap = "var b = o.transferToImageBitmap(); [b, b.width, b.height].join()";
    assert_eq!(worker.eval(bitmap), "[object ImageBitmap],3,2");
    assert_eq!(told(&worker), [READ, "Resize { width: 3, height: 2 }"]);
    // An image goes to a texture there, too.
    let image = "gl.bindTexture(gl.TEXTURE_2D, gl.createTexture());
                 gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, gl.RGBA, gl.UNSIGNED_BYTE, b); gl.getError()";
    assert_eq!(worker.eval(image), "0");
    let of_image = |told: &String| told.starts_with("TexImage {") && told.contains("[3, 2, 1]");
    assert_eq!(
        told(&worker).iter().filter(|told| of_image(told)).count(),
        1
    );
}
