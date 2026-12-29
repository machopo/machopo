//! What a page hears of a context that is lost, that is there again, or that there can't be.

use std::time::Duration;

use dom_api::ScriptEngine;

use super::*;

impl Page {
    /// One whose `gl` is the context of `c`, which writes in `log` what it hears; it wants
    /// another in its place while `wants` says so.
    fn that_listens() -> Self {
        let mut page = Self::with_context();
        page.listens();
        page
    }

    fn listens(&mut self) {
        self.eval(
            "var log = [], wants = true;
             for (const what of ['lost', 'restored', 'creationerror'])
                 c.addEventListener('webglcontext' + what, event => {
                     log.push(what + ' ' + gl.isContextLost());
                     if (wants) event.preventDefault();
                 }); 0",
        );
    }

    fn is_lost(&self, loss: Loss) {
        self.gpu.0.lock().unwrap().loss = Some(loss);
    }

    fn refuses(&self, why: Option<NoContext>) {
        self.gpu.0.lock().unwrap().refuses = why;
    }

    /// Whoever draws has news of a context.
    fn has_news(&mut self) {
        self.engine.dom_mut().mutate(|cx| cx.webgl_news());
    }

    /// What the page wrote in `log` since the last time, once the tasks are done that are due
    /// by so long from now.
    fn hears_in(&mut self, time: Duration) -> String {
        let at = Instant::now() + time;
        while self.engine.run_tasks_due_by(at) {}
        self.eval("log.splice(0).join()")
    }

    fn hears(&mut self) -> String {
        self.hears_in(Duration::ZERO)
    }

    /// The contexts that were asked for since the last time, by whether each may take
    /// another's place.
    fn asked_for(&self) -> Vec<bool> {
        let created = std::mem::take(&mut self.gpu.0.lock().unwrap().created);
        created.iter().map(|wanted| wanted.may_take_place).collect()
    }

    fn warnings(&mut self) -> usize {
        let notes = self.engine.dom_mut().take_console_notes();
        let is_warning = |note: &dom::ConsoleNote| note.level == dom::ConsoleLevel::Warning;
        notes.into_iter().filter(is_warning).count()
    }
}

/// Where that isn't said, a test needn't wait till another is tried.
const LATER: Duration = Duration::from_secs(5);

/// Neither what was bound to be drawn to nor what was to be read is in the one that comes in
/// its place.
#[test]
fn no_framebuffer_is_bound_in_a_context_that_is_back() {
    let mut page = Page::with_context_2();
    page.listens();
    page.eval(
        "var x = gl.getExtension('WEBGL_lose_context');
         var bound = () => [gl.DRAW_FRAMEBUFFER_BINDING, gl.READ_FRAMEBUFFER_BINDING]
             .map(name => gl.getParameter(name) !== null).join();
         gl.bindFramebuffer(gl.FRAMEBUFFER, gl.createFramebuffer()); 0",
    );
    page.does("bound()", "true,true", &[]);
    page.eval("x.loseContext()");
    assert_eq!(page.hears_in(LATER), "lost true");
    page.eval("x.restoreContext()");
    page.frame();
    assert_eq!(page.hears(), "restored false");
    page.does("bound()", "false,false", &[]);
}

/// It hears of it in a task of its own, once, whoever finds out; and shows nothing.
#[test]
fn a_page_hears_that_its_context_is_lost() {
    let mut page = Page::that_listens();
    page.eval(
        "c.addEventListener('webglcontextlost', event => {
             log.push(event instanceof WebGLContextEvent, event, event.type, event.target === c,
                      event.isTrusted, event.bubbles, event.cancelable,
                      event.statusMessage === '', gl.getError(), gl.getError());
         }); wants = false; 0",
    );
    page.frame();
    page.is_lost(Loss::Gpu);
    page.does("gl.clear(1); log.length", "0", &[]);
    let event = "lost true,true,[object WebGLContextEvent],webglcontextlost,true,\
                 true,false,true,true,37442,0";
    assert_eq!(page.hears(), event);
    assert_eq!(page.frame(), (vec![None], vec![]));
    assert_eq!(page.frame(), (vec![], vec![]));
    page.eval("gl.isContextLost()");
    assert_eq!((page.hears_in(LATER), page.warnings()), (String::new(), 0));
    assert_eq!(page.asked_for(), [true]);

    // Also one that calls nothing.
    let mut page = Page::that_listens();
    page.eval(
        "var o = new OffscreenCanvas(1, 1); o.getContext('webgl');
         o.addEventListener('webglcontextlost', () => log.push('offscreen')); 0",
    );
    page.has_news();
    assert_eq!(page.hears(), "", "nothing of it is news");
    page.frame();
    page.is_lost(Loss::Gpu);
    page.has_news();
    assert_eq!(page.frame(), (vec![None], vec![]));
    assert_eq!(page.hears(), "lost true,offscreen");
}

