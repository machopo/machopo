//! WebGL from script, with a GPU process that is the test: `getContext`, what the members
//! take their arguments for, the commands that they send, what they answer, and that what
//! is bound is kept though a page let go of it. (`webgl`'s own tests have its errors and
//! its batches; `shell`'s one that ANGLE draws with.)

use std::sync::{Arc, Mutex};
use std::time::Instant;

use dom_api::{ClassicScript, EngineSettings, ScriptEngine};
use protocol::webgl::{
    Attribute, Log, MAX_BATCH_BYTES, ProgramId, ShaderId, WebGlContextId, commands,
};
use protocol::{BoundedBigBuffer, BoundedString, BoundedVec};
use webgl::{
    Command, Compiled, DrawingBufferAttributes, Gpu, Limits, Linked, WebGlPictureId, WebGlVersion,
};

/// What the GPU process was told, and what it answers.
#[derive(Default)]
struct Process {
    created: Vec<(WebGlVersion, gfx::Size, DrawingBufferAttributes)>,
    /// How many pictures it was to show.
    shown: u64,
    told: Vec<String>,
    /// How many batches that came in.
    batches: usize,
    errors: Vec<u32>,
    fails_to_compile: bool,
    is_lost: bool,
}

#[derive(Clone, Default)]
struct Fake(Arc<Mutex<Process>>);

impl Gpu for Fake {
    fn run(&self, batch: BoundedBigBuffer<MAX_BATCH_BYTES>) {
        let of_batch = commands(&batch).map(|command| match command.unwrap() {
            Command::BufferDataFrom { data, .. } => format!("BufferDataFrom {:?}", data.0),
            Command::BufferSubData { offset, data, .. } => {
                format!("BufferSubData {offset} {:?}", data.0)
            }
            command => format!("{command:?}"),
        });
        let mut process = self.0.lock().unwrap();
        process.told.extend(of_batch);
        process.batches += 1;
    }

    fn show(&self) -> Option<WebGlPictureId> {
        let mut process = self.0.lock().unwrap();
        process.shown += 1;
        let number = process.shown;
        process.told.push(format!("picture {number}"));
        (!process.is_lost).then_some(WebGlPictureId {
            context: WebGlContextId(1),
            number,
        })
    }

    fn error(&self) -> Option<u32> {
        let mut process = self.0.lock().unwrap();
        (!process.is_lost).then(|| process.errors.pop().unwrap_or(0))
    }

    fn compiled(&self, _: ShaderId) -> Option<Compiled> {
        let process = self.0.lock().unwrap();
        (!process.is_lost).then(|| Compiled {
            is_ok: !process.fails_to_compile,
            log: Log::new("of a shader"),
        })
    }

    fn linked(&self, _: ProgramId) -> Option<Linked> {
        let process = self.0.lock().unwrap();
        let attribute = Attribute {
            name: BoundedString::try_new("at").unwrap(),
            kind: 0x8B50,
            size: 1,
            location: 3,
        };
        (!process.is_lost).then(|| Linked {
            is_ok: !process.fails_to_compile,
            log: Log::new("of a program"),
            attributes: BoundedVec::try_new(vec![attribute]).unwrap(),
        })
    }

    fn is_lost(&self) -> bool {
        self.0.lock().unwrap().is_lost
    }
}

/// A frame's layout that styles nothing, and has a GPU process or none.
struct Layout {
    document: dom::NodeId,
    gpu: Option<Fake>,
}

impl dom_api::FrameLayout for Layout {
    fn shows(&mut self, document: dom::NodeId) -> bool {
        document == self.document
    }
    fn update_style_and_layout(&mut self, _: &dom::Cx<'_, '_>) {}
    fn element_box(&self, _: dom::NodeId) -> Option<gfx::ElementBox> {
        None
    }
    fn client_rects(&self, _: dom::NodeId) -> Vec<gfx::RectF> {
        Vec::new()
    }
    fn viewport(&self) -> gfx::Viewport {
        gfx::Viewport {
            size: gfx::SizeF::new(100.0, 100.0),
            device_scale_factor: 1.0,
            scroll: gfx::PointF::new(0.0, 0.0),
            content_size: gfx::SizeF::new(100.0, 100.0),
        }
    }
    fn window_screen_rect(&self) -> Option<gfx::RectF> {
        None
    }
    fn computed_style<'gc>(
        &self,
        _: &dom::Cx<'_, 'gc>,
        _: dom::NodeRef<'gc>,
    ) -> Option<Arc<computed_style::ComputedStyle>> {
        None
    }
    fn element_at(&mut self, _: gfx::PointF) -> Option<dom::NodeId> {
        None
    }
    fn elements_at(&mut self, _: gfx::PointF) -> Vec<dom::NodeId> {
        Vec::new()
    }
    fn create_webgl_context(
        &mut self,
        version: WebGlVersion,
        size: gfx::Size,
        buffer: DrawingBufferAttributes,
    ) -> Option<(Box<dyn Gpu>, Limits)> {
        let gpu = self.gpu.clone()?;
        gpu.0.lock().unwrap().created.push((version, size, buffer));
        let limits = Limits {
            max_texture_size: 2048,
            max_viewport_dims: [2048; 2],
            max_vertex_attribs: 4,
        };
        Some((Box::new(gpu), limits))
    }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

struct Page {
    engine: crate::TestEngine,
    gpu: Fake,
}

impl Page {
    /// Whose `canvas()` is a new `<canvas>`.
    fn new(has_gpu: bool) -> Self {
        let mut engine = crate::TestEngine::new(EngineSettings { web_tests: true });
        let document = engine
            .create_window(engine.top_frame(), "https://example.test/", Instant::now())
            .expect("a window");
        let id = engine.dom_mut().read(|cx| cx.node_id(document.get(cx.gc)));
        drop(document);
        let gpu = Fake::default();
        engine.set_layout(Box::new(Layout {
            document: id,
            gpu: has_gpu.then(|| gpu.clone()),
        }));
        let mut page = Self { engine, gpu };
        page.eval("var canvas = () => document.createElement('canvas'); 0");
        page
    }

    /// One whose `gl` is a context.
    fn with_context() -> Self {
        let mut page = Self::new(true);
        page.eval("var c = canvas(), gl = c.getContext('webgl'); 0");
        page
    }

    /// `source`'s completion value as a string, or what it throws, `!` first. It is a
    /// task.
    fn eval(&mut self, source: &str) -> String {
        let source = format!(
            "testRunner.reportHarnessResults((() => {{ try {{ return String((0, eval)({source:?})); }} \
             catch (e) {{ return '!' + e; }} }})())"
        );
        self.engine.run_classic_script(
            self.engine.top_frame(),
            &ClassicScript {
                source: &source,
                url: "https://example.test/",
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
        self.engine.send_webgl_commands();
        self.engine.take_harness_results().expect("reported")
    }

    /// What the GPU process was told since the last time.
    fn told(&self) -> Vec<String> {
        std::mem::take(&mut self.gpu.0.lock().unwrap().told)
    }

    /// `source`'s value, and what it has the GPU process do.
    #[track_caller]
    fn does(&mut self, source: &str, value: &str, told: &[&str]) {
        self.told();
        assert_eq!(self.eval(source), value, "{source}");
        assert_eq!(self.told(), told, "{source}");
    }
}

#[test]
fn a_canvas_has_one_kind_of_context() {
    let mut page = Page::with_context();
    page.does(
        "[gl instanceof WebGLRenderingContext, String(gl), gl.canvas === c,
          c.getContext('webgl') === gl, c.getContext('experimental-webgl') === gl,
          c.getContext('2d'), c.getContext('bitmaprenderer'), c.getContext('webgl2'),
          gl.drawingBufferWidth, gl.drawingBufferHeight].join()",
        "true,[object WebGLRenderingContext],true,true,true,,,,300,150",
        &[],
    );
    page.does(
        "c.transferControlToOffscreen()",
        "!InvalidStateError: Cannot transfer control from a canvas for more than one time or after a rendering context has been created.",
        &[],
    );
    page.does(
        "['2d', 'bitmaprenderer'].map(kind => {
             const c = canvas(); return !!c.getContext(kind) && c.getContext('webgl');
         }).join()",
        ",",
        &[],
    );
    page.does(
        "var empty = canvas(); empty.width = 0; empty.height = 7;
         var other = empty.getContext('experimental-webgl');
         [other instanceof WebGLRenderingContext, other.drawingBufferWidth, other.drawingBufferHeight].join()",
        "true,1,7",
        &[],
    );
    let created = std::mem::take(&mut page.gpu.0.lock().unwrap().created);
    let one = |width, height| {
        let size = gfx::Size::new(width, height);
        (WebGlVersion::One, size, DrawingBufferAttributes::default())
    };
    assert_eq!(created, [one(300, 150), one(0, 7)]);
}