/// `WEBGL_lose_context`: the page has the same context and the same extension, and all else
/// is as new.
#[test]
fn a_page_loses_its_context_and_has_it_back() {
    let mut page = Page::that_listens();
    page.eval(
        "var x = gl.getExtension('WEBGL_lose_context'), arrays = gl.getExtension('OES_vertex_array_object');
         var b = gl.createBuffer(), e = gl.createBuffer(), p = gl.createProgram(), t = gl.createTexture(),
             f = gl.createFramebuffer(), r = gl.createRenderbuffer(), a = arrays.createVertexArrayOES();
         gl.linkProgram(p); gl.useProgram(p); gl.bindTexture(gl.TEXTURE_2D, t);
         gl.bindFramebuffer(gl.FRAMEBUFFER, f); gl.bindRenderbuffer(gl.RENDERBUFFER, r);
         gl.bindBuffer(gl.ARRAY_BUFFER, b); gl.vertexAttribPointer(1, 1, gl.FLOAT, false, 0, 0);
         gl.bindBuffer(gl.ELEMENT_ARRAY_BUFFER, e); arrays.bindVertexArrayOES(a);
         gl.bindBuffer(gl.ELEMENT_ARRAY_BUFFER, e);
         var bound = () => ['ARRAY_BUFFER', 'ELEMENT_ARRAY_BUFFER', 'TEXTURE', 'FRAMEBUFFER', 'RENDERBUFFER']
             .map(kind => gl.getParameter(gl[kind + (kind == 'TEXTURE' ? '_BINDING_2D' : '_BINDING')]))
             .concat(gl.getParameter(gl.CURRENT_PROGRAM), gl.getParameter(34229),
                     gl.getVertexAttrib(1, gl.VERTEX_ATTRIB_ARRAY_BUFFER_BINDING))
             .filter(bound => bound).length; 0",
    );
    page.does("bound()", "7", &[]);
    page.does(
        "[x, x.constructor.name, x.restoreContext(), gl.getError(), x.loseContext(),
          x.loseContext(), x.restoreContext(), gl.isContextLost(), gl.getError(), gl.getError(),
          gl.getError(), log.length].join()",
        "[object WEBGL_lose_context],WEBGL_lose_context,,1282,,,,true,37442,1282,0,0",
        &[],
    );
    assert_eq!(page.hears_in(LATER), "lost true");
    page.asked_for();
    page.eval("c.width = 7; x.restoreContext(); x.restoreContext(); 0");
    assert_eq!(page.frame(), (vec![None], vec![]));
    assert_eq!(page.hears(), "restored false");
    let created = std::mem::take(&mut page.gpu.0.lock().unwrap().created);
    let [Wanted { size, .. }] = created[..] else {
        panic!("{created:?}");
    };
    assert_eq!(size, gfx::Size::new(7, 150));
    assert!(matches!(page.frame().0[..], [Some((_, 7, 150))]));
    page.does(
        "[c.getContext('webgl') === gl, gl.getExtension('WEBGL_lose_context') === x, gl.getError(),
          bound(), gl.getParameter(34229), gl.getError()].join()",
        "true,true,0,0,,1280",
        &["EnableExtension(WebglLoseContext)"],
    );
    page.does(
        "[gl.isBuffer(b), gl.bindBuffer(gl.ARRAY_BUFFER, b), gl.getError(), gl.useProgram(p), gl.getError()].join()",
        "false,,1282,,1282",
        &[],
    );
    // Those of a context that was lost do nothing: there is another for the one in its place.
    page.does(
        "var old = arrays.createVertexArrayOES();
         [old, arrays.bindVertexArrayOES(old), arrays.isVertexArrayOES(old), arrays.isVertexArrayOES(a),
          arrays.deleteVertexArrayOES(old), gl.getError()].join()",
        "[object WebGLVertexArrayObjectOES],,false,false,,0",
        &[],
    );
    page.does(
        "var newer = gl.getExtension('OES_vertex_array_object');
         newer.bindVertexArrayOES(a); [newer === arrays, gl.getError(), gl.getError()].join()",
        "false,1282,0",
        &["EnableExtension(OesVertexArrayObject)"],
    );
    page.does(
        "newer.bindVertexArrayOES(null); bound()",
        "0",
        &["BindVertexArray { array: None }"],
    );
    // It may be lost again.
    page.does(
        "wants = false; x.loseContext(); gl.getError()",
        "37442",
        &[],
    );
    assert_eq!(page.hears(), "lost true");
    page.does("x.restoreContext(); gl.getError()", "1282", &[]);
    assert_eq!(page.hears_in(LATER), "");
}