/// A canvas is as it was then: it may have another kind of context.
#[test]
fn there_is_none_without_a_gpu_process() {
    let mut page = Page::new(false);
    page.does(
        "var c = canvas(); [c.getContext('webgl'), !!c.getContext('2d')].join()",
        ",true",
        &[],
    );
}

/// The options are those of all contexts at once; what is no value of an enumeration is
/// wrong only for the context that has it.
#[test]
fn a_contexts_attributes() {
    let mut page = Page::new(true);
    let attributes = |page: &mut Page, options: &str| {
        page.eval(&format!(
            "Object.entries(canvas().getContext('webgl', {options}).getContextAttributes()).join(' ')"
        ))
    };
    assert_eq!(
        attributes(&mut page, "undefined"),
        "alpha,true antialias,false depth,false desynchronized,false \
         failIfMajorPerformanceCaveat,false powerPreference,default premultipliedAlpha,true \
         preserveDrawingBuffer,false stencil,false"
    );
    assert_eq!(
        attributes(
            &mut page,
            "{ alpha: false, failIfMajorPerformanceCaveat: true, premultipliedAlpha: 0,
               powerPreference: 'low-power', preserveDrawingBuffer: 1, colorSpace: 'none' }"
        ),
        "alpha,false antialias,false depth,false desynchronized,false \
         failIfMajorPerformanceCaveat,true powerPreference,low-power premultipliedAlpha,false \
         preserveDrawingBuffer,true stencil,false"
    );
    assert!(
        attributes(&mut page, "{ powerPreference: 'high-performance' }")
            .contains("powerPreference,high-performance")
    );
    let created = std::mem::take(&mut page.gpu.0.lock().unwrap().created);
    let buffers: Vec<_> = created.into_iter().map(|(_, _, buffer)| buffer).collect();
    let as_asked_for = DrawingBufferAttributes {
        alpha: false,
        premultiplied_alpha: false,
        is_preserved: true,
    };
    assert_eq!(buffers[1], as_asked_for);
    assert_eq!(buffers[2], DrawingBufferAttributes::default());
    page.does(
        "canvas().getContext('webgl', { powerPreference: 'none' })",
        "!TypeError: Failed to execute 'getContext' on 'HTMLCanvasElement': The provided value 'none' is not a valid enum value of type WebGLPowerPreference.",
        &[],
    );
    page.does(
        "!!canvas().getContext('2d', { powerPreference: 'none' })",
        "true",
        &[],
    );
}

#[test]
fn the_interfaces() {
    let mut page = Page::with_context();
    page.does(
        "var kinds = [gl.createBuffer(), gl.createProgram(), gl.createShader(gl.VERTEX_SHADER)];
         kinds.map(o => [String(o), o instanceof WebGLObject,
             ...[WebGLBuffer, WebGLProgram, WebGLShader].map(kind => o instanceof kind)].join()).join(' ')",
        "[object WebGLBuffer],true,true,false,false [object WebGLProgram],true,false,true,false \
         [object WebGLShader],true,false,false,true",
        &[
            "CreateBuffer { buffer: BufferId(1) }",
            "CreateProgram { program: ProgramId(2) }",
            "CreateShader { shader: ShaderId(3), kind: 35633 }",
        ],
    );
    page.does(
        "[WebGLRenderingContext.TRIANGLES, gl.COLOR_BUFFER_BIT, gl.BROWSER_DEFAULT_WEBGL,
          Object.getPrototypeOf(WebGLBuffer) === WebGLObject, 'getContextAttributes' in gl].join()",
        "4,16384,37444,true,true",
        &[],
    );
    page.does("new WebGLBuffer()", "!TypeError: Illegal constructor", &[]);
    // One of another kind is of no use, though it is the same type here.
    for (call, parameter, kind) in [
        ("gl.bindBuffer(gl.ARRAY_BUFFER, kinds[1])", 2, "WebGLBuffer"),
        ("gl.isBuffer(kinds[2])", 1, "WebGLBuffer"),
        ("gl.useProgram(kinds[0])", 1, "WebGLProgram"),
        ("gl.compileShader(kinds[1])", 1, "WebGLShader"),
        ("gl.attachShader(kinds[1], kinds[0])", 2, "WebGLShader"),
        ("gl.compileShader(null)", 1, "WebGLShader"),
        ("gl.compileShader(c)", 1, "WebGLShader"),
    ] {
        let said = page.eval(call);
        assert!(said.starts_with("!TypeError"), "{call}: {said}");
        let expected = format!("parameter {parameter} is not of type '{kind}'");
        assert!(said.contains(&expected), "{call}: {said}");
        assert!(page.told().is_empty(), "{call}");
    }
}