/// It is asked for again each second till there is one, if the page prevented the event's
/// default.
#[test]
fn a_context_that_the_gpu_lost_is_there_again_later() {
    let mut page = Page::that_listens();
    page.is_lost(Loss::Gpu);
    page.eval("gl.isContextLost()");
    page.asked_for();
    page.refuses(Some(NoContext::NoGpu));
    assert_eq!(page.hears(), "lost true");
    for _ in 0..2 {
        assert_eq!(page.hears_in(Duration::from_millis(900)), "");
        assert!(page.asked_for().is_empty(), "it is too soon");
        page.engine.run_tasks_due_by(Instant::now() + LATER);
        assert_eq!(page.asked_for(), [true]);
        assert_eq!(page.eval("log.join() + gl.isContextLost()"), "true");
    }
    page.refuses(None);
    assert_eq!(page.hears_in(LATER), "restored false");
    assert_eq!(page.eval("gl.getError()"), "0");
    assert_eq!(page.asked_for(), [true]);
    assert_eq!(page.hears_in(LATER), "");
}

/// Nor is there another by itself for a page whose site has none for now.
#[test]
fn a_page_that_is_blocked_has_another_only_as_it_asks() {
    let mut page = Page::that_listens();
    page.eval("var its = gl.getExtension('WEBGL_lose_context'); 0");
    page.asked_for();
    page.is_lost(Loss::Gpu);
    page.refuses(Some(NoContext::Blocked));
    page.has_news();
    assert_eq!(page.hears_in(LATER), "lost true");
    assert_eq!(page.asked_for(), [true]);
    assert_eq!(page.hears_in(LATER), "");
    assert!(page.asked_for().is_empty());
    let restore = "its.restoreContext()";
    page.eval(restore);
    assert_eq!(page.hears_in(LATER), "");
    assert_eq!(page.asked_for(), [true]);
    page.refuses(None);
    page.eval(restore);
    assert_eq!(page.hears_in(LATER), "restored false");
    assert_eq!(page.eval("gl.getError()"), "0");
}

/// The page's author is warned, and there is another in its place once there is room.
#[test]
fn one_context_too_many() {
    let mut page = Page::that_listens();
    page.asked_for();
    page.is_lost(Loss::TooMany);
    page.refuses(Some(NoContext::Failed));
    page.has_news();
    assert_eq!(page.warnings(), 1);
    assert_eq!(page.hears(), "lost true");
    assert_eq!(page.asked_for(), [false]);
    assert_eq!(page.hears_in(LATER), "");
    assert!(page.asked_for().is_empty());
    for _ in 0..2 {
        page.has_news();
        assert_eq!(page.hears(), "");
        assert_eq!(page.asked_for(), [false]);
    }
    page.refuses(None);
    page.has_news();
    assert_eq!(page.hears(), "restored false");
    assert_eq!((page.asked_for(), page.warnings()), (vec![false], 0));
    page.has_news();
    assert_eq!(page.hears_in(LATER), "");
}

/// A page hears at once that there can't be one, and why.
#[test]
fn a_page_hears_why_there_is_no_context() {
    for (why, message) in [
        (
            NoContext::NoGpu,
            "WebGL is disabled, or there is no GPU that can draw it.",
        ),
        (NoContext::Failed, "Could not create a WebGL context."),
        (
            NoContext::Blocked,
            "Web page caused context loss and was blocked",
        ),
    ] {
        let mut page = Page::new(true);
        page.refuses(Some(why));
        page.does(
            "var c = canvas(), log = [];
             c.addEventListener('webglcontextcreationerror', event => {
                 log.push(event instanceof WebGLContextEvent, event.type, event.isTrusted,
                          event.bubbles, event.cancelable, event.statusMessage);
             });
             [c.getContext('webgl'), ...log].join()",
            &format!(",true,webglcontextcreationerror,true,false,true,{message}"),
            &[],
        );
        page.does(
            "log = []; [c.getContext('none'), c.getContext('webgpu'), log.length].join()",
            ",,0",
            &[],
        );
        page.does(
            "const said = [c.getContext('webgl2'), log.at(-1)].join(); log = []; said",
            &format!(",{message}"),
            &[],
        );
        let wrong = page.eval("c.getContext('webgl', { powerPreference: 1 })");
        assert!(wrong.starts_with("!TypeError"), "{wrong}");
        assert_eq!(page.eval("log.length"), "0");
        // What is heard may be that there is one now.
        page.refuses(None);
        page.does(
            "[c.getContext('webgl') instanceof WebGLRenderingContext, log.length].join()",
            "true,0",
            &[],
        );
        let wrong = page.eval("c.getContext('webgl', { powerPreference: 1 })");
        assert!(wrong.starts_with("!TypeError"), "{wrong}");
    }
}

#[test]
fn a_page_makes_events_of_its_own() {
    let mut page = Page::new(false);
    page.does(
        "var tells = event => [event.type, event.statusMessage, event.bubbles, event.cancelable,
                               event.composed, event.isTrusted].join();
         tells(new WebGLContextEvent('one'))",
        "one,,false,false,false,false",
        &[],
    );
    page.does(
        "tells(new WebGLContextEvent('two', { statusMessage: 3, bubbles: true, cancelable: 1, composed: true }))",
        "two,3,true,true,true,false",
        &[],
    );
    page.does(
        "[String(new WebGLContextEvent('')), WebGLContextEvent.length,
          Object.getPrototypeOf(WebGLContextEvent) === Event].join()",
        "[object WebGLContextEvent],1,true",
        &[],
    );
    page.does(
        "new WebGLContextEvent()",
        "!TypeError: Failed to construct 'WebGLContextEvent': 1 argument required, but only 0 present.",
        &[],
    );
}

/// Nor does one of WebGL 2's have what was bound.
#[test]
fn a_context_that_is_back_has_nothing_bound() {
    let mut page = Page::with_context_2();
    page.eval(
        "c.addEventListener('webglcontextlost', event => event.preventDefault());
         var targets = ['COPY_READ', 'COPY_WRITE', 'PIXEL_PACK', 'PIXEL_UNPACK', 'TRANSFORM_FEEDBACK', 'UNIFORM'];
         var bound = () => targets.map(target => gl.getParameter(gl[target + '_BUFFER_BINDING']))
             .concat(gl.getIndexedParameter(gl.UNIFORM_BUFFER_BINDING, 3), gl.getParameter(gl.SAMPLER_BINDING),
                 gl.getParameter(gl.TEXTURE_BINDING_3D), gl.getParameter(gl.TRANSFORM_FEEDBACK_BINDING),
                 gl.getParameter(gl.VERTEX_ARRAY_BINDING), gl.getIndexedParameter(gl.TRANSFORM_FEEDBACK_BUFFER_BINDING, 2),
                 gl.getQuery(gl.ANY_SAMPLES_PASSED, gl.CURRENT_QUERY),
                 gl.getQuery(gl.TRANSFORM_FEEDBACK_PRIMITIVES_WRITTEN, gl.CURRENT_QUERY))
             .filter(bound => bound).length;
         var b = gl.createBuffer(), x = gl.getExtension('WEBGL_lose_context');
         for (const target of targets) gl.bindBuffer(gl[target + '_BUFFER'], b);
         gl.bindBufferBase(gl.UNIFORM_BUFFER, 3, b); gl.bindSampler(0, gl.createSampler());
         gl.bindTexture(gl.TEXTURE_3D, gl.createTexture());
         gl.bindBufferBase(gl.TRANSFORM_FEEDBACK_BUFFER, 2, b); gl.bindVertexArray(gl.createVertexArray());
         for (const target of [gl.ANY_SAMPLES_PASSED, gl.TRANSFORM_FEEDBACK_PRIMITIVES_WRITTEN])
             gl.beginQuery(target, gl.createQuery()); 0",
    );
    page.does("bound()", "13", &[]);
    // It has a transform feedback besides its own, with a buffer there as well.
    page.eval(
        "gl.bindTransformFeedback(gl.TRANSFORM_FEEDBACK, gl.createTransformFeedback());
         gl.bindBufferBase(gl.TRANSFORM_FEEDBACK_BUFFER, 2, b); 0",
    );
    page.does("bound()", "14", &[]);
    page.eval("x.loseContext()");
    let run = |page: &mut Page| {
        let at = Instant::now() + LATER;
        while page.engine.run_tasks_due_by(at) {}
    };
    run(&mut page);
    page.eval("x.restoreContext()");
    run(&mut page);
    page.does(
        "[gl.isContextLost(), bound(), gl.getError()].join()",
        "false,0,0",
        &[],
    );
}