/// What is drawn goes as the task ends, and numbers as WebIDL has them.
#[test]
fn what_is_drawn() {
    let mut page = Page::with_context();
    page.does(
        "gl.clearColor(0.5, Infinity, -1, '0.25'); gl.clear(-1); gl.viewport(1, 2.9, 2 ** 32 + 3, NaN);
         gl.drawArrays(gl.TRIANGLES, -1, 3); gl.finish()",
        "undefined",
        &[
            "ClearColor { red: 0.5, green: inf, blue: -1.0, alpha: 0.25 }",
            "Clear { mask: 4294967295 }",
            "Viewport { x: 1, y: 2, width: 3, height: 0 }",
            "DrawArrays { mode: 4, first: -1, count: 3 }",
            "Flush",
        ],
    );
    // `flush` doesn't wait for the task's end.
    let batches = |page: &mut Page, source: &str| {
        page.gpu.0.lock().unwrap().batches = 0;
        page.eval(source);
        page.gpu.0.lock().unwrap().batches
    };
    assert_eq!(batches(&mut page, "gl.clear(1); gl.clear(2)"), 1);
    assert_eq!(
        batches(&mut page, "gl.clear(1); gl.flush(); gl.clear(2)"),
        2
    );
    page.gpu.0.lock().unwrap().errors = vec![0x0502];
    page.does(
        "gl.clear(3); [gl.getError(), gl.getError()].join()",
        "1282,0",
        &["Clear { mask: 3 }"],
    );
}

/// A canvas asks for a frame as something is drawn on it, and that shows it: once.
#[test]
fn a_frame_shows_what_was_drawn_since_the_last() {
    let mut page = Page::with_context();
    // The pictures that a frame shows, each with its size, and what it has the GPU
    // process do.
    let frame = |page: &mut Page| {
        page.told();
        let shown: Vec<_> = page.engine.dom_mut().read(|cx| {
            let drawn = cx.take_canvas_draws().into_iter();
            let shown = drawn.map(|canvas| cx.show_webgl(cx.node_by_id(canvas).unwrap()));
            shown
                .map(|shown| shown.map(|(picture, size)| (picture.number, size.width, size.height)))
                .collect()
        });
        (shown, page.told())
    };
    let nothing = (vec![], vec![]);
    // It is there with nothing on it.
    let first = (vec![Some((1, 300, 150))], vec!["picture 1".to_owned()]);
    assert_eq!(frame(&mut page), first);
    assert_eq!(frame(&mut page), nothing);
    for source in [
        "gl.clear(1)",
        "gl.drawArrays(gl.TRIANGLES, 0, 3)",
        "gl.clear(1); gl.clear(2); gl.drawArrays(gl.TRIANGLES, 0, 3)",
        "c.height = 151",
    ] {
        let version = |page: &mut Page| page.engine.dom_mut().read(|cx| cx.canvas_draws_version());
        let before = version(&mut page);
        page.eval(source);
        assert_ne!(version(&mut page), before, "{source}");
        let (shown, _) = frame(&mut page);
        assert!(matches!(shown[..], [Some(_)]), "{source}: {shown:?}");
        assert_eq!(frame(&mut page), nothing, "{source}");
    }
    for source in [
        "gl.clearColor(1, 1, 1, 1); gl.viewport(0, 0, 1, 1); gl.createBuffer(); gl.flush()",
        "c.height = 151",
    ] {
        page.eval(source);
        assert_eq!(frame(&mut page), nothing, "{source}");
    }
    page.gpu.0.lock().unwrap().is_lost = true;
    page.eval("gl.clear(1)");
    assert_eq!(frame(&mut page), (vec![None], vec![]));
}

/// With nothing on it, and what the page draws goes to it before and after.
#[test]
fn a_canvas_of_another_size() {
    let mut page = Page::with_context();
    let size = "[gl.drawingBufferWidth, gl.drawingBufferHeight].join()";
    page.does(
        &format!("gl.clear(1); c.width = 7; gl.clear(2); {size}"),
        "7,150",
        &[
            "Clear { mask: 1 }",
            "Resize { width: 7, height: 150 }",
            "Clear { mask: 2 }",
        ],
    );
    page.does(&format!("c.width = 7; {size}"), "7,150", &[]);
    page.does(
        &format!("c.setAttribute('height', 0); {size}"),
        "7,1",
        &["Resize { width: 7, height: 1 }"],
    );
    page.does(
        &format!("c.removeAttribute('height'); c.width = 1e6; {size}"),
        "2048,150",
        &[
            "Resize { width: 7, height: 150 }",
            "Resize { width: 2048, height: 150 }",
        ],
    );
}

#[test]
fn a_buffers_data() {
    let mut page = Page::with_context();
    page.eval("gl.bindBuffer(gl.ARRAY_BUFFER, gl.createBuffer()); 0");
    let of_size = |size: i64| format!("BufferData {{ target: 34962, size: {size}, usage: 35044 }}");
    // A `long long`: what is past 64 bits goes round.
    for (size, sent) in [
        ("5", 5),
        ("'6'", 6),
        ("-1.5", -1),
        ("NaN", 0),
        ("-Infinity", 0),
        ("2 ** 53", 1 << 53),
        ("2 ** 63", i64::MIN),
        ("2 ** 64 + 4096", 4096),
        ("-(2 ** 64) - 4096", -4096),
        ("-(2 ** 63) - 4096", i64::MAX - 4095),
        ("{ valueOf: () => 7 }", 7),
    ] {
        let source = format!("gl.bufferData(gl.ARRAY_BUFFER, {size}, gl.STATIC_DRAW)");
        page.does(&source, "undefined", &[&of_size(sent)]);
    }
    for (source, sent) in [
        ("new Uint8Array([1, 2, 3])", "[1, 2, 3]"),
        ("new Uint8Array([1, 2, 3, 4]).subarray(1, 3)", "[2, 3]"),
        ("new Uint16Array([1, 2]).buffer", "[1, 0, 2, 0]"),
        ("new DataView(new ArrayBuffer(2))", "[0, 0]"),
        (
            "new Uint8Array(new WebAssembly.Memory({ initial: 1, maximum: 1, shared: true }).buffer, 9, 1)",
            "[0]",
        ),
        ("new ArrayBuffer(0)", "[]"),
    ] {
        let all = format!("gl.bufferData(gl.ARRAY_BUFFER, {source}, gl.STATIC_DRAW)");
        let of_all = format!("BufferDataFrom {sent}");
        page.does(&all, "undefined", &[&of_all]);
        let part = format!("gl.bufferSubData(gl.ARRAY_BUFFER, 8, {source})");
        let of_part = format!("BufferSubData 8 {sent}");
        page.does(&part, "undefined", &[&of_part]);
    }
    for nothing in ["null", "undefined"] {
        let source =
            format!("gl.bufferData(gl.ARRAY_BUFFER, {nothing}, gl.STATIC_DRAW); gl.getError()");
        page.does(&source, "1281", &[]);
    }
    let said = page.eval("gl.bufferSubData(gl.ARRAY_BUFFER, 0, 5)");
    assert!(said.starts_with("!TypeError"), "{said}");
}

#[test]
fn how_a_vertex_shader_reads_buffers() {
    let mut page = Page::with_context();
    let pointer = |index: u32, offset: &str| {
        format!("gl.vertexAttribPointer({index}, 2, gl.FLOAT, true, 16, {offset}); gl.getError()")
    };
    let sent = |index: u32, offset: u32| {
        format!(
            "VertexAttribPointer {{ index: {index}, size: 2, kind: 5126, normalized: true, stride: 16, offset: {offset} }}"
        )
    };
    page.does(&pointer(0, "0"), "0", &[&sent(0, 0)]);
    page.does(&pointer(0, "8"), "1282", &[]);
    page.eval("var b = gl.createBuffer(); gl.bindBuffer(gl.ARRAY_BUFFER, b); 0");
    page.does(&pointer(3, "8"), "0", &[&sent(3, 8)]);
    page.does(&pointer(4, "8"), "1281", &[]);
    page.does(&pointer(0, "-1"), "1281", &[]);
    page.does(
        "gl.enableVertexAttribArray(3); gl.disableVertexAttribArray(1)",
        "undefined",
        &[
            "EnableVertexAttribArray { index: 3 }",
            "DisableVertexAttribArray { index: 1 }",
        ],
    );
}

#[test]
fn a_program_of_two_shaders() {
    let mut page = Page::with_context();
    page.eval(
        "var p = gl.createProgram(), v = gl.createShader(gl.VERTEX_SHADER), f = gl.createShader(gl.FRAGMENT_SHADER); 0",
    );
    page.does(
        "gl.shaderSource(v, 'void main() {}'); gl.compileShader(v);
         [gl.getShaderSource(v), gl.getShaderSource(f) === '', gl.getShaderParameter(v, gl.COMPILE_STATUS),
          gl.getShaderParameter(f, gl.SHADER_TYPE), gl.getShaderParameter(f, gl.DELETE_STATUS),
          gl.getShaderInfoLog(v)].join()",
        "void main() {},true,true,35632,false,of a shader",
        &[
            "ShaderSource { shader: ShaderId(2), source: \"void main() {}\" }",
            "CompileShader { shader: ShaderId(2) }",
        ],
    );
    page.does(
        "gl.attachShader(p, f); gl.attachShader(p, v); gl.attachShader(p, v);
         var of = gl.getAttachedShaders(p);
         [gl.getError(), Array.isArray(of), of.length, of[0] === v, of[1] === f].join()",
        "1282,true,2,true,true",
        &[
            "AttachShader { program: ProgramId(1), shader: ShaderId(3) }",
            "AttachShader { program: ProgramId(1), shader: ShaderId(2) }",
        ],
    );
    page.does(
        "gl.linkProgram(p); gl.useProgram(p);
         [gl.getProgramParameter(p, gl.LINK_STATUS), gl.getProgramParameter(p, gl.ATTACHED_SHADERS),
          gl.getProgramInfoLog(p), gl.getAttribLocation(p, 'at'), gl.getAttribLocation(p, 'none'),
          gl.getProgramParameter(p, 1), gl.getError()].join()",
        "true,2,of a program,3,-1,,1280",
        &[
            "LinkProgram { program: ProgramId(1) }",
            "UseProgram { program: Some(ProgramId(1)) }",
        ],
    );
    // It is there as long as the context draws with it, and its shaders are.
    page.does(
        "gl.deleteShader(v); gl.deleteProgram(p); gl.deleteProgram(null); gl.deleteShader(null);
         gl.deleteBuffer(null);
         [gl.isProgram(p), gl.isShader(v), gl.isProgram(null), gl.isShader(null), gl.isBuffer(null),
          gl.getProgramParameter(p, gl.DELETE_STATUS)].join()",
        "true,true,false,false,false,true",
        &[],
    );
    page.does(
        "gl.useProgram(null); [gl.isProgram(p), gl.isShader(v), gl.isShader(f)].join()",
        "false,false,true",
        &[
            "UseProgram { program: None }",
            "DeleteProgram { program: ProgramId(1) }",
            "DeleteShader { shader: ShaderId(2) }",
        ],
    );
    page.does(
        "gl.getAttachedShaders(p) + ',' + gl.getError()",
        "null,1281",
        &[],
    );
    // One that nothing draws with goes at once, with what it had.
    page.does(
        "p = gl.createProgram(); gl.attachShader(p, f); gl.deleteShader(f); gl.deleteProgram(p);
         [gl.isProgram(p), gl.isShader(f)].join()",
        "false,false",
        &[
            "CreateProgram { program: ProgramId(4) }",
            "AttachShader { program: ProgramId(4), shader: ShaderId(3) }",
            "DeleteProgram { program: ProgramId(4) }",
            "DeleteShader { shader: ShaderId(3) }",
        ],
    );
}

/// Its shaders are let go of once, though it is deleted again: another program has them.
#[test]
fn a_shader_of_two_programs() {
    let mut page = Page::with_context();
    page.eval(
        "var one = gl.createProgram(), other = gl.createProgram(), v = gl.createShader(gl.VERTEX_SHADER);
         gl.attachShader(one, v); gl.attachShader(other, v); 0",
    );
    page.does(
        "gl.deleteProgram(one); gl.deleteProgram(one); gl.deleteShader(v); gl.isShader(v)",
        "true",
        &["DeleteProgram { program: ProgramId(1) }"],
    );
    page.does(
        "gl.deleteProgram(other); gl.isShader(v)",
        "false",
        &[
            "DeleteProgram { program: ProgramId(2) }",
            "DeleteShader { shader: ShaderId(3) }",
        ],
    );
}

/// A program that isn't linked is not drawn with: the one before is.
#[test]
fn a_program_that_doesnt_link() {
    let mut page = Page::with_context();
    page.eval("var p = gl.createProgram(); gl.linkProgram(p); gl.useProgram(p); 0");
    page.gpu.0.lock().unwrap().fails_to_compile = true;
    page.does(
        "var bad = gl.createProgram(); gl.useProgram(bad); gl.deleteProgram(p);
         [gl.getError(), gl.isProgram(p)].join()",
        "1282,true",
        &["CreateProgram { program: ProgramId(2) }"],
    );
}

/// What a page can't reach is deleted, but for what the context uses, which OpenGL goes on
/// using.
#[test]
fn what_is_bound_is_kept() {
    let mut page = Page::with_context();
    // Bound to one target, to the other, read by an attribute, and drawn with.
    page.eval(
        "(() => {
             const bind = target => gl.bindBuffer(target, gl.createBuffer());
             bind(gl.ARRAY_BUFFER);
             gl.vertexAttribPointer(1, 1, gl.FLOAT, false, 0, 0);
             bind(gl.ARRAY_BUFFER);
             bind(gl.ELEMENT_ARRAY_BUFFER);
             const p = gl.createProgram();
             gl.attachShader(p, gl.createShader(gl.VERTEX_SHADER));
             gl.attachShader(p, gl.createShader(gl.FRAGMENT_SHADER));
             gl.linkProgram(p);
             gl.useProgram(p);
             for (let i = 0; i < 100; i++) gl.createBuffer();
         })(); 0",
    );
    page.told();
    let mut deleted = Vec::new();
    // A GC may free what it found on a thread of its own, after it.
    let end = Instant::now() + std::time::Duration::from_secs(30);
    while deleted.len() < 50 && Instant::now() < end {
        page.eval("gc(); gl.isContextLost()");
        deleted.extend(page.told());
    }
    assert!(deleted.len() >= 50, "{deleted:?}");
    let kept = 1..=6;
    for number in kept {
        for one in ["BufferId", "ProgramId", "ShaderId"] {
            let one = format!("{one}({number}) }}");
            assert!(!deleted.iter().any(|told| told.ends_with(&one)), "{one}");
        }
    }
    // Deleted by the page, a buffer is bound no more.
    page.does(
        "var b = gl.createBuffer(); gl.bindBuffer(gl.ARRAY_BUFFER, b); gl.deleteBuffer(b);
         gl.vertexAttribPointer(0, 1, gl.FLOAT, false, 0, 4); [gl.getError(), gl.isBuffer(b)].join()",
        "1282,false",
        &[
            "CreateBuffer { buffer: BufferId(107) }",
            "BindBuffer { target: 34962, buffer: Some(BufferId(107)) }",
            "DeleteBuffer { buffer: BufferId(107) }",
        ],
    );
}

#[test]
fn a_lost_context_answers_with_nothing() {
    let mut page = Page::with_context();
    page.eval(
        "var b = gl.createBuffer(), p = gl.createProgram(), s = gl.createShader(gl.VERTEX_SHADER); 0",
    );
    page.does(
        "[gl.isContextLost(), gl.getSupportedExtensions().length, gl.getExtension('none')].join()",
        "false,0,",
        &[],
    );
    page.gpu.0.lock().unwrap().is_lost = true;
    page.does(
        "[gl.isContextLost(), gl.getContextAttributes(), gl.getSupportedExtensions(),
          gl.createBuffer(), gl.createProgram(), gl.createShader(gl.VERTEX_SHADER),
          gl.getAttachedShaders(p), gl.getProgramInfoLog(p), gl.getProgramParameter(p, gl.LINK_STATUS),
          gl.getShaderInfoLog(s), gl.getShaderParameter(s, gl.COMPILE_STATUS), gl.getShaderSource(s),
          gl.drawingBufferWidth, gl.drawingBufferHeight, gl.getAttribLocation(p, 'at'),
          gl.isBuffer(b), gl.getError(), gl.getError()].map(String).join()",
        "true,null,null,null,null,null,null,null,null,null,null,null,0,0,-1,false,37442,0",
        &[],
    );
    page.does("c.getContext('webgl') === gl", "true", &[]);
}
